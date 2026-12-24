//! Laptop and idle facts: lid, battery, backlight, power profiles and input activity.
use crate::{
    config::{LidAction, Power},
    platform,
};
use std::{
    fs::{self, File, OpenOptions},
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

fn read(path: impl AsRef<std::path::Path>) -> String {
    fs::read_to_string(path).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// `None` on machines without a lid.
pub fn lid_closed() -> Option<bool> {
    fs::read_dir("/proc/acpi/button/lid")
        .ok()?
        .flatten()
        .map(|e| read(e.path().join("state")))
        .find(|s| !s.is_empty())
        .map(|s| s.ends_with("closed"))
}

/// Whether more than one monitor is connected, as when a laptop is docked.
pub fn docked() -> bool {
    let connected = |e: &fs::DirEntry| read(e.path().join("status")) == "connected";
    fs::read_dir("/sys/class/drm").is_ok_and(|d| d.flatten().filter(connected).count() > 1)
}

pub fn on_battery() -> bool {
    platform::battery().is_some_and(|(_, charging)| !charging)
}

pub fn audio_playing() -> bool {
    let dirs = |p: PathBuf| fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path());
    dirs("/proc/asound".into())
        .flat_map(dirs)
        .filter(|pcm| pcm.file_name().is_some_and(|n| n.to_string_lossy().ends_with('p')))
        .flat_map(dirs)
        .any(|sub| read(sub.join("status")).starts_with("state: RUNNING"))
}

/// Time the machine has spent suspended since it started.
pub fn time_asleep() -> Duration {
    let clock = |id| {
        // SAFETY: the call only fills the timespec.
        let t = unsafe {
            let mut t: libc::timespec = std::mem::zeroed();
            libc::clock_gettime(id, &mut t);
            t
        };
        Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
    };
    clock(libc::CLOCK_BOOTTIME).saturating_sub(clock(libc::CLOCK_MONOTONIC))
}

/// How long without input until something has to happen; `None` for never.
pub fn idle_limit(p: &Power) -> Option<Duration> {
    let suspend = if on_battery() { p.suspend_battery } else { p.suspend_ac };
    [p.screen_off, suspend].into_iter().filter(|m| *m > 0).min().map(|m| Duration::from_secs(m as u64 * 60))
}

fn backlight_dir() -> Option<PathBuf> {
    fs::read_dir("/sys/class/backlight").ok()?.flatten().map(|e| e.path()).next()
}

/// Screen brightness in percent, on machines that can set it.
pub fn brightness() -> Option<u32> {
    let d = backlight_dir()?;
    let number = |f: &str| read(d.join(f)).parse::<u64>().ok();
    Some((number("brightness")? * 100 / number("max_brightness")?.max(1)) as u32)
}

pub fn set_brightness(percent: u32) {
    // Never all the way off: the screen could then not be seen to turn it up again.
    let value = format!("{}%", percent.clamp(5, 100));
    let _ = Command::new("brightnessctl").args(["--class=backlight", "set", &value]).output();
}

/// The active power profile and those available, from power-profiles-daemon.
pub fn profiles() -> Option<(String, Vec<String>)> {
    let run = |arg: &str| {
        let out = Command::new("powerprofilesctl").arg(arg).output().ok().filter(|o| o.status.success())?;
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let now = run("get")?.trim().to_string();
    let names = ["power-saver", "balanced", "performance"];
    let list = run("list")?;
    let listed = |n: &&&str| list.lines().any(|l| l.trim_start_matches(['*', ' ']).strip_suffix(':') == Some(**n));
    Some((now, names.iter().filter(listed).map(|n| n.to_string()).collect()))
}

pub fn set_profile(name: &str) {
    crate::util::run_quiet("powerprofilesctl", &["set", name]);
}

/// Stops logind acting on the lid so that the desktop can. The helper ends with its input,
/// so the lid goes back to logind if the desktop dies.
pub fn inhibit_lid() -> Option<Child> {
    Command::new("systemd-inhibit")
        .args(["--what=handle-lid-switch", "--who=Nexus-7", "--why=Lid settings", "--mode=block", "cat"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

/// Watches the input devices directly, for the time Cage has the screen.
pub struct Activity {
    devices: Vec<File>,
    last: Instant,
    lid_was: bool,
    battery_reported: bool,
    asleep: Duration,
}

impl Activity {
    pub fn new() -> Activity {
        // Accelerometers report constantly; only things with keys or relative motion count.
        let pressable = |name: &str| {
            let caps = |f: &str| read(format!("/sys/class/input/{name}/device/capabilities/{f}"));
            [caps("key"), caps("rel")].iter().any(|c| c.chars().any(|c| c != '0' && c != ' '))
        };
        let devices = fs::read_dir("/dev/input")
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.starts_with("event") && pressable(&name)
            })
            .filter_map(|e| OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(e.path()).ok())
            .collect();
        Activity { devices, last: Instant::now(), lid_was: lid_closed() == Some(true), battery_reported: false, asleep: time_asleep() }
    }

    pub fn reset(&mut self) {
        self.last = Instant::now();
        self.lid_was = lid_closed() == Some(true);
        self.asleep = time_asleep();
    }

    /// The reason the desktop has to take the screen back, if there is one.
    pub fn check(&mut self, p: &Power) -> Option<&'static str> {
        let mut chunk = [0u8; 4096];
        for d in &mut self.devices {
            while d.read(&mut chunk).is_ok_and(|n| n > 0) {
                self.last = Instant::now();
            }
        }
        // Someone watching a film touches nothing.
        if audio_playing() {
            self.last = Instant::now();
        }
        let asleep = time_asleep();
        if asleep > std::mem::replace(&mut self.asleep, asleep) + Duration::from_secs(2) && p.lock_on_suspend {
            return Some("lock");
        }
        let lid = lid_closed() == Some(true);
        if std::mem::replace(&mut self.lid_was, lid) != lid && lid && p.lid != LidAction::Nothing && !docked() {
            return Some("lid");
        }
        if p.low_battery && !self.battery_reported && platform::battery().is_some_and(|(pct, ch)| !ch && pct <= 5) {
            self.battery_reported = true;
            return Some("battery");
        }
        // Without access to any device there is no telling whether someone is there.
        if !self.devices.is_empty() && idle_limit(p).is_some_and(|limit| self.last.elapsed() >= limit) {
            return Some("idle");
        }
        None
    }
}
