//! Supervisor for one GUI session: it holds the console, runs Cage against our in-process
//! seatd server, and relays messages between the desktop and the session inside Cage.
//!
//! Line based protocol with the desktop:
//!   stdout  "event active" | "event minimized" | "event restore-failed <why>" |
//!           "event exited <code>" | "clipboard <base64>"
//!   fd $NEXUS7_CTL_FD  "e" (restore) | "c <base64>" (clipboard) | "o <base64>" (run a command)
//! "c" and "o" are passed on to `gui-session` over fd $NEXUS7_LINK_FD, as is "p " after a
//! restore (take the desktop portals back if another session has them), and it sends back
//! "clipboard <base64>". Cage writes a byte to fd $NEXUS7_SWITCH_FD: "s" on Super+Esc, "l" on
//! Super+L and "v" on Super+V. "event minimized" may carry why the screen was given up.
use anyhow::{Context, Result};
use std::{
    env,
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::unix::{
        fs::PermissionsExt,
        io::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        net::{UnixListener, UnixStream},
        process::CommandExt,
    },
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use crate::{
    config::Config,
    power::Activity,
    seatd::{SeatEvent, SeatServer},
};

// linux/vt.h and linux/kd.h
const VT_SETMODE: libc::c_ulong = 0x5602;
const VT_RELDISP: libc::c_ulong = 0x5605;
const VT_ACTIVATE: libc::c_ulong = 0x5606;
const KDSETMODE: libc::c_ulong = 0x4B3A;
const KDGKBMODE: libc::c_ulong = 0x4B44;
const KDSKBMODE: libc::c_ulong = 0x4B45;
const K_OFF: libc::c_long = 4;
const K_UNICODE: libc::c_int = 3;
const KD_TEXT: libc::c_long = 0;
const KD_GRAPHICS: libc::c_long = 1;
const VT_AUTO: libc::c_char = 0;
const VT_PROCESS: libc::c_char = 1;
const VT_ACKACQ: libc::c_long = 2;

#[repr(C)]
struct VtMode {
    mode: libc::c_char,
    waitv: libc::c_char,
    relsig: libc::c_short,
    acqsig: libc::c_short,
    frsig: libc::c_short,
}

/// The desktop's console, which the supervisor controls while Cage is on screen.
struct Vt {
    tty: File,
    old_kb: libc::c_int,
    held: bool,
}

impl Vt {
    fn grab() -> Result<Vt> {
        // The controlling terminal: unlike /dev/tty0, a normal user may open and control it.
        let tty = OpenOptions::new().read(true).write(true).open("/dev/tty").context("no controlling terminal")?;
        let mut old_kb: libc::c_int = 0;
        // SAFETY: KDGKBMODE stores one int and fails on anything but a console.
        if unsafe { libc::ioctl(tty.as_raw_fd(), KDGKBMODE, &mut old_kb) } != 0 {
            return Err(std::io::Error::last_os_error()).context("not running on a Linux virtual console");
        }
        // Left off by a session that was killed: restoring that would leave a dead keyboard.
        if old_kb == K_OFF as libc::c_int {
            old_kb = K_UNICODE;
        }
        // SAFETY: plain ioctls; VtMode has the layout of the kernel's struct vt_mode.
        unsafe {
            libc::ioctl(tty.as_raw_fd(), KDSKBMODE, K_OFF);
            libc::ioctl(tty.as_raw_fd(), KDSETMODE, KD_GRAPHICS);
            let mode = VtMode {
                mode: VT_PROCESS,
                waitv: 0,
                relsig: libc::SIGUSR1 as libc::c_short,
                acqsig: libc::SIGUSR2 as libc::c_short,
                frsig: 0,
            };
            if libc::ioctl(tty.as_raw_fd(), VT_SETMODE, &mode) < 0 {
                return Err(std::io::Error::last_os_error()).context("taking over the console");
            }
        }
        Ok(Vt { tty, old_kb, held: true })
    }

    fn release(&mut self) {
        if !self.held {
            return;
        }
        // SAFETY: plain ioctls restoring the console; failures are not actionable here.
        unsafe {
            let mode = VtMode { mode: VT_AUTO, waitv: 0, relsig: 0, acqsig: 0, frsig: 0 };
            libc::ioctl(self.tty.as_raw_fd(), VT_SETMODE, &mode);
            libc::ioctl(self.tty.as_raw_fd(), KDSETMODE, KD_TEXT);
            libc::ioctl(self.tty.as_raw_fd(), KDSKBMODE, self.old_kb as libc::c_long);
        }
        self.held = false;
    }

    fn ioctl(&self, request: libc::c_ulong, arg: libc::c_long) {
        // SAFETY: every request passed here takes a plain integer argument.
        unsafe { libc::ioctl(self.tty.as_raw_fd(), request, arg) };
    }
}

impl Drop for Vt {
    fn drop(&mut self) {
        self.release();
    }
}

pub(crate) fn pipe_cloexec() -> Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    // SAFETY: plain pipe2 into our array.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(std::io::Error::last_os_error()).context("creating a pipe");
    }
    // SAFETY: both descriptors are fresh and owned by us.
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// Duplicates a descriptor to a number well above the ones handed to children.
fn dup_high(fd: RawFd) -> Result<File> {
    // SAFETY: fcntl only duplicates; the result is checked.
    let new = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 20) };
    if new < 0 {
        return Err(std::io::Error::last_os_error()).context("duplicating a descriptor");
    }
    // SAFETY: fresh descriptor owned by us.
    Ok(unsafe { File::from_raw_fd(new) })
}

/// Installs handlers that turn signals into bytes on a pipe.
fn signal_pipe() -> Result<File> {
    let (r, w) = pipe_cloexec()?;
    // SAFETY: the write end is published before any handler is installed and kept
    // open (forgotten) for the rest of the process.
    unsafe { (&raw mut SIG_PIPE).write(w.as_raw_fd()) };
    for sig in [libc::SIGUSR1, libc::SIGUSR2, libc::SIGCHLD, libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        // SAFETY: the handler only calls write(2), which is async-signal-safe.
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = handle_signal as *const () as usize;
            libc::sigemptyset(&mut sa.sa_mask);
            sa.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
            libc::sigaction(sig, &sa, std::ptr::null_mut());
        }
    }
    std::mem::forget(w);
    Ok(File::from(r))
}

static mut SIG_PIPE: RawFd = -1;

unsafe extern "C" fn handle_signal(sig: i32, _: *mut libc::siginfo_t, _: *mut libc::c_void) {
    let byte = match sig {
        libc::SIGUSR1 => b'r',
        libc::SIGUSR2 => b'a',
        libc::SIGCHLD => b'x',
        _ => b'q',
    };
    // SAFETY: SIG_PIPE is written once before this handler can run; write(2) is
    // async-signal-safe and its result is intentionally ignored.
    unsafe { libc::write((&raw const SIG_PIPE).read(), (&raw const byte).cast(), 1) };
}

pub(crate) fn map_fd(fd: RawFd, target: RawFd) -> std::io::Result<()> {
    // SAFETY: plain descriptor juggling inside the child before exec.
    unsafe {
        if fd != target {
            if libc::dup2(fd, target) < 0 {
                return Err(std::io::Error::last_os_error());
            }
        } else {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

fn emit(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

/// Appends what is readable to `buf` and returns the complete lines; `None` at end of file.
fn read_lines(from: &mut impl Read, buf: &mut Vec<u8>) -> Option<Vec<String>> {
    let mut chunk = [0u8; 16384];
    match from.read(&mut chunk) {
        Ok(0) => return None,
        Ok(n) => buf.extend_from_slice(&chunk[..n]),
        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
        Err(_) => return None,
    }
    let mut lines = Vec::new();
    while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
        let line: Vec<u8> = buf.drain(..=pos).collect();
        lines.push(String::from_utf8_lossy(&line[..pos]).into_owned());
    }
    Some(lines)
}

struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn stop_child(child: &mut Child) {
    // SAFETY: plain signal to our own child.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    for _ in 0..20 {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Takes the screen from Cage and waits a moment for it to let go of the seat.
fn pause_seat(seat: &mut SeatServer) {
    if seat.deactivate().is_err() {
        return;
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let mut one = [libc::pollfd { fd: seat.fd(), events: libc::POLLIN, revents: 0 }];
        // SAFETY: polling our own pollfd.
        if unsafe { libc::poll(one.as_mut_ptr(), 1, 100) } <= 0 {
            continue;
        }
        if matches!(seat.dispatch(), Ok(SeatEvent::DisableAck | SeatEvent::Closed) | Err(_)) {
            break;
        }
    }
}

/// Gives the screen back to the desktop while Cage keeps running.
fn minimize(seat: &mut Option<SeatServer>, vt: &mut Vt, reason: &str) {
    if let Some(s) = seat {
        pause_seat(s);
    }
    vt.release();
    emit(format!("event minimized {reason}").trim_end());
}

/// Runs one GUI session; returns when the program exits for good.
pub fn run(argv: Vec<String>) -> Result<i32> {
    let ctl_fd: RawFd = env::var("NEXUS7_CTL_FD").ok().and_then(|v| v.parse().ok()).context("missing NEXUS7_CTL_FD")?;
    let mut ctl = dup_high(ctl_fd)?;
    // SAFETY: the desktop passed this descriptor to us and nothing else uses it.
    drop(unsafe { OwnedFd::from_raw_fd(ctl_fd) });

    let runtime = env::var("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    let dir = PathBuf::from(format!("{runtime}/nexus7-seat-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let _cleanup = Cleanup(dir.clone());
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let sock = dir.join("seatd.sock");
    let listener = UnixListener::bind(&sock).context("creating the seat socket")?;
    listener.set_nonblocking(true)?;

    let mut signals = signal_pipe()?;
    let mut vt = Vt::grab()?;

    let (sw_r, sw_w) = pipe_cloexec()?;
    let mut switch = File::from(sw_r);
    let (mut link, link_child) = UnixStream::pair().context("creating the session link")?;
    let sw_high = dup_high(sw_w.as_raw_fd())?;
    let link_high = dup_high(link_child.as_raw_fd())?;
    drop(link_child);

    let log = crate::gui::log_file()?;
    let cage_path = env::var("NEXUS7_CAGE").unwrap_or_else(|_| "cage".into());
    let mut cmd = Command::new(cage_path);
    // Programs type with the layouts chosen in Settings, and the pointer behaves as it does
    // on the desktop.
    let cfg = Config::load().0;
    let (layout, variant, options) = cfg.xkb();
    cmd.env("NEXUS7_TAP", u8::from(cfg.tap_to_click).to_string())
        .env("NEXUS7_NATURAL", u8::from(cfg.natural_scroll).to_string())
        .env("NEXUS7_SPEED", ((cfg.mouse_speed.clamp(-1.0, 1.0) * 1000.0) as i32).to_string());
    cmd.env("XKB_DEFAULT_LAYOUT", layout).env("XKB_DEFAULT_VARIANT", variant).env("XKB_DEFAULT_OPTIONS", options);
    // -s keeps Ctrl+Alt+Fn working.
    cmd.args(["-s", "--"])
        .arg(crate::util::own_path())
        .arg("gui-session")
        .args(&argv)
        .env("LIBSEAT_BACKEND", "seatd")
        .env("SEATD_SOCK", &sock)
        .env("NEXUS7_SWITCH_FD", "3")
        .env("NEXUS7_LINK_FD", "5")
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    let (sw_raw, link_raw) = (sw_high.as_raw_fd(), link_high.as_raw_fd());
    // SAFETY: the closure only renumbers descriptors.
    unsafe { cmd.pre_exec(move || map_fd(sw_raw, 3).and_then(|()| map_fd(link_raw, 5))) };
    let mut cage = cmd.spawn().context("starting cage")?;
    // `link_high` and `sw_high` stay open so that Cage can be started a second time.
    let started = Instant::now();
    let mut software = env::var_os("WLR_RENDERER").is_some();

    emit("event active");
    let mut seat: Option<SeatServer> = None;
    let mut minimized = false;
    // Another console is in front.
    let mut away = false;
    let mut power = Config::load().0.power;
    let mut activity = Activity::new();
    let mut checked = Instant::now();
    let mut linked = true;
    let mut ctl_buf: Vec<u8> = Vec::new();
    let mut link_buf: Vec<u8> = Vec::new();

    let code = 'session: loop {
        let pollin = |fd: RawFd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        // poll() skips negative descriptors.
        let mut fds = [
            pollin(signals.as_raw_fd()),
            pollin(switch.as_raw_fd()),
            pollin(ctl.as_raw_fd()),
            pollin(if linked { link.as_raw_fd() } else { -1 }),
            pollin(seat.as_ref().map_or(-1, SeatServer::fd)),
            pollin(if seat.is_none() { listener.as_raw_fd() } else { -1 }),
        ];
        // SAFETY: fds is a valid array of its stated length.
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 1000) } < 0 {
            continue;
        }

        // Idle time, the lid and the battery still count while Cage has the screen.
        if !minimized && !away && checked.elapsed() >= Duration::from_secs(1) {
            checked = Instant::now();
            if let Some(reason) = activity.check(&power) {
                minimize(&mut seat, &mut vt, reason);
                minimized = true;
                continue;
            }
        }

        // The link goes first so that text copied just before Super+Esc is not left behind.
        if fds[3].revents != 0 {
            match read_lines(&mut link, &mut link_buf) {
                Some(lines) => lines.iter().filter(|l| l.starts_with("clipboard ")).for_each(|l| emit(l)),
                None => linked = false,
            }
        }

        if fds[0].revents != 0 {
            let mut buf = [0u8; 16];
            let n = signals.read(&mut buf).unwrap_or(0);
            for &b in &buf[..n] {
                match b {
                    b'q' => {
                        // Without the seat Cage cannot wait on us while it shuts down.
                        drop(seat.take());
                        stop_child(&mut cage);
                        break 'session None;
                    }
                    b'x' => {
                        if let Ok(Some(status)) = cage.try_wait() {
                            // Cage gives up at once on graphics it cannot drive with OpenGL,
                            // so try once more with drawing done by the processor.
                            if !status.success() && !software && !minimized && started.elapsed() < Duration::from_secs(5) {
                                eprintln!("nexus7: cage failed ({status}); trying software rendering");
                                software = true;
                                drop(seat.take());
                                cmd.env("WLR_RENDERER", "pixman");
                                cage = cmd.spawn().context("starting cage")?;
                                continue 'session;
                            }
                            break 'session Some(status.code().unwrap_or(-1));
                        }
                    }
                    // The console is being switched away.
                    b'r' => {
                        if let Some(s) = &mut seat {
                            let _ = s.deactivate();
                        }
                        vt.ioctl(VT_RELDISP, 1);
                        away = true;
                    }
                    b'a' => {
                        away = false;
                        activity.reset();
                        vt.ioctl(VT_RELDISP, VT_ACKACQ);
                        if let Some(s) = &mut seat {
                            let _ = s.activate();
                        }
                    }
                    _ => {}
                }
            }
        }

        if fds[1].revents != 0 {
            let mut buf = [0u8; 16];
            let n = switch.read(&mut buf).unwrap_or(0);
            if !minimized && n > 0 {
                let reason = match buf[n - 1] {
                    b'l' => "lock",
                    b'v' => "clipboard",
                    _ => "",
                };
                minimize(&mut seat, &mut vt, reason);
                minimized = true;
            }
            // The seat may have been dispatched meanwhile; poll again.
            continue;
        }

        if fds[2].revents != 0 {
            let Some(lines) = read_lines(&mut ctl, &mut ctl_buf) else {
                // The desktop went away: take the session down too.
                drop(seat.take());
                stop_child(&mut cage);
                break 'session None;
            };
            for line in lines {
                if line == "e" && minimized {
                    match Vt::grab() {
                        Ok(new_vt) => {
                            vt = new_vt;
                            if let Some(s) = &mut seat {
                                let _ = s.activate();
                            }
                            minimized = false;
                            power = Config::load().0.power;
                            activity.reset();
                            // Another program may have taken the screen-sharing portals meanwhile.
                            let _ = writeln!(link, "p ");
                            emit("event active");
                        }
                        Err(e) => emit(&format!("event restore-failed {e:#}")),
                    }
                } else if line.starts_with("c ") || line.starts_with("o ") {
                    let _ = writeln!(link, "{line}");
                }
            }
        }

        if fds[4].revents != 0
            && let Some(s) = &mut seat
        {
            match s.dispatch() {
                Ok(SeatEvent::SwitchVt(target)) => {
                    let _ = s.deactivate();
                    vt.ioctl(VT_ACTIVATE, target as libc::c_long);
                }
                Ok(SeatEvent::Closed) | Err(_) => seat = None,
                _ => {}
            }
        }

        if fds[5].revents != 0 {
            match listener.accept() {
                Ok((conn, _)) => {
                    // Cage says OPEN_SEAT immediately; do not stall if it does not.
                    conn.set_read_timeout(Some(Duration::from_secs(10)))?;
                    match SeatServer::accept(conn, Box::new(crate::seatd::default_opener)) {
                        Ok(s) => seat = Some(s),
                        Err(e) => eprintln!("nexus7: seat: {e:#}"),
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e).context("accepting the compositor"),
            }
        }
    };

    vt.release();
    match code {
        Some(c) => {
            emit(&format!("event exited {c}"));
            Ok(c)
        }
        None => Ok(1),
    }
}
