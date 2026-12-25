//! Graphical programs: finding them and running them under Cage.
use crate::{backend::Host, config, util};
use anyhow::{Context, Result, bail};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::{
        io::{AsRawFd, FromRawFd, RawFd},
        net::UnixStream,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Default)]
pub struct DesktopEntry {
    pub id: String,
    pub name: String,
    pub exec: Vec<String>,
    pub terminal: bool,
    pub categories: Vec<String>,
    pub mime: Vec<String>,
}

fn data_dirs() -> Vec<PathBuf> {
    let sys = std::env::var("XDG_DATA_DIRS").unwrap_or_default();
    let sys = if sys.is_empty() { "/usr/local/share:/usr/share".into() } else { sys };
    let mut dirs = vec![config::user_data_home()];
    dirs.extend(sys.split(':').map(PathBuf::from));
    dirs.push("/var/lib/flatpak/exports/share".into());
    dirs
}

/// Visible applications sorted by name. Entries in earlier directories hide later ones.
pub fn entries() -> Vec<DesktopEntry> {
    let mut found: BTreeMap<String, Option<DesktopEntry>> = BTreeMap::new();
    for dir in data_dirs() {
        for e in fs::read_dir(dir.join("applications")).into_iter().flatten().flatten() {
            let id = e.file_name().to_string_lossy().into_owned();
            if id.ends_with(".desktop") && !found.contains_key(&id) {
                let parsed = fs::read_to_string(e.path()).ok().and_then(|s| parse_entry(&id, &s));
                found.insert(id, parsed);
            }
        }
    }
    let mut v: Vec<_> = found.into_values().flatten().collect();
    v.sort_by_key(|e| e.name.to_lowercase());
    v
}

fn parse_entry(id: &str, text: &str) -> Option<DesktopEntry> {
    let body = text.split("[Desktop Entry]").nth(1)?;
    let mut keys = BTreeMap::new();
    for line in body.lines().take_while(|l| !l.trim_start().starts_with('[')) {
        if let Some((k, v)) = line.split_once('=') {
            keys.entry(k.trim()).or_insert(v.trim());
        }
    }
    let on = |k: &str| keys.get(k).is_some_and(|v| *v == "true");
    let list = |k: &str| -> Vec<String> {
        keys.get(k).map(|v| v.split(';').filter(|s| !s.is_empty()).map(String::from).collect()).unwrap_or_default()
    };
    // Entries tied to one desktop are its control panels and helpers.
    if keys.get("Type") != Some(&"Application") || on("NoDisplay") || on("Hidden") || keys.contains_key("OnlyShowIn") {
        return None;
    }
    let exec: Vec<String> = util::split_command(keys.get("Exec")?)
        .into_iter()
        .filter(|a| !matches!(a.as_str(), "%i" | "%c" | "%k" | "%d" | "%D" | "%n" | "%N" | "%v" | "%m"))
        .collect();
    let program = keys.get("TryExec").copied().unwrap_or(exec.first()?);
    util::which(program)?;
    Some(DesktopEntry {
        id: id.into(),
        name: keys.get("Name")?.to_string(),
        terminal: on("Terminal"),
        categories: list("Categories"),
        mime: list("MimeType"),
        exec,
    })
}

impl DesktopEntry {
    /// Command line with `%f`-style placeholders filled in or removed.
    pub fn argv(&self, target: Option<&str>) -> Vec<String> {
        let mut used = false;
        let mut argv: Vec<String> = vec![];
        for a in &self.exec {
            match a.as_str() {
                "%f" | "%F" | "%u" | "%U" => {
                    used = true;
                    argv.extend(target.map(String::from));
                }
                _ => argv.push(a.replace("%%", "%")),
            }
        }
        if !used {
            argv.extend(target.map(String::from));
        }
        argv
    }

    pub fn section(&self) -> &'static str {
        const MAP: &[(&str, &str)] = &[
            ("Development", "Development"),
            ("Network", "Internet"),
            ("AudioVideo", "Multimedia"),
            ("Audio", "Multimedia"),
            ("Video", "Multimedia"),
            ("Graphics", "Multimedia"),
            ("Game", "Games"),
            ("Settings", "System"),
            ("System", "System"),
        ];
        MAP.iter().find(|(c, _)| self.categories.iter().any(|x| x == c)).map_or("Accessories", |m| m.1)
    }
}

const BROWSERS: &[&str] = &[
    "google-chrome-stable", "google-chrome", "firefox", "firefox-esr", "chromium", "chromium-browser",
    "microsoft-edge-stable", "brave-browser",
];

pub fn installed_browsers() -> Vec<&'static str> {
    BROWSERS.iter().copied().filter(|b| util::which(b).is_some()).collect()
}

pub fn browser_argv(configured: &str, url: Option<&str>) -> Result<Vec<String>> {
    let mut argv = util::split_command(configured);
    if argv.is_empty() {
        let first = installed_browsers().into_iter().next();
        argv.push(first.context("no web browser is installed")?.into());
    }
    argv.extend(url.map(String::from));
    Ok(argv)
}

fn program_name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

/// Chromium based browsers need to be told to use Wayland rather than X11.
fn prepare(argv: &mut Vec<String>) {
    let name = Path::new(&argv[0]).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let chromium = ["chrome", "chromium", "edge", "brave"].iter().any(|b| name.contains(b));
    if chromium && !argv.iter().any(|a| a.starts_with("--ozone-platform")) {
        argv.insert(1, "--ozone-platform=wayland".into());
    }
}

pub fn log_path() -> PathBuf {
    config::state_dir().join("gui.log")
}

pub fn log_file() -> Result<fs::File> {
    let _ = fs::create_dir_all(config::state_dir());
    Ok(fs::OpenOptions::new().create(true).append(true).open(log_path())?)
}

/// Prefers the patched Cage of `session/cage`, unless a system upgrade removed a library it needs.
fn cage() -> Option<PathBuf> {
    let patched = config::system_data_dir().join("cage");
    let works = |p: &Path| {
        let run = Command::new(p).arg("-v").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        run.is_ok_and(|s| s.success())
    };
    if works(&patched) { Some(patched) } else { util::which("cage") }
}

/// What became of a session once it left the foreground.
pub enum GuiOutcome {
    /// The program ended; the string is a problem worth mentioning.
    Exited(Option<String>),
    /// The user asked for the desktop back; the program keeps running.
    /// The second field says why, and is empty when the user just left it.
    Minimized(Supervised, String),
}

/// Events a supervisor reports over its stdout pipe.
pub enum SupEvent {
    Minimized(String),
    Active,
    Exited(i32),
    RestoreFailed(String),
    Clipboard(String),
    /// The supervisor is gone without another word.
    Eof,
}

fn parse_event(line: &[u8]) -> Option<SupEvent> {
    let line = String::from_utf8_lossy(line);
    let line = line.trim_end();
    if let Some(reason) = line.strip_prefix("event minimized") {
        Some(SupEvent::Minimized(reason.trim().to_string()))
    } else if line == "event active" {
        Some(SupEvent::Active)
    } else if let Some(code) = line.strip_prefix("event exited") {
        Some(SupEvent::Exited(code.trim().parse().unwrap_or(-1)))
    } else if let Some(m) = line.strip_prefix("event restore-failed") {
        Some(SupEvent::RestoreFailed(m.trim().to_string()))
    } else {
        line.strip_prefix("clipboard ")
            .and_then(|b| crate::b64::decode(b.trim()))
            .and_then(|v| String::from_utf8(v).ok())
            .map(SupEvent::Clipboard)
    }
}

/// A running GUI session that has been sent to the background.
pub struct Supervised {
    name: String,
    argv: Vec<String>,
    /// Clipboard text the session already has.
    clipboard: String,
    child: std::process::Child,
    ctl: fs::File,
    out: fs::File,
    buf: Vec<u8>,
}

impl Supervised {
    pub fn name(&self) -> &str {
        &self.name
    }

    fn set_blocking(&self, blocking: bool) -> Result<()> {
        // SAFETY: plain flag juggling on our own descriptor.
        unsafe {
            let flags = libc::fcntl(self.out.as_raw_fd(), libc::F_GETFL);
            if flags < 0 {
                return Err(std::io::Error::last_os_error()).context("reading pipe flags");
            }
            let next = if blocking { flags & !libc::O_NONBLOCK } else { flags | libc::O_NONBLOCK };
            if libc::fcntl(self.out.as_raw_fd(), libc::F_SETFL, next) < 0 {
                return Err(std::io::Error::last_os_error()).context("setting pipe flags");
            }
        }
        Ok(())
    }

    /// Waits for the next supervisor event; `None` means the supervisor is gone.
    fn next_event(&mut self) -> Result<Option<SupEvent>> {
        loop {
            if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=pos).collect();
                if let Some(ev) = parse_event(&line) {
                    return Ok(Some(ev));
                }
                continue;
            }
            let mut tmp = [0u8; 4096];
            match self.out.read(&mut tmp) {
                Ok(0) => return Ok(None),
                Ok(n) => self.buf.extend_from_slice(&tmp[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e).context("reading from the session supervisor"),
            }
        }
    }

    /// Collects whatever a background session reported since the last call.
    pub fn poll_events(&mut self) -> Vec<SupEvent> {
        let mut events = Vec::new();
        let mut tmp = [0u8; 16384];
        loop {
            match self.out.read(&mut tmp) {
                Ok(0) => {
                    events.push(SupEvent::Eof);
                    break;
                }
                Ok(n) => {
                    self.buf.extend_from_slice(&tmp[..n]);
                    if n < tmp.len() {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    events.push(SupEvent::Eof);
                    break;
                }
            }
        }
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=pos).collect();
            if let Some(ev) = parse_event(&line) {
                events.push(ev);
            }
        }
        events
    }

    pub fn send_clipboard(&mut self, text: &str) {
        // Offering a session its own text again would drop the richer formats it copied.
        if self.clipboard != text {
            self.clipboard = text.to_string();
            self.send('c', text.as_bytes());
        }
    }

    fn send(&mut self, kind: char, data: &[u8]) {
        let _ = self.ctl.write_all(format!("{kind} {}\n", crate::b64::encode(data)).as_bytes());
    }

    /// Whether this session already runs `argv`'s program; if so, anything new in the command
    /// (such as a web address) is handed to it. A second copy in another Cage would not work
    /// for browsers, which forward to the first one.
    pub fn take_over(&mut self, argv: &[String]) -> bool {
        let Some(program) = argv.first().and_then(|p| util::which(p)) else { return false };
        if program_name(&program) != self.name {
            return false;
        }
        let mut argv = argv.to_vec();
        prepare(&mut argv);
        if argv != self.argv {
            self.send('o', argv.join("\0").as_bytes());
        }
        true
    }

    fn ask_restore(&mut self) -> Result<()> {
        Ok(self.ctl.write_all(b"e\n")?)
    }

    /// Ends the session, politely first.
    pub fn kill(&mut self) {
        // SAFETY: plain signal to our own child.
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        for _ in 0..20 {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn_supervised(argv: &[String], name: String, cage: &Path) -> Result<Supervised> {
    let _ = fs::write(log_path(), "");
    let me = util::own_path();
    let (ctl_r, ctl_w) = crate::supervise::pipe_cloexec()?;
    let (out_r, out_w) = crate::supervise::pipe_cloexec()?;
    let log = log_file()?;
    let ctl_raw = ctl_r.as_raw_fd();
    let mut cmd = Command::new(me);
    cmd.arg("gui-supervise")
        .arg("--")
        .args(argv)
        .env("NEXUS7_CTL_FD", "4")
        .env("NEXUS7_CAGE", cage)
        .env("XDG_SESSION_TYPE", "wayland")
        .env("XDG_CURRENT_DESKTOP", "nexus7:wlroots")
        .env("MOZ_ENABLE_WAYLAND", "1")
        .env("QT_QPA_PLATFORM", "wayland;xcb")
        .stdin(Stdio::null())
        .stdout(Stdio::from(fs::File::from(out_w)))
        .stderr(Stdio::from(log));
    // SAFETY: the closure only renumbers a descriptor.
    unsafe { cmd.pre_exec(move || crate::supervise::map_fd(ctl_raw, 4)) };
    let child = cmd.spawn().context("starting the session supervisor")?;
    Ok(Supervised {
        name,
        argv: argv.to_vec(),
        clipboard: String::new(),
        child,
        ctl: fs::File::from(ctl_w),
        out: fs::File::from(out_r),
        buf: Vec::new(),
    })
}

fn early_error(started: Instant, name: &str) -> Option<String> {
    if started.elapsed() > Duration::from_secs(8) {
        return None;
    }
    Some(format!("{name} ended early: {}", last_error()))
}

/// Talks to the supervisor until the session ends or steps into the background.
fn serve(host: &mut dyn Host, mut sup: Supervised, on_clipboard: &mut dyn FnMut(String), started: Instant) -> Result<GuiOutcome> {
    loop {
        let ev = match sup.next_event() {
            Ok(ev) => ev,
            Err(e) => {
                let _ = host.resume();
                sup.kill();
                return Err(e);
            }
        };
        match ev {
            None => {
                host.resume()?;
                sup.kill();
                return Ok(GuiOutcome::Exited(early_error(started, sup.name())));
            }
            Some(SupEvent::Exited(code)) => {
                host.resume()?;
                let _ = sup.child.wait();
                let problem = if code == 0 { None } else { early_error(started, sup.name()) };
                return Ok(GuiOutcome::Exited(problem));
            }
            Some(SupEvent::Minimized(reason)) => {
                host.resume()?;
                sup.set_blocking(false)?;
                return Ok(GuiOutcome::Minimized(sup, reason));
            }
            Some(SupEvent::Clipboard(text)) => {
                sup.clipboard.clone_from(&text);
                on_clipboard(text);
            }
            Some(SupEvent::Active) => {}
            Some(SupEvent::RestoreFailed(msg)) => {
                host.resume()?;
                sup.kill();
                return Ok(GuiOutcome::Exited(Some(msg)));
            }
            Some(SupEvent::Eof) => {}
        }
    }
}

/// Runs a graphical program. On the console the screen is handed to Cage; the program can
/// step into the background and back. Inside another compositor it simply opens beside the
/// desktop.
pub fn launch(host: &mut dyn Host, mut argv: Vec<String>, clipboard: &str, on_clipboard: &mut dyn FnMut(String)) -> Result<GuiOutcome> {
    let Some(program) = argv.first().and_then(|p| util::which(p)) else {
        bail!("{} is not installed", argv.first().map_or("program", String::as_str));
    };
    if !host.owns_display() {
        let log = log_file().map(Stdio::from).unwrap_or_else(|_| Stdio::null());
        let mut child = Command::new(program)
            .args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .context("starting the program")?;
        std::thread::spawn(move || child.wait());
        return Ok(GuiOutcome::Exited(None));
    }
    let cage = cage().context("Cage is not installed; graphical programs need it")?;
    prepare(&mut argv);
    let name = program_name(&program);
    host.suspend()?;
    let started = Instant::now();
    let mut sup = match spawn_supervised(&argv, name, &cage) {
        Ok(s) => s,
        Err(e) => {
            let _ = host.resume();
            return Err(e);
        }
    };
    sup.send_clipboard(clipboard);
    serve(host, sup, on_clipboard, started)
}

/// Brings a background session back to the screen.
pub fn resume(host: &mut dyn Host, mut sup: Supervised, clipboard: &str, on_clipboard: &mut dyn FnMut(String)) -> Result<GuiOutcome> {
    host.suspend()?;
    sup.set_blocking(true)?;
    sup.send_clipboard(clipboard);
    if let Err(e) = sup.ask_restore() {
        let _ = host.resume();
        sup.kill();
        return Err(e);
    }
    serve(host, sup, on_clipboard, Instant::now())
}

fn last_error() -> String {
    let log = fs::read_to_string(log_path()).unwrap_or_default();
    log.lines()
        .rev()
        .find(|l| {
            let l = l.to_lowercase();
            l.contains("error") || l.contains("fail") || l.contains("unable") || l.contains("cannot")
        })
        .map_or_else(|| format!("see {}", util::tilde(&log_path())), |l| l.trim().chars().take(140).collect())
}

const PORTAL_BACKENDS: [&str; 2] = ["xdg-desktop-portal-wlr", "xdg-desktop-portal-gtk"];

/// Connects the session inside Cage to its supervisor: clipboard both ways, and commands
/// for programs to open beside the running one.
fn link_desktop() {
    let Some(fd) = std::env::var("NEXUS7_LINK_FD").ok().and_then(|v| v.parse::<RawFd>().ok()) else { return };
    // The programs started below must not inherit the link.
    // SAFETY: fails harmlessly if the descriptor is not open.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
        return;
    }
    // SAFETY: the supervisor passed this socket to us and nothing else uses it.
    let link = unsafe { UnixStream::from_raw_fd(fd) };
    let Ok(mut writer) = link.try_clone() else { return };
    let (copied_tx, copied_rx) = std::sync::mpsc::channel::<String>();
    let (paste_tx, paste_rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        if let Err(e) = crate::bridge::run(copied_tx, paste_rx) {
            eprintln!("nexus7: clipboard bridge off: {e:#}");
        }
    });
    std::thread::spawn(move || {
        for text in copied_rx {
            if writeln!(writer, "clipboard {}", crate::b64::encode(text.as_bytes())).is_err() {
                break;
            }
        }
    });
    std::thread::spawn(move || {
        for line in BufReader::new(link).lines().map_while(|l| l.ok()) {
            let Some((kind, data)) = line.split_once(' ') else { continue };
            let Some(text) = crate::b64::decode(data).and_then(|v| String::from_utf8(v).ok()) else { continue };
            if kind == "c" {
                let _ = paste_tx.send(text);
            } else if kind == "o" {
                let mut argv = text.split('\0');
                if let Some(Ok(mut child)) = argv.next().map(|cmd| Command::new(cmd).args(argv).spawn()) {
                    std::thread::spawn(move || child.wait());
                }
            } else if kind == "p" {
                reclaim_portals();
            }
        }
    });
}

fn quiet(c: &str, a: &[&str]) {
    let _ = Command::new("timeout").arg("3").arg(c).args(a).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

fn systemd() -> bool {
    Path::new("/run/systemd/system").exists()
}

fn portal_backends(verb: &'static str) {
    let mut a = vec!["--user", verb];
    a.extend(PORTAL_BACKENDS);
    quiet("systemctl", &a);
}

fn stop_portals() {
    // The main portal goes first: while it runs, it restarts any backend that stops.
    quiet("systemctl", &["--user", "stop", "xdg-desktop-portal"]);
    portal_backends("stop");
}

/// Points the desktop portals at this Cage, so that screen sharing captures its screen.
fn publish_display() {
    quiet(
        "dbus-update-activation-environment",
        &["--systemd", "WAYLAND_DISPLAY", "XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE", "DISPLAY"],
    );
    if systemd() {
        // A running portal keeps the display it started with.
        stop_portals();
        portal_backends("reset-failed");
        // If an earlier Cage crashed, D-Bus may still wait for a failed activation and would
        // not try again for two minutes. Starting the services directly ends that wait.
        portal_backends("start");
    }
}

/// The value of `key` in `systemctl --user show-environment` output.
fn env_value<'a>(listing: &'a str, key: &str) -> Option<&'a str> {
    listing.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
}

/// Whether the portals were last pointed at this Cage. Every Cage has its own display, and
/// while one program is in the background another may have taken the portals.
fn owns_portals() -> bool {
    let Some(ours) = std::env::var_os("WAYLAND_DISPLAY") else { return false };
    let Ok(out) = Command::new("timeout").args(["3", "systemctl", "--user", "show-environment"]).stderr(Stdio::null()).output()
    else {
        return false;
    };
    env_value(&String::from_utf8_lossy(&out.stdout), "WAYLAND_DISPLAY") == ours.to_str()
}

/// Back on screen after another program may have run: take the portals back if needed.
/// Restarting portals we already own would end a screen share in progress.
fn reclaim_portals() {
    if !systemd() || !owns_portals() {
        publish_display();
    }
}

/// Runs inside Cage: publishes the new Wayland display to D-Bus so that the desktop
/// portals capture the right screen, then runs the program and returns its exit code.
pub fn session(argv: &[String]) -> Result<i32> {
    let (cmd, args) = argv.split_first().context("no program given")?;
    link_desktop();
    publish_display();
    let status = Command::new(cmd).args(args).status().with_context(|| format!("starting {cmd}"));
    // Portals that another Cage has taken over may be serving a screen share there.
    if systemd() && owns_portals() {
        stop_portals();
    }
    Ok(status?.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_user_manager_environment() {
        let listing = "HOME=/home/a\nWAYLAND_DISPLAY_X=no\nWAYLAND_DISPLAY=wayland-2\nXDG_SESSION_TYPE=wayland\n";
        assert_eq!(env_value(listing, "WAYLAND_DISPLAY"), Some("wayland-2"));
        assert_eq!(env_value("HOME=/home/a\n", "WAYLAND_DISPLAY"), None);
    }

    #[test]
    fn parses_entries_and_expands_fields() {
        let text = "[Desktop Entry]\nType=Application\nName=Shell\nName[de]=X\nExec=sh -c \"a b\" %U\nCategories=GTK;Network;\nMimeType=text/html;\n\n[Desktop Action new]\nExec=other\n";
        let e = parse_entry("x.desktop", text).unwrap();
        assert_eq!((e.name.as_str(), e.section()), ("Shell", "Internet"));
        assert_eq!(e.argv(None), ["sh", "-c", "a b"]);
        assert_eq!(e.argv(Some("http://x")), ["sh", "-c", "a b", "http://x"]);
        assert!(parse_entry("x", &text.replace("Name=", "NoDisplay=true\nName=")).is_none());
        assert!(parse_entry("x", &text.replace("Exec=sh", "Exec=no-such-program")).is_none());
    }

    #[test]
    fn chrome_runs_on_wayland() {
        let mut argv = vec!["/usr/bin/google-chrome".into(), "https://a.b".into()];
        prepare(&mut argv);
        assert_eq!(argv[1], "--ozone-platform=wayland");
        let mut ff = vec!["firefox".to_string()];
        prepare(&mut ff);
        assert_eq!(ff, ["firefox"]);
    }
}
