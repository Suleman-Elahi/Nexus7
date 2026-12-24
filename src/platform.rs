//! Everything that talks to the init system, kernel statistics or audio server.
use crate::{backend::Waker, util};
use anyhow::{Context, Result, bail};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::Path,
    process::Command,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// System integration that differs between init systems.
pub trait Platform {
    fn name(&self) -> &'static str;
    fn power(&self, op: PowerOp) -> Result<()>;
    fn mount(&self, device: &str) -> Result<String>;
    fn unmount(&self, device: &str) -> Result<()>;
    /// Installed-package search, install and removal commands of the distribution.
    fn packages(&self) -> Option<PackageTool>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerOp {
    Shutdown,
    Reboot,
    Suspend,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageTool {
    Apt,
    Pacman,
}

/// logind based systems: systemd (`systemctl`) or elogind (`loginctl`).
struct Logind {
    ctl: &'static str,
}

pub fn detect() -> Box<dyn Platform> {
    let ctl = if Path::new("/run/systemd/system").exists() { "systemctl" } else { "loginctl" };
    Box::new(Logind { ctl })
}

fn run(cmd: &mut Command) -> Result<String> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    let out = cmd.output().with_context(|| format!("{name} is not available"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("{name}: {}", err.lines().next().unwrap_or("failed").trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

impl Platform for Logind {
    fn name(&self) -> &'static str {
        if self.ctl == "systemctl" { "systemd" } else { "elogind" }
    }
    fn power(&self, op: PowerOp) -> Result<()> {
        let verb = match op {
            PowerOp::Shutdown => "poweroff",
            PowerOp::Reboot => "reboot",
            PowerOp::Suspend => "suspend",
        };
        run(Command::new(self.ctl).arg(verb)).map(|_| ())
    }
    fn mount(&self, device: &str) -> Result<String> {
        let out = run(Command::new("udisksctl").args(["mount", "--no-user-interaction", "-b", device]))?;
        // "Mounted /dev/sdb1 at /media/user/LABEL"
        out.split_once(" at ").map(|(_, p)| p.trim_end_matches('.').to_string()).context("udisksctl gave no path")
    }
    fn unmount(&self, device: &str) -> Result<()> {
        run(Command::new("udisksctl").args(["unmount", "--no-user-interaction", "-b", device])).map(|_| ())
    }
    fn packages(&self) -> Option<PackageTool> {
        [("apt-get", PackageTool::Apt), ("pacman", PackageTool::Pacman)]
            .into_iter()
            .find_map(|(cmd, t)| util::which(cmd).map(|_| t))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Network {
    #[default]
    Offline,
    Wired,
    Wifi,
}

#[derive(Clone, Debug, Default)]
pub struct Process {
    pub pid: u32,
    pub name: String,
    pub cpu: f32,
    pub rss: u64,
}

#[derive(Clone, Default)]
pub struct Stats {
    pub cpu: f32,
    pub history: VecDeque<f32>,
    pub mem_used: u64,
    pub mem_total: u64,
    pub disk_used: u64,
    pub disk_total: u64,
    pub processes: Vec<Process>,
    pub network: Network,
    /// Percent and muted.
    pub volume: Option<(u32, bool)>,
    /// Percent and charging.
    pub battery: Option<(u32, bool)>,
}

/// Samples the system in a background thread.
pub struct Sampler {
    stats: Arc<Mutex<Stats>>,
    want_processes: Arc<AtomicBool>,
}

impl Sampler {
    pub fn start(wake: Waker) -> Sampler {
        let s = Sampler { stats: Arc::default(), want_processes: Arc::default() };
        let (stats, want) = (s.stats.clone(), s.want_processes.clone());
        std::thread::spawn(move || {
            let mut prev = (0, 0);
            let mut ticks: HashMap<u32, u64> = HashMap::new();
            for round in 0u64.. {
                let cpu = cpu_times();
                let total = cpu.0.saturating_sub(prev.0);
                let busy = cpu.1.saturating_sub(prev.1);
                prev = cpu;
                let processes = want.load(Ordering::Relaxed).then(|| processes(&mut ticks, total));
                let volume = (round % 3 == 0).then(volume);
                let (mem_used, mem_total) = memory();
                let (disk_used, disk_total) = disk_usage(Path::new("/"));
                {
                    let mut s = lock(&stats);
                    s.cpu = if total > 0 { busy as f32 * 100.0 / total as f32 } else { 0.0 };
                    if round > 0 {
                        let cpu = s.cpu;
                        s.history.push_back(cpu);
                    }
                    if s.history.len() > 240 {
                        s.history.pop_front();
                    }
                    (s.mem_used, s.mem_total) = (mem_used, mem_total);
                    (s.disk_used, s.disk_total) = (disk_used, disk_total);
                    s.network = network();
                    s.battery = battery();
                    if let Some(v) = volume {
                        s.volume = v;
                    }
                    if let Some(p) = processes {
                        s.processes = p;
                    }
                }
                crate::request_redraw(&wake);
                std::thread::sleep(Duration::from_millis(if round == 0 { 300 } else { 2000 }));
            }
        });
        s
    }

    pub fn get(&self) -> Stats {
        lock(&self.stats).clone()
    }

    pub fn want_processes(&self, on: bool) {
        self.want_processes.store(on, Ordering::Relaxed);
    }

    /// Changes the volume and shows the new level without waiting for the next sample.
    pub fn volume(&self, change: VolumeChange, wake: &Waker) {
        let (stats, wake) = (self.stats.clone(), wake.clone());
        std::thread::spawn(move || {
            const SINK: &str = "@DEFAULT_AUDIO_SINK@";
            let level;
            let args: &[&str] = match change {
                VolumeChange::Mute => &["set-mute", SINK, "toggle"],
                VolumeChange::Step(d) => {
                    level = format!("{}%{}", d.abs(), if d < 0 { '-' } else { '+' });
                    &["set-volume", "-l", "1.0", SINK, &level]
                }
                VolumeChange::Set(v) => {
                    level = format!("{v}%");
                    &["set-volume", "-l", "1.0", SINK, &level]
                }
            };
            let _ = Command::new("wpctl").args(args).output();
            lock(&stats).volume = volume();
            crate::request_redraw(&wake);
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VolumeChange {
    Mute,
    Step(i32),
    Set(u32),
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Total and busy jiffies.
fn cpu_times() -> (u64, u64) {
    let s = fs::read_to_string("/proc/stat").unwrap_or_default();
    let v: Vec<u64> =
        s.lines().next().unwrap_or("").split_whitespace().skip(1).take(8).filter_map(|v| v.parse().ok()).collect();
    let total: u64 = v.iter().sum();
    let idle: u64 = v.iter().skip(3).take(2).sum();
    (total, total - idle)
}

fn memory() -> (u64, u64) {
    let s = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let get = |k: &str| {
        s.lines()
            .find_map(|l| l.strip_prefix(k)?.split_whitespace().next()?.parse::<u64>().ok())
            .unwrap_or(0)
            * 1024
    };
    let total = get("MemTotal:");
    (total.saturating_sub(get("MemAvailable:")), total)
}

/// Used and total bytes of the filesystem holding `path`.
pub fn disk_usage(path: &Path) -> (u64, u64) {
    let (free, total) = disk_free(path);
    (total - free, total)
}

/// Bytes available to the user and total bytes.
pub fn disk_free(path: &Path) -> (u64, u64) {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return (0, 0) };
    // SAFETY: `c` is NUL-terminated and `st` is plain data filled by the call.
    let st = unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut st) != 0 {
            return (0, 0);
        }
        st
    };
    (st.f_bavail * st.f_frsize, st.f_blocks * st.f_frsize)
}

fn processes(ticks: &mut HashMap<u32, u64>, total: u64) -> Vec<Process> {
    let mut seen = HashMap::new();
    let mut out = vec![];
    for pid in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = pid.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
        // The name is in parentheses and may itself contain spaces or parentheses.
        let (Some(a), Some(b)) = (stat.find('('), stat.rfind(')')) else { continue };
        let f: Vec<&str> = stat[b + 1..].split_whitespace().collect();
        let num = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        let used = num(11) + num(12);
        let delta = ticks.get(&pid).map_or(0, |p| used.saturating_sub(*p));
        seen.insert(pid, used);
        let cpu = if total > 0 { delta as f32 * 100.0 / total as f32 } else { 0.0 };
        out.push(Process { pid, name: stat[a + 1..b].into(), cpu, rss: num(21) * 4096 });
    }
    *ticks = seen;
    out.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.rss.cmp(&a.rss)));
    out
}

fn network() -> Network {
    let mut best = Network::Offline;
    for e in fs::read_dir("/sys/class/net").into_iter().flatten().flatten() {
        let p = e.path();
        // Only physical adapters have a `device` link; bridges and tunnels do not.
        if !p.join("device").exists() || fs::read_to_string(p.join("operstate")).is_ok_and(|s| s.trim() != "up") {
            continue;
        }
        if p.join("wireless").exists() {
            return Network::Wifi;
        }
        best = Network::Wired;
    }
    best
}

fn volume() -> Option<(u32, bool)> {
    let out = Command::new("wpctl").args(["get-volume", "@DEFAULT_AUDIO_SINK@"]).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout);
    let v: f32 = s.split_whitespace().nth(1)?.parse().ok()?;
    Some(((v * 100.0).round() as u32, s.contains("MUTED")))
}

pub fn battery() -> Option<(u32, bool)> {
    fs::read_dir("/sys/class/power_supply").ok()?.flatten().find_map(|e| {
        let p = e.path();
        let read = |f: &str| fs::read_to_string(p.join(f)).ok().map(|s| s.trim().to_string());
        // Mice and headsets report `scope` Device.
        if read("type")? != "Battery" || read("scope").is_some_and(|s| s == "Device") {
            return None;
        }
        Some((read("capacity")?.parse().ok()?, read("status")? != "Discharging"))
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub default: bool,
}

/// Outputs and inputs reported by WirePlumber.
pub fn audio_devices() -> (Vec<AudioDevice>, Vec<AudioDevice>) {
    let text = Command::new("wpctl").arg("status").output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    parse_wpctl(&text.unwrap_or_default())
}

fn parse_wpctl(text: &str) -> (Vec<AudioDevice>, Vec<AudioDevice>) {
    let (mut sinks, mut sources) = (vec![], vec![]);
    let (mut in_audio, mut section) = (false, "");
    for line in text.lines() {
        if !line.starts_with(' ') && !line.is_empty() {
            in_audio = line.trim() == "Audio";
            continue;
        }
        let t = line.trim_start_matches([' ', '│', '├', '└', '─']);
        if let Some(head) = t.trim_end().strip_suffix(':') {
            section = match head {
                "Sinks" => "sink",
                "Sources" => "source",
                _ => "",
            };
            continue;
        }
        let default = t.starts_with('*');
        let Some((id, rest)) = t.trim_start_matches(['*', ' ']).split_once(". ") else { continue };
        if !in_audio || section.is_empty() || id.parse::<u32>().is_err() {
            continue;
        }
        let name = rest.split(" [").next().unwrap_or(rest).trim().to_string();
        let dev = AudioDevice { id: id.into(), name, default };
        if section == "sink" { sinks.push(dev) } else { sources.push(dev) }
    }
    (sinks, sources)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_wpctl_status() {
        let text = "PipeWire 'pipewire-0' [1.4.2]\n └─ Clients:\n        33. WirePlumber\n\nAudio\n ├─ Devices:\n │      50. Built-in Audio [alsa]\n │  \n ├─ Sinks:\n │  *   60. Built-in Audio Analog Stereo [vol: 0.40]\n │      71. HDMI [vol: 1.00 MUTED]\n │  \n ├─ Sources:\n │  *   61. Webcam Mic [vol: 0.80]\n\nVideo\n ├─ Sources:\n │  *   80. Webcam (V4L2)\n";
        let (sinks, sources) = parse_wpctl(text);
        assert_eq!(sinks.len(), 2);
        assert_eq!((sinks[0].id.as_str(), sinks[0].default), ("60", true));
        assert_eq!((sinks[1].name.as_str(), sinks[1].default), ("HDMI", false));
        assert_eq!(sources.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Webcam Mic"]);
    }
}
