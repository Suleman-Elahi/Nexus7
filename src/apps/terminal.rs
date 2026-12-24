//! Terminal window built on Alacritty's emulation core.
use super::{Action, App, Cx, Launch, MenuItem, TermSpec};
use crate::{
    backend::Waker,
    config::{self, Config},
    icons::Icon,
    input::{Button, Key, KeyEv, Mods, MouseEv, MouseKind},
    theme::{Rgb, Theme},
    util,
};
use alacritty_terminal::{
    event::{Event as TermEvent, EventListener, WindowSize},
    event_loop::{EventLoop, EventLoopSender, Msg},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionType},
    sync::FairMutex,
    term::{self, Term, TermMode, cell::Flags},
    tty,
    vte::ansi::{Color as AnsiColor, CursorShape, NamedColor},
};
use anyhow::{Context, Result};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};
use std::{
    borrow::Cow,
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
};

#[derive(Clone)]
struct Proxy {
    tx: Sender<TermEvent>,
    waker: Waker,
}

impl EventListener for Proxy {
    fn send_event(&self, event: TermEvent) {
        let _ = self.tx.send(event);
        crate::request_redraw(&self.waker);
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

impl Size {
    fn window(self) -> WindowSize {
        let (w, h) = crate::tiles::cell_size();
        WindowSize {
            num_lines: self.rows as u16,
            num_cols: self.cols as u16,
            cell_width: w as u16,
            cell_height: h as u16,
        }
    }
}

pub struct TerminalApp {
    term: Arc<FairMutex<Term<Proxy>>>,
    pty: EventLoopSender,
    events: Receiver<TermEvent>,
    size: Size,
    title: Option<String>,
    spec: TermSpec,
    /// Button and last reported cell of a drag sent to the program.
    reported: Option<(u16, u16)>,
}

/// Opens a program in a terminal that stays open until Enter is pressed.
pub fn held(title: &str, icon: Icon, argv: &[&str]) -> Action {
    Action::Launch(Launch::Terminal(TermSpec {
        argv: argv.iter().map(|s| s.to_string()).collect(),
        title: title.into(),
        icon: Some(icon),
        cwd: None,
        hold: true,
    }))
}

const HOLD: &str = r#""$@"; code=$?; if [ $code = 0 ]; then printf '\n[Press Enter to close]'; else printf '\n[Ended with code %d. Press Enter to close]' $code; fi; read -r _"#;

fn command_line(spec: &TermSpec, cfg: &Config) -> Vec<String> {
    let mut argv = spec.argv.clone();
    if argv.is_empty() {
        argv = util::split_command(&cfg.shell);
    }
    if argv.is_empty() {
        let shell = std::env::var("SHELL").ok().filter(|s| util::which(s).is_some());
        argv = vec![shell.unwrap_or_else(|| "/bin/sh".into())];
    }
    if spec.hold {
        let program = std::mem::take(&mut argv);
        argv = ["/bin/sh", "-c", HOLD, "sh"].map(String::from).to_vec();
        argv.extend(program);
    }
    argv
}

impl TerminalApp {
    pub fn new(spec: TermSpec, cfg: &Config, waker: &Waker) -> Result<TerminalApp> {
        let mut argv = command_line(&spec, cfg);
        let program = argv.remove(0);
        let bin = config::system_data_dir().join("bin");
        let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into());
        let me = crate::util::own_path();
        let env = [
            ("TERM", "xterm-256color".to_string()),
            ("COLORTERM", "truecolor".into()),
            ("TERM_PROGRAM", "nexus7".into()),
            ("BROWSER", bin.join("browse").to_string_lossy().into_owned()),
            ("NEXUS7_BIN", me),
            ("NEXUS7_THEME", cfg.theme.clone()),
            ("PATH", format!("{path}:{}", bin.display())),
        ];
        let options = tty::Options {
            shell: Some(tty::Shell::new(program, argv)),
            working_directory: Some(spec.cwd.clone().filter(|p| p.is_dir()).unwrap_or_else(config::home)),
            drain_on_exit: true,
            env: env.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        };
        let size = Size { cols: 80, rows: 24 };
        let (tx, events) = mpsc::channel();
        let proxy = Proxy { tx, waker: waker.clone() };
        let conf = term::Config { scrolling_history: 5000, ..term::Config::default() };
        let term = Arc::new(FairMutex::new(Term::new(conf, &size, proxy.clone())));
        let pty = tty::new(&options, size.window(), 0).context("opening a terminal")?;
        let event_loop = EventLoop::new(term.clone(), proxy, pty, true, false).context("starting the terminal")?;
        let pty = event_loop.channel();
        event_loop.spawn();
        Ok(TerminalApp { term, pty, events, size, title: None, spec, reported: None })
    }

    fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        let _ = self.pty.send(Msg::Input(bytes.into()));
    }

    /// Sends typed bytes and returns the view to the live screen.
    fn type_bytes(&self, bytes: Vec<u8>) {
        let mut term = self.term.lock();
        term.selection = None;
        term.scroll_display(Scroll::Bottom);
        drop(term);
        self.write(bytes);
    }

    fn copy(&self, cx: &mut Cx) {
        if let Some(s) = self.term.lock().selection_to_string().filter(|s| !s.is_empty()) {
            cx.set_clipboard(s);
        }
    }

    fn mouse_mode(&self) -> TermMode {
        *self.term.lock().mode()
    }

    fn report(&self, mode: TermMode, code: u8, x: u16, y: u16, down: bool, mods: Mods) {
        let code = code + if mods.alt { 8 } else { 0 } + if mods.ctrl { 16 } else { 0 };
        if mode.contains(TermMode::SGR_MOUSE) {
            let end = if down { 'M' } else { 'm' };
            self.write(format!("\x1b[<{code};{};{}{end}", x + 1, y + 1).into_bytes());
        } else if x < 223 && y < 223 {
            let code = if down { code } else { 3 };
            self.write(vec![0x1b, b'[', b'M', 32 + code, 33 + x as u8, 33 + y as u8]);
        }
    }
}

fn button_code(b: Button) -> u8 {
    match b {
        Button::Left => 0,
        Button::Middle => 1,
        Button::Right => 2,
    }
}

/// xterm key encoding.
fn encode(k: &KeyEv, app_cursor: bool) -> Option<Vec<u8>> {
    let m = k.mods;
    let code = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.ctrl);
    let letter = |c: char| {
        if code > 1 {
            format!("\x1b[1;{code}{c}")
        } else if app_cursor {
            format!("\x1bO{c}")
        } else {
            format!("\x1b[{c}")
        }
    };
    let tilde = |n: u8| if code > 1 { format!("\x1b[{n};{code}~") } else { format!("\x1b[{n}~") };
    let seq = match k.key {
        Key::Char(c) => {
            let mut out = vec![];
            if m.alt {
                out.push(0x1b);
            }
            if m.ctrl {
                out.push(match c.to_ascii_lowercase() {
                    c @ 'a'..='z' => c as u8 - b'a' + 1,
                    ' ' | '2' | '@' => 0,
                    '[' | '3' => 27,
                    '\\' | '4' => 28,
                    ']' | '5' => 29,
                    '^' | '6' => 30,
                    '_' | '/' | '7' | '-' => 31,
                    '?' | '8' => 127,
                    _ => return None,
                });
            } else {
                out.extend(c.encode_utf8(&mut [0; 4]).as_bytes());
            }
            return Some(out);
        }
        Key::Enter if m.alt => "\x1b\r".into(),
        Key::Enter => "\r".into(),
        Key::Esc => "\x1b".into(),
        Key::Backspace if m.ctrl => "\x08".into(),
        Key::Backspace if m.alt => "\x1b\x7f".into(),
        Key::Backspace => "\x7f".into(),
        Key::Tab => "\t".into(),
        Key::BackTab => "\x1b[Z".into(),
        Key::Up => letter('A'),
        Key::Down => letter('B'),
        Key::Right => letter('C'),
        Key::Left => letter('D'),
        Key::Home => letter('H'),
        Key::End => letter('F'),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::F(n @ 1..=4) => {
            let c = (b'P' + n - 1) as char;
            if code > 1 { format!("\x1b[1;{code}{c}") } else { format!("\x1bO{c}") }
        }
        Key::F(n @ 5..=12) => tilde([15, 17, 18, 19, 20, 21, 23, 24][n as usize - 5]),
        _ => return None,
    };
    Some(seq.into_bytes())
}

/// Moves program colours towards the theme so that everything looks like one tube.
fn tint(c: Rgb, t: &Theme) -> Rgb {
    c.mix(t.background.mix(t.text, c.luma()), 0.4)
}

fn indexed(i: u8, t: &Theme) -> Rgb {
    match i {
        0..=15 => t.ansi[i as usize],
        16..=231 => {
            let i = i as u32 - 16;
            let v = |n: u32| if n == 0 { 0 } else { 55 + n * 40 };
            tint(Rgb(v(i / 36) << 16 | v(i / 6 % 6) << 8 | v(i % 6)), t)
        }
        _ => tint(Rgb((8 + (i as u32 - 232) * 10) * 0x010101), t),
    }
}

fn resolve(c: AnsiColor, bold: bool, t: &Theme) -> Rgb {
    match c {
        AnsiColor::Spec(c) => tint(Rgb((c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32), t),
        AnsiColor::Indexed(i) => indexed(i, t),
        AnsiColor::Named(n) => match n {
            NamedColor::Background => t.surface,
            NamedColor::Foreground | NamedColor::BrightForeground | NamedColor::Cursor => t.text,
            NamedColor::DimForeground => t.dim,
            n if (n as usize) < 8 && bold => t.ansi[n as usize + 8],
            n if (n as usize) < 16 => t.ansi[n as usize],
            n => {
                let base = (n as usize).saturating_sub(NamedColor::DimBlack as usize).min(7);
                t.ansi[base].mix(t.surface, 0.4)
            }
        },
    }
}

impl TerminalApp {
    fn menu_at(&self, x: u16, y: u16, cx: &mut Cx) {
        let items = vec![
            MenuItem::cmd("Copy", Icon::File, "copy"),
            MenuItem::cmd("Paste", Icon::Edit, "paste"),
            MenuItem::separator(),
            MenuItem::cmd("Clear Scrollback", Icon::Trash, "clear"),
            MenuItem::act("New Terminal", Icon::Terminal, Action::Launch(Launch::Terminal(TermSpec::default()))),
        ];
        cx.send(Action::Popup { x, y, items });
    }
}

impl App for TerminalApp {
    fn title(&self) -> String {
        match &self.title {
            Some(t) if self.spec.argv.is_empty() => t.clone(),
            _ if !self.spec.title.is_empty() => self.spec.title.clone(),
            _ => "Terminal".into(),
        }
    }
    fn name(&self) -> String {
        if self.spec.title.is_empty() { "Terminal".into() } else { self.spec.title.clone() }
    }
    fn icon(&self) -> Icon {
        self.spec.icon.unwrap_or(Icon::Terminal)
    }
    fn size(&self) -> (u16, u16) {
        (84, 28)
    }
    fn joins_frame(&self) -> bool {
        false
    }

    fn render(&mut self, area: Rect, buf: &mut Buffer, cx: &mut Cx) {
        let t = cx.theme;
        // One column of padding keeps text off the frame.
        let size = Size { cols: (area.width as usize).saturating_sub(1).max(2), rows: area.height.max(1) as usize };
        let mut term = self.term.lock();
        if size != self.size {
            self.size = size;
            term.resize(size);
            let _ = self.pty.send(Msg::Resize(size.window()));
        }
        let content = term.renderable_content();
        let offset = content.display_offset as i32;
        let selection = content.selection;
        for cell in content.display_iter {
            let (row, col) = (cell.point.line.0 + offset, cell.point.column.0);
            if row < 0 || row as usize >= size.rows || col >= size.cols || cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let Some(out) = buf.cell_mut((area.x + 1 + col as u16, area.y + row as u16)) else { continue };
            let bold = cell.flags.contains(Flags::BOLD);
            let mut fg = resolve(cell.fg, bold, t);
            let mut bg = resolve(cell.bg, false, t);
            if cell.flags.contains(Flags::DIM) {
                fg = fg.mix(bg, 0.45);
            }
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if cell.flags.contains(Flags::HIDDEN) {
                fg = bg;
            }
            if selection.is_some_and(|s| s.contains(cell.point)) {
                (fg, bg) = (t.select_text, t.select);
            }
            let mut style = Style::new().fg(fg.into()).bg(bg.into());
            if bold {
                style = style.add_modifier(Modifier::BOLD);
            }
            if cell.flags.intersects(Flags::ALL_UNDERLINES) {
                style = style.add_modifier(Modifier::UNDERLINED);
            }
            if cell.flags.contains(Flags::STRIKEOUT) {
                style = style.add_modifier(Modifier::CROSSED_OUT);
            }
            let mut symbol = String::from(if cell.c == '\t' || cell.c.is_control() { ' ' } else { cell.c });
            symbol.extend(cell.zerowidth().into_iter().flatten());
            out.set_symbol(&symbol).set_style(style);
        }
        let cur = content.cursor;
        let row = cur.point.line.0 + offset;
        if cur.shape != CursorShape::Hidden
            && row >= 0
            && (row as usize) < size.rows
            && let Some(c) = buf.cell_mut((area.x + 1 + cur.point.column.0 as u16, area.y + row as u16))
        {
            if cx.focused {
                c.set_fg(t.surface.into()).set_bg(t.text.into());
            } else {
                c.set_bg(t.surface.mix(t.accent, 0.35).into());
            }
        }
    }

    fn key(&mut self, k: &KeyEv, cx: &mut Cx) {
        let (shift, ctrl) = (k.mods.shift, k.mods.ctrl);
        match k.key {
            Key::Char('c' | 'C') if ctrl && shift => return self.copy(cx),
            Key::Char('v' | 'V') if ctrl && shift => {
                let s = cx.clipboard.clone();
                return self.paste(&s, cx);
            }
            Key::Insert if shift => {
                let s = cx.clipboard.clone();
                return self.paste(&s, cx);
            }
            Key::PageUp if shift => return self.term.lock().scroll_display(Scroll::PageUp),
            Key::PageDown if shift => return self.term.lock().scroll_display(Scroll::PageDown),
            _ => {}
        }
        let app_cursor = self.mouse_mode().contains(TermMode::APP_CURSOR);
        if let Some(bytes) = encode(k, app_cursor) {
            self.type_bytes(bytes);
        }
    }

    fn paste(&mut self, s: &str, _cx: &mut Cx) {
        let clean = s.replace('\x1b', "");
        let bytes = if self.mouse_mode().contains(TermMode::BRACKETED_PASTE) {
            format!("\x1b[200~{clean}\x1b[201~")
        } else {
            clean.replace("\r\n", "\r").replace('\n', "\r")
        };
        self.type_bytes(bytes.into_bytes());
    }

    fn context_menu(&mut self, area: Rect, cx: &mut Cx) {
        self.menu_at(area.x + 2, area.y + 1, cx);
    }

    fn keeps_shift_f10(&self) -> bool {
        true
    }

    fn mouse(&mut self, m: &MouseEv, area: Rect, cx: &mut Cx) {
        let x = m.x.saturating_sub(area.x + 1).min(self.size.cols as u16 - 1);
        let y = m.y.saturating_sub(area.y).min(self.size.rows as u16 - 1);
        let mode = self.mouse_mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !m.mods.shift {
            match m.kind {
                MouseKind::Down(b) => self.report(mode, button_code(b), x, y, true, m.mods),
                MouseKind::Up(b) => self.report(mode, button_code(b), x, y, false, m.mods),
                MouseKind::Drag(b)
                    if mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) && self.reported != Some((x, y)) =>
                {
                    self.report(mode, button_code(b) + 32, x, y, true, m.mods);
                }
                MouseKind::Move if mode.contains(TermMode::MOUSE_MOTION) && self.reported != Some((x, y)) => {
                    self.report(mode, 35, x, y, true, m.mods);
                }
                MouseKind::Wheel(n) => {
                    (0..n.unsigned_abs()).for_each(|_| self.report(mode, if n < 0 { 64 } else { 65 }, x, y, true, m.mods));
                }
                _ => {}
            }
            self.reported = Some((x, y));
            return;
        }
        let mut term = self.term.lock();
        let offset = term.grid().display_offset() as i32;
        let point = Point::new(Line(y as i32 - offset), Column(x as usize));
        match m.kind {
            MouseKind::Down(Button::Left) => {
                let kind = if m.double { SelectionType::Semantic } else { SelectionType::Simple };
                term.selection = Some(Selection::new(kind, point, Side::Left));
                if let Some(s) = term.selection.as_mut().filter(|_| m.double) {
                    s.update(point, Side::Right);
                }
            }
            MouseKind::Drag(Button::Left) => {
                if m.y < area.y {
                    term.scroll_display(Scroll::Delta(1));
                } else if m.y >= area.bottom() {
                    term.scroll_display(Scroll::Delta(-1));
                }
                if let Some(s) = &mut term.selection {
                    s.update(point, Side::Right);
                }
            }
            MouseKind::Up(Button::Left) => {
                if let Some(s) = term.selection_to_string().filter(|s| !s.trim().is_empty()) {
                    cx.set_clipboard(s);
                }
            }
            MouseKind::Down(Button::Middle) => {
                drop(term);
                let s = cx.clipboard.clone();
                self.paste(&s, cx);
            }
            MouseKind::Down(Button::Right) => {
                drop(term);
                self.menu_at(m.x, m.y, cx);
            }
            MouseKind::Wheel(n) if term.mode().contains(TermMode::ALT_SCREEN) => {
                // Full-screen programs without mouse support scroll with the arrow keys.
                drop(term);
                let key = KeyEv::plain(if n < 0 { Key::Up } else { Key::Down });
                let one = encode(&key, mode.contains(TermMode::APP_CURSOR)).unwrap_or_default();
                self.write(one.repeat(n.unsigned_abs() as usize * 3));
            }
            MouseKind::Wheel(n) => term.scroll_display(Scroll::Delta(-3 * n)),
            _ => {}
        }
    }

    fn command(&mut self, cmd: &str, _value: &str, cx: &mut Cx) {
        match cmd {
            "copy" => self.copy(cx),
            "paste" => {
                let s = cx.clipboard.clone();
                self.paste(&s, cx);
            }
            "clear" => self.term.lock().grid_mut().clear_history(),
            _ => {}
        }
    }

    fn tick(&mut self, cx: &mut Cx) {
        while let Ok(ev) = self.events.try_recv() {
            match ev {
                TermEvent::Title(s) => self.title = Some(s).filter(|s| !s.trim().is_empty()),
                TermEvent::ResetTitle => self.title = None,
                TermEvent::ClipboardStore(_, s) => cx.set_clipboard(s),
                TermEvent::PtyWrite(s) => self.write(s.into_bytes()),
                TermEvent::ColorRequest(i, format) => {
                    let c = match i {
                        0..=255 => indexed(i as u8, cx.theme),
                        i if i == NamedColor::Background as usize => cx.theme.surface,
                        _ => cx.theme.text,
                    };
                    let [r, g, b] = c.parts().map(|v| v as u8);
                    self.write(format(alacritty_terminal::vte::ansi::Rgb { r, g, b }).into_bytes());
                }
                TermEvent::TextAreaSizeRequest(format) => self.write(format(self.size.window()).into_bytes()),
                TermEvent::ChildExit(_) | TermEvent::Exit => cx.send(Action::CloseWindow),
                _ => {}
            }
        }
    }
}

impl Drop for TerminalApp {
    fn drop(&mut self) {
        let _ = self.pty.send(Msg::Shutdown);
    }
}

/// Terminal in a directory.
pub fn shell_in(dir: PathBuf) -> Action {
    Action::Launch(Launch::Terminal(TermSpec { cwd: Some(dir), ..TermSpec::default() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_keys_like_xterm() {
        let enc = |s: &str, app| {
            let k = crate::backend::headless::parse_key(s).unwrap();
            String::from_utf8(encode(&k, app).unwrap()).unwrap()
        };
        assert_eq!(enc("up", false), "\x1b[A");
        assert_eq!(enc("up", true), "\x1bOA");
        assert_eq!(enc("ctrl+left", true), "\x1b[1;5D");
        assert_eq!(enc("ctrl+c", false), "\x03");
        assert_eq!(enc("alt+x", false), "\x1bx");
        assert_eq!(enc("f5", false), "\x1b[15~");
        assert_eq!(enc("shift+f1", false), "\x1b[1;2P");
        assert_eq!(enc("delete", false), "\x1b[3~");
    }

    #[test]
    fn runs_a_program_and_reports_its_end() {
        let waker: Waker = Arc::new(|| {});
        let spec = TermSpec { argv: vec!["printf".into(), "hello".into()], ..TermSpec::default() };
        let app = TerminalApp::new(spec, &Config::default(), &waker).unwrap();
        let ended = std::iter::from_fn(|| app.events.recv_timeout(std::time::Duration::from_secs(5)).ok())
            .any(|e| matches!(e, TermEvent::ChildExit(_)));
        assert!(ended);
        let term = app.term.lock();
        assert_eq!(term.bounds_to_string(Point::new(Line(0), Column(0)), Point::new(Line(0), Column(9))).trim(), "hello");
    }
}
