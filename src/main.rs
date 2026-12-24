//! Nexus-7: a retro CRT desktop that runs directly on the Linux console.
mod apps;
mod auth;
mod b64;
mod backend;
mod bridge;
mod config;
mod desktop;
mod fetch;
mod font;
mod gui;
mod history;
mod icons;
mod input;
mod ipc;
mod lock;
mod notices;
mod menu;
mod platform;
mod power;
mod raster;
mod seatd;
mod supervise;
mod theme;
mod tiles;
mod ui;
mod util;
mod wallpaper;

use anyhow::{Context, Result, bail};
use backend::{Host, PixelHost, Waker, headless::Headless, tui::TuiHost};
use config::Config;
use desktop::{Desktop, Request};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use theme::Theme;

static REDRAW: AtomicBool = AtomicBool::new(true);

/// Asks the main loop for another pass. Safe to call from any thread.
pub fn request_redraw(waker: &Waker) {
    if !REDRAW.swap(true, Ordering::AcqRel) {
        waker();
    }
}

const HELP: &str = "\
Nexus-7: a retro CRT desktop for the Linux console

Usage: nexus7 [--backend auto|kms|window|tui] [--size WxH]
       nexus7 COMMAND [ARGUMENTS]

Without a command the desktop starts. On a console it draws to the screen itself;
inside Wayland or X11 it opens a window; anywhere else it uses the terminal.

Commands for the running desktop:
  open PATH|URL       open a file, folder or address
  browse [URL]        start the web browser
  gui PROGRAM ...     run a graphical program (through Cage on the console)
  term PROGRAM ...    run a program in a terminal window
  run LINE            same as the Run dialog
  notify TEXT         show a message
  theme NAME          switch the theme
  windows             list open windows
  screenshot          save the screen to ~/Pictures

Other commands:
  fetch               print a summary of this system

Testing: nexus7 --headless WxH SCRIPT   run a script of keys and clicks without a screen
";

fn parse_size(s: &str) -> Result<(usize, usize)> {
    let (w, h) = s.split_once('x').context("sizes look like 1280x800")?;
    let size = (w.parse()?, h.parse()?);
    if !(320..=16384).contains(&size.0) || !(200..=16384).contains(&size.1) {
        bail!("{s} is out of range");
    }
    Ok(size)
}

fn main() {
    if let Err(e) = start() {
        eprintln!("nexus7: {e:#}");
        std::process::exit(1);
    }
}

fn start() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut backend = "auto".to_string();
    let mut size = (1280, 800);
    let mut script = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().with_context(|| format!("{a} needs a value"));
        match a.as_str() {
            "-h" | "--help" | "help" => {
                print!("{HELP}");
                return Ok(());
            }
            "-V" | "--version" => {
                println!("nexus7 {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--backend" => backend = value()?.clone(),
            "--size" => size = parse_size(value()?)?,
            "--headless" => {
                size = parse_size(value()?)?;
                script = Some(std::fs::read_to_string(value()?)?);
            }
            "fetch" => {
                fetch::print();
                return Ok(());
            }
            "gui-session" => std::process::exit(gui::session(it.as_slice())?),
            "gui-supervise" => {
                let mut rest: Vec<String> = it.cloned().collect();
                if rest.first().is_some_and(|a| a == "--") {
                    rest.remove(0);
                }
                std::process::exit(supervise::run(rest)?);
            }
            cmd if cmd.starts_with('-') => bail!("unknown option {cmd}; see nexus7 --help"),
            cmd => {
                let mut rest: Vec<String> = it.cloned().collect();
                if cmd == "open"
                    && let Some(p) = rest.first_mut()
                    && !desktop::is_url(p)
                {
                    // The desktop has its own working directory.
                    *p = std::path::absolute(&*p)?.to_string_lossy().into_owned();
                }
                let text = ipc::send(cmd, rest)?;
                if !text.is_empty() {
                    println!("{text}");
                }
                return Ok(());
            }
        }
    }
    let (cfg, problem) = Config::load();
    let theme = Theme::load(&cfg.theme, cfg.accent());
    let (host, note): (Box<dyn Host>, _) = match script {
        Some(s) => (Box::new(PixelHost::new(Headless::new(size, &s), &theme, &cfg)?), None),
        None => open_host(&backend, size, &theme, &cfg)?,
    };
    run(host, cfg, theme, problem.or(note))
}

fn open_host(name: &str, size: (usize, usize), theme: &Theme, cfg: &Config) -> Result<(Box<dyn Host>, Option<String>)> {
    let nested = ["WAYLAND_DISPLAY", "DISPLAY"].iter().any(|v| std::env::var_os(v).is_some_and(|v| !v.is_empty()));
    match name {
        "tui" => Ok((Box::new(TuiHost::new(theme, cfg)?), None)),
        #[cfg(feature = "window")]
        "window" => window(size, theme, cfg).map(|h| (h, None)),
        #[cfg(feature = "kms")]
        "kms" => kms(theme, cfg).map(|h| (h, None)),
        "auto" => {
            let first = if nested { "window" } else { "kms" };
            open_host(first, size, theme, cfg).or_else(|e| {
                // A terminal always works, if less prettily.
                let note = format!("Using the text display: {e:#}");
                Ok((Box::new(TuiHost::new(theme, cfg)?) as Box<dyn Host>, Some(note)))
            })
        }
        _ => {
            let _ = size;
            bail!("no display named {name:?} in this build")
        }
    }
}

#[cfg(feature = "window")]
fn window(size: (usize, usize), theme: &Theme, cfg: &Config) -> Result<Box<dyn Host>> {
    let screen = backend::window::WindowScreen::new((size.0 as u32, size.1 as u32))?;
    Ok(Box::new(PixelHost::new(screen, theme, cfg)?))
}

#[cfg(feature = "kms")]
fn kms(theme: &Theme, cfg: &Config) -> Result<Box<dyn Host>> {
    Ok(Box::new(PixelHost::new(backend::kms::KmsScreen::new(cfg)?, theme, cfg)?))
}

fn screenshot_path() -> PathBuf {
    let home = config::home();
    let dir = home.join("Pictures");
    let t = util::local_time(util::now());
    let name = format!(
        "nexus7-{:04}{:02}{:02}-{:02}{:02}{:02}.png",
        t.tm_year + 1900,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
        t.tm_sec
    );
    if std::fs::create_dir_all(&dir).is_ok() { dir.join(name) } else { home.join(name) }
}

fn run(mut host: Box<dyn Host>, cfg: Config, theme: Theme, note: Option<String>) -> Result<()> {
    let waker = host.waker();
    let server = ipc::Server::start(waker.clone())?;
    // SAFETY: only the socket threads exist yet and they do not touch the environment.
    unsafe {
        std::env::set_var("NEXUS7_SOCKET", server.path());
    }
    let mut desk = Desktop::new(cfg, theme, platform::detect(), waker);
    if std::env::var_os("NEXUS7_DEBUG").is_some() {
        eprintln!("nexus7: {}", host.describe());
    }
    if let Some(n) = note {
        desk.notify(n);
    }
    desk.welcome();
    desk.start_power(host.owns_display());
    let mut blanked = false;
    const FRAME: Duration = Duration::from_millis(12);
    let mut drawn = Instant::now() - FRAME;
    let mut dirty = true;
    let mut gui_sessions: Vec<GuiSession> = Vec::new();
    let mut next_gui_id = 1u64;
    while !desk.quit {
        dirty |= REDRAW.swap(false, Ordering::AcqRel);
        while let Ok(call) = server.calls.try_recv() {
            desk.answer(call);
            dirty = true;
        }
        // Another console is in front: whoever is there is not idle.
        if !host.active() {
            desk.touch();
        }
        let mut timeout = desk.tick();
        for r in std::mem::take(&mut desk.requests) {
            dirty = true;
            let r = match r {
                Request::Gui(argv) => match gui_sessions.iter_mut().find_map(|s| s.sup.take_over(&argv).then_some(s.id)) {
                    Some(id) => Request::GuiRestore(id),
                    None => Request::Gui(argv),
                },
                other => other,
            };
            // Nothing may take the screen from the lock.
            if desk.locked() && matches!(r, Request::Gui(_) | Request::GuiRestore(_) | Request::Screenshot) {
                continue;
            }
            let clipboard = desk.clipboard().to_string();
            match r {
                Request::Gui(argv) => match gui::launch(host.as_mut(), argv, &clipboard, &mut |t| desk.set_clipboard(t)) {
                    Ok(gui::GuiOutcome::Exited(msg)) => {
                        if let Some(m) = msg {
                            desk.notify(m);
                        }
                    }
                    Ok(gui::GuiOutcome::Minimized(sup, reason)) => {
                        let id = next_gui_id;
                        next_gui_id += 1;
                        if reason.is_empty() {
                            desk.notify(format!("{} keeps running; click its taskbar button to go back", sup.name()));
                        }
                        desk.add_gui_task(id, sup.name().to_string());
                        gui_sessions.push(GuiSession { id, sup });
                        desk.came_back(id, &reason);
                    }
                    Err(e) => desk.notify(format!("{e:#}")),
                },
                Request::GuiRestore(id) => {
                    if let Some(pos) = gui_sessions.iter().position(|s| s.id == id) {
                        let session = gui_sessions.remove(pos);
                        match gui::resume(host.as_mut(), session.sup, &clipboard, &mut |t| desk.set_clipboard(t)) {
                            Ok(gui::GuiOutcome::Exited(msg)) => {
                                desk.remove_gui_task(id);
                                if let Some(m) = msg {
                                    desk.notify(m);
                                }
                            }
                            Ok(gui::GuiOutcome::Minimized(sup, reason)) => {
                                gui_sessions.push(GuiSession { id, sup });
                                desk.came_back(id, &reason);
                            }
                            Err(e) => {
                                desk.remove_gui_task(id);
                                desk.notify(format!("{e:#}"));
                            }
                        }
                    }
                }
                Request::GuiKill(id) => {
                    if let Some(pos) = gui_sessions.iter().position(|s| s.id == id) {
                        let mut session = gui_sessions.remove(pos);
                        session.sup.kill();
                        desk.remove_gui_task(id);
                    }
                }
                Request::Reconfigure => host.configure(&desk.theme, &desk.cfg)?,
                Request::Suspend => {
                    host.draw(&mut |f| {
                        let area = f.area();
                        desk.render(area, f.buffer_mut());
                    })?;
                    desk.suspend_now();
                }
                Request::Screenshot => {
                    let path = screenshot_path();
                    match host.screenshot(&path) {
                        Ok(()) => desk.notify(format!("Saved {}", util::tilde(&path))),
                        Err(e) => desk.notify(format!("{e:#}")),
                    }
                }
            }
        }
        // Background GUI sessions report over their pipes: clipboard text and goodbyes.
        let mut i = 0;
        while i < gui_sessions.len() {
            let events = gui_sessions[i].sup.poll_events();
            let mut gone = false;
            for ev in events {
                match ev {
                    gui::SupEvent::Clipboard(t) => {
                        desk.set_clipboard(t);
                        dirty = true;
                    }
                    gui::SupEvent::Exited(_) | gui::SupEvent::Eof => gone = true,
                    _ => {}
                }
            }
            if gone {
                let mut session = gui_sessions.remove(i);
                let name = session.sup.name().to_string();
                session.sup.kill();
                desk.remove_gui_task(session.id);
                desk.notify(format!("{name} closed"));
                dirty = true;
            } else {
                i += 1;
            }
        }
        // Text copied on the desktop is offered to every running GUI session.
        if desk.take_clipboard_dirty() {
            let text = desk.clipboard().to_string();
            for s in &mut gui_sessions {
                s.sup.send_clipboard(&text);
            }
        }
        if desk.blanked() != blanked {
            blanked = desk.blanked();
            host.set_blank(blanked)?;
        }
        if dirty {
            // Programs can print faster than frames are worth drawing.
            let wait = FRAME.saturating_sub(drawn.elapsed());
            if wait.is_zero() {
                host.draw(&mut |f| {
                    let area = f.area();
                    desk.render(area, f.buffer_mut());
                })?;
                drawn = Instant::now();
                dirty = false;
            } else {
                timeout = timeout.min(wait);
            }
        }
        let started = Instant::now();
        for ev in host.poll(timeout)? {
            desk.event(ev);
            dirty = true;
        }
        // A full wait means a clock, animation or statistic is due.
        dirty |= started.elapsed() >= timeout;
    }
    for mut session in gui_sessions {
        session.sup.kill();
    }
    Ok(())
}

struct GuiSession {
    id: u64,
    sup: gui::Supervised,
}
