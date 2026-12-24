//! Fallback for ordinary terminals and SSH: icons and wallpaper become half blocks.
use super::{Host, Waker};
use crate::{
    config::Config,
    input::{Button, Event, Key, KeyEv, Mods, Pointer},
    theme::{Rgb, Theme},
    tiles::{self, Tile},
    wallpaper,
};
use anyhow::{Result, bail};
use ratatui::{
    Frame, Terminal,
    backend::{Backend, CrosstermBackend},
    buffer::Cell,
    crossterm::{
        self,
        event::{self as ct, KeyCode, KeyModifiers, MouseEventKind},
        execute,
        terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
    },
    layout::Size,
    style::Color,
};
use std::{
    io::{Stdout, stdout},
    path::Path,
    sync::{Arc, mpsc},
    time::Duration,
};

const CELL: (usize, usize) = (4, 8);

enum Msg {
    Input(ct::Event),
    Wake,
}

pub struct TuiHost {
    term: Terminal<CrosstermBackend<Stdout>>,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    wall: Vec<u32>,
    size: Size,
    theme: Theme,
    cfg: Config,
    pointer: Pointer,
    suspended: bool,
}

fn enter() -> Result<()> {
    terminal::enable_raw_mode()?;
    execute!(stdout(), EnterAlternateScreen, ct::EnableMouseCapture, ct::EnableBracketedPaste, crossterm::cursor::Hide)?;
    Ok(())
}

fn leave() {
    let _ = execute!(
        stdout(),
        ct::DisableBracketedPaste,
        ct::DisableMouseCapture,
        LeaveAlternateScreen,
        crossterm::cursor::Show
    );
    let _ = terminal::disable_raw_mode();
}

impl TuiHost {
    pub fn new(theme: &Theme, cfg: &Config) -> Result<TuiHost> {
        enter()?;
        let (tx, rx) = mpsc::channel();
        let input = tx.clone();
        std::thread::spawn(move || {
            while let Ok(ev) = ct::read() {
                if input.send(Msg::Input(ev)).is_err() {
                    break;
                }
            }
        });
        let term = Terminal::new(CrosstermBackend::new(stdout()))?;
        let mut h = TuiHost {
            term,
            tx,
            rx,
            wall: vec![],
            size: Size::ZERO,
            theme: theme.clone(),
            cfg: cfg.clone(),
            pointer: Pointer::default(),
            suspended: false,
        };
        h.rebuild()?;
        Ok(h)
    }

    fn rebuild(&mut self) -> Result<()> {
        tiles::configure(CELL, true);
        self.size = self.term.size()?;
        let (w, h) = (self.size.width as usize * CELL.0, self.size.height as usize * CELL.1);
        self.wall = if w * h == 0 { vec![] } else { wallpaper::render(w, h, &self.theme, &self.cfg.wallpaper) };
        self.term.clear()?;
        Ok(())
    }

    /// Average wallpaper colour behind the upper or lower half of a cell.
    fn wall_half(&self, x: u16, y: u16, half: usize) -> Rgb {
        let w = self.size.width as usize * CELL.0;
        let start = |yy: usize| (y as usize * CELL.1 + half * CELL.1 / 2 + yy) * w + x as usize * CELL.0;
        average((0..CELL.1 / 2).flat_map(|yy| self.wall[start(yy)..start(yy) + CELL.0].iter().copied()))
    }
}

fn average(px: impl Iterator<Item = u32>) -> Rgb {
    let (mut s, mut n) = ([0u32; 3], 0);
    for p in px {
        let c = Rgb(p).parts();
        (0..3).for_each(|i| s[i] += c[i]);
        n += 1;
    }
    let [r, g, b] = s.map(|v| v / n.max(1));
    Rgb(r << 16 | g << 8 | b)
}

fn rgb(c: Color, fallback: Rgb) -> Rgb {
    match c {
        Color::Rgb(r, g, b) => Rgb((r as u32) << 16 | (g as u32) << 8 | b as u32),
        _ => fallback,
    }
}

impl Host for TuiHost {
    fn waker(&self) -> Waker {
        let tx = std::sync::Mutex::new(self.tx.clone());
        Arc::new(move || {
            if let Ok(tx) = tx.lock() {
                let _ = tx.send(Msg::Wake);
            }
        })
    }

    fn configure(&mut self, theme: &Theme, cfg: &Config) -> Result<()> {
        self.theme = theme.clone();
        self.cfg = cfg.clone();
        self.rebuild()
    }

    fn draw(&mut self, render: &mut dyn FnMut(&mut Frame)) -> Result<()> {
        self.term.autoresize()?;
        let mut frame = self.term.get_frame();
        render(&mut frame);
        let mut buf = frame.buffer_mut().clone();
        let area = buf.area;
        if area.as_size() != self.size {
            // Resized while drawing; the resize event triggers another frame.
            return Ok(());
        }
        for y in 0..area.height {
            for x in 0..area.width {
                let cell = &buf[(x, y)];
                let c = cell.symbol().chars().next().unwrap_or(' ');
                let clear = cell.bg == Color::Reset;
                let mut new: Option<Cell> = None;
                if let Some(tile) = tiles::get(c) {
                    let fg = rgb(cell.fg, self.theme.text);
                    let half = |i: usize| {
                        let r = i * CELL.0 * CELL.1 / 2..(i + 1) * CELL.0 * CELL.1 / 2;
                        match &tile {
                            Tile::Color(px) => average(px[r].iter().copied()),
                            Tile::Mask(m) => {
                                let a = m[r.clone()].iter().map(|&v| v as f32).sum::<f32>() / (255.0 * r.len() as f32);
                                let bg = if clear { self.wall_half(x, y, i) } else { rgb(cell.bg, self.theme.surface) };
                                bg.mix(fg, a)
                            }
                        }
                    };
                    let mut n = Cell::new("▀");
                    n.set_fg(half(0).into()).set_bg(half(1).into());
                    new = Some(n);
                } else if clear {
                    let (top, bottom) = (self.wall_half(x, y, 0), self.wall_half(x, y, 1));
                    let mut n = cell.clone();
                    if c == ' ' {
                        n.set_symbol("▀").set_fg(top.into()).set_bg(bottom.into());
                    } else {
                        n.set_bg(top.mix(bottom, 0.5).into());
                    }
                    new = Some(n);
                }
                if let Some(n) = new {
                    buf[(x, y)] = n;
                }
            }
        }
        *self.term.current_buffer_mut() = buf;
        self.term.flush()?;
        self.term.swap_buffers();
        Backend::flush(self.term.backend_mut())?;
        Ok(())
    }

    fn poll(&mut self, timeout: Duration) -> Result<Vec<Event>> {
        let mut out = vec![];
        let mut next = self.rx.recv_timeout(timeout).ok();
        while let Some(msg) = next {
            if let Msg::Input(ev) = msg
                && !self.suspended
            {
                match ev {
                    ct::Event::Key(k) if k.kind != ct::KeyEventKind::Release => {
                        out.extend(translate(k).map(Event::Key));
                    }
                    ct::Event::Mouse(m) => {
                        let mods = mods(m.modifiers);
                        out.extend(self.pointer.motion(m.column, m.row, mods).map(Event::Mouse));
                        let b = |b| match b {
                            ct::MouseButton::Left => Button::Left,
                            ct::MouseButton::Right => Button::Right,
                            ct::MouseButton::Middle => Button::Middle,
                        };
                        match m.kind {
                            MouseEventKind::Down(k) => out.push(Event::Mouse(self.pointer.button(b(k), true, mods))),
                            MouseEventKind::Up(k) => out.push(Event::Mouse(self.pointer.button(b(k), false, mods))),
                            MouseEventKind::ScrollUp => out.push(Event::Mouse(self.pointer.wheel(-1, mods))),
                            MouseEventKind::ScrollDown => out.push(Event::Mouse(self.pointer.wheel(1, mods))),
                            _ => {}
                        }
                    }
                    ct::Event::Paste(s) => out.push(Event::Paste(s)),
                    ct::Event::Resize(..) => {
                        self.rebuild()?;
                        out.push(Event::Redraw);
                    }
                    _ => {}
                }
            }
            next = self.rx.try_recv().ok();
        }
        Ok(out)
    }

    fn suspend(&mut self) -> Result<()> {
        self.suspended = true;
        leave();
        Ok(())
    }

    fn resume(&mut self) -> Result<()> {
        enter()?;
        while self.rx.try_recv().is_ok() {}
        self.suspended = false;
        self.rebuild()
    }

    fn screenshot(&mut self, _: &Path) -> Result<()> {
        bail!("screenshots need the pixel display")
    }

    fn owns_display(&self) -> bool {
        std::env::var_os("WAYLAND_DISPLAY").is_none() && std::env::var_os("DISPLAY").is_none()
    }

    fn describe(&self) -> String {
        format!("terminal {}x{}", self.size.width, self.size.height)
    }
}

impl Drop for TuiHost {
    fn drop(&mut self) {
        leave();
    }
}

fn mods(m: KeyModifiers) -> Mods {
    Mods {
        ctrl: m.contains(KeyModifiers::CONTROL),
        alt: m.contains(KeyModifiers::ALT),
        shift: m.contains(KeyModifiers::SHIFT),
        logo: m.contains(KeyModifiers::SUPER),
    }
}

fn translate(k: ct::KeyEvent) -> Option<KeyEv> {
    let key = match k.code {
        KeyCode::Char(c) => Key::Char(c),
        KeyCode::Enter => Key::Enter,
        KeyCode::Esc => Key::Esc,
        KeyCode::Backspace => Key::Backspace,
        KeyCode::Tab => Key::Tab,
        KeyCode::BackTab => Key::BackTab,
        KeyCode::Up => Key::Up,
        KeyCode::Down => Key::Down,
        KeyCode::Left => Key::Left,
        KeyCode::Right => Key::Right,
        KeyCode::Home => Key::Home,
        KeyCode::End => Key::End,
        KeyCode::PageUp => Key::PageUp,
        KeyCode::PageDown => Key::PageDown,
        KeyCode::Insert => Key::Insert,
        KeyCode::Delete => Key::Delete,
        KeyCode::F(n) => Key::F(n),
        KeyCode::PrintScreen => Key::PrintScreen,
        _ => return None,
    };
    Some(KeyEv { key, mods: mods(k.modifiers) })
}
