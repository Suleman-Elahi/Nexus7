//! The desktop: windows, workspaces, panels, icons, dialogs and shortcuts.
use crate::{
    apps::{self, Action, App, Cx, Dialog, Launch, MenuItem, TermSpec, WinOp},
    backend::Waker,
    config::{self, Config},
    history,
    icons::Icon,
    input::{Button, Event, Key, KeyEv, MouseEv, MouseKind},
    ipc::{Call, Reply},
    menu::{self, Menu, MenuEvent},
    notices,
    platform::{Network, Platform, PowerOp, Sampler, Stats, VolumeChange},
    theme::{Layout, Theme},
    ui::{self, Field, Hits},
    util,
};
use ratatui::{buffer::Buffer, layout::Rect, style::Modifier};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

mod guard;

const WORKSPACES: usize = 4;
const BAR: u16 = 3;

struct Win {
    id: u64,
    app: Box<dyn App>,
    rect: Rect,
    /// Geometry to return to from a maximized or snapped state.
    restore: Option<Rect>,
    /// Height to return to while only the title bar is shown.
    shaded: Option<u16>,
    minimized: bool,
    workspace: usize,
}

impl Win {
    fn toggle_shade(&mut self) {
        match self.shaded.take() {
            Some(h) => self.rect.height = h,
            None => {
                self.shaded = Some(self.rect.height);
                self.rect.height = 3;
            }
        }
    }

    fn unshade(&mut self) {
        if self.shaded.is_some() {
            self.toggle_shade();
        }
    }

    fn content(&self) -> Rect {
        let r = self.rect;
        Rect::new(r.x + 1, r.y + 3, r.width.saturating_sub(2), r.height.saturating_sub(4))
    }
}

#[derive(Clone, Copy)]
enum Grab {
    Move { id: u64, dx: u16, dy: u16 },
    Resize { id: u64, left: bool },
    Content { id: u64 },
}

#[derive(Clone)]
enum Zone {
    Start,
    Workspace(usize),
    Task(u64),
    GuiTask(u64),
    Volume,
    Network,
    Clock,
    Memory,
    Clipboard,
    Notices,
    Layout,
}

struct Shortcut {
    name: String,
    icon: Icon,
    action: Action,
}

struct OpenDialog {
    spec: Dialog,
    field: Option<Field>,
    focus: usize,
    origin: Option<u64>,
    buttons: Hits<usize>,
}

/// A GUI program running in Cage while the desktop is back on the screen.
pub struct GuiTask {
    pub id: u64,
    pub name: String,
}

/// Work for the main loop, which owns the display.
pub enum Request {
    Gui(Vec<String>),
    /// Bring a running GUI program back to the screen.
    GuiRestore(u64),
    /// End a GUI program that was switched away from.
    GuiKill(u64),
    Reconfigure,
    Screenshot,
    Suspend,
}

pub struct Desktop {
    pub cfg: Config,
    pub theme: Theme,
    pub requests: Vec<Request>,
    pub quit: bool,
    platform: Box<dyn Platform>,
    sampler: Sampler,
    waker: Waker,
    stats: Stats,
    screen: Rect,
    /// Bottom to top.
    windows: Vec<Win>,
    next_id: u64,
    workspace: usize,
    grab: Option<Grab>,
    /// Window whose content the pointer is over.
    hover: Option<u64>,
    menu: Option<Menu>,
    dialog: Option<OpenDialog>,
    zones: Hits<Zone>,
    icons: Vec<Shortcut>,
    icon_hits: Hits<usize>,
    icon_sel: Option<usize>,
    icons_read: Instant,
    toast: Option<(String, Instant)>,
    /// A warning that stays until it is dismissed.
    alert: Option<String>,
    toast_area: Rect,
    alert_area: Rect,
    /// The panel item the keyboard is on, while Super+P is in use.
    panel: Option<usize>,
    /// Which keyboard layout is in use.
    layout_index: usize,
    clipboard: String,
    clipboard_dirty: bool,
    /// Running GUI programs switched away from.
    gui_tasks: Vec<GuiTask>,
    guard: guard::Guard,
}

impl Desktop {
    pub fn new(cfg: Config, theme: Theme, platform: Box<dyn Platform>, waker: Waker) -> Desktop {
        let mut d = Desktop {
            cfg,
            theme,
            requests: vec![],
            quit: false,
            platform,
            sampler: Sampler::start(waker.clone()),
            waker,
            stats: Stats::default(),
            screen: Rect::new(0, 0, 80, 25),
            windows: vec![],
            next_id: 1,
            workspace: 0,
            grab: None,
            hover: None,
            menu: None,
            dialog: None,
            zones: Hits::default(),
            icons: vec![],
            icon_hits: Hits::default(),
            icon_sel: None,
            icons_read: Instant::now(),
            toast: None,
            alert: None,
            toast_area: Rect::default(),
            alert_area: Rect::default(),
            panel: None,
            layout_index: 0,
            clipboard: String::new(),
            clipboard_dirty: false,
            gui_tasks: vec![],
            guard: guard::Guard::new(),
        };
        d.read_icons();
        d
    }

    pub fn layout(&self) -> Layout {
        match self.cfg.panel.as_str() {
            "classic" => Layout::Classic,
            "workspace" => Layout::Workspace,
            _ => self.theme.layout,
        }
    }

    fn read_icons(&mut self) {
        self.icons_read = Instant::now();
        let home = config::home();
        let open = |name: &str, icon, action| Shortcut { name: name.into(), icon, action };
        let trash = apps::files::trash_dir().join("files");
        let full = std::fs::read_dir(&trash).is_ok_and(|mut d| d.next().is_some());
        self.icons = vec![
            open("Home", Icon::Home, Action::Launch(Launch::Files(home.clone()))),
            open("Terminal", Icon::Terminal, Action::Launch(Launch::Terminal(TermSpec::default()))),
            open("Browser", Icon::Globe, Action::Browse(None)),
            open("Files", Icon::Folder, Action::Launch(Launch::Files(home.join("Documents")))),
            open("Settings", Icon::Gear, Action::Launch(Launch::Settings("Appearance"))),
            open("Trash", if full { Icon::TrashFull } else { Icon::Trash }, Action::Launch(Launch::Files(trash))),
        ];
        let mut extra: Vec<PathBuf> = std::fs::read_dir(home.join("Desktop"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
            .collect();
        extra.sort();
        for p in extra {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            self.icons.push(Shortcut { name, icon: apps::files::icon_for(&p), action: Action::OpenPath(p) });
        }
    }

    /// Area available to windows.
    fn work_area(&self) -> Rect {
        let s = self.screen;
        let top = if self.layout() == Layout::Workspace { BAR } else { 0 };
        Rect::new(s.x, s.y + top, s.width, s.height.saturating_sub(top + BAR))
    }

    fn focused(&self) -> Option<usize> {
        self.windows.iter().rposition(|w| !w.minimized && w.workspace == self.workspace)
    }

    fn index(&self, id: u64) -> Option<usize> {
        self.windows.iter().position(|w| w.id == id)
    }

    fn raise(&mut self, id: u64) {
        if let Some(i) = self.index(id) {
            let mut w = self.windows.remove(i);
            w.minimized = false;
            self.workspace = w.workspace;
            self.windows.push(w);
        }
    }

    pub fn notify(&mut self, s: impl Into<String>) {
        let s = s.into();
        notices::record(&s);
        self.toast = Some((s, Instant::now()));
    }

    /// A notification that must not be missed.
    pub fn alert(&mut self, s: impl Into<String>) {
        let s = s.into();
        notices::record(&s);
        self.alert = Some(s);
    }

    /// Points a first-time user to the list of shortcuts.
    pub fn welcome(&mut self) {
        let dir = config::state_dir();
        let marker = dir.join("welcomed");
        if !marker.exists() {
            let _ = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(marker, ""));
            self.alert("Welcome. Press Super+H to see the keyboard shortcuts, Esc to close this.");
        }
    }

    /// Name of the layout in use, when there is more than one.
    fn layout_name(&self) -> Option<String> {
        let all = self.cfg.layouts();
        (all.len() > 1).then(|| all[self.layout_index.min(all.len() - 1)].0.to_uppercase())
    }

    pub fn clipboard(&self) -> &str {
        &self.clipboard
    }

    /// Clipboard text set by a GUI program; does not trigger sending it back.
    pub fn set_clipboard(&mut self, text: String) {
        history::record(&text);
        self.clipboard = text;
    }

    /// Clipboard text set from the command line; shared with GUI programs.
    pub fn set_clipboard_shared(&mut self, text: String) {
        history::record(&text);
        self.clipboard = text;
        self.clipboard_dirty = true;
    }

    /// Reports once when a desktop program replaced the clipboard text.
    pub fn take_clipboard_dirty(&mut self) -> bool {
        let dirty = std::mem::take(&mut self.clipboard_dirty);
        if dirty {
            history::record(&self.clipboard);
        }
        dirty
    }

    pub fn add_gui_task(&mut self, id: u64, name: String) {
        self.gui_tasks.push(GuiTask { id, name });
    }

    pub fn remove_gui_task(&mut self, id: u64) {
        self.gui_tasks.retain(|t| t.id != id);
    }

    // ---- programs -------------------------------------------------------

    fn launch(&mut self, what: Launch) {
        // One window is enough for these.
        let single = match &what {
            Launch::Settings(_) => Some("Settings"),
            Launch::Monitor => Some("Monitor"),
            Launch::Packages => Some("Packages"),
            Launch::Clipboard => Some("Clipboard"),
            Launch::Shortcuts => Some("Shortcuts"),
            Launch::Notices => Some("Notifications"),
            _ => None,
        };
        if let Some(name) = single
            && let Some(id) = self.windows.iter().find(|w| w.app.name() == name).map(|w| w.id)
        {
            self.raise(id);
            if let Launch::Settings(page) = what {
                self.with_app(id, |app, _, cx| app.command("page", page, cx));
            }
            return;
        }
        let app = match apps::open(what, &self.cfg, &self.waker) {
            Ok(a) => a,
            Err(e) => return self.notify(format!("{e:#}")),
        };
        let area = self.work_area();
        let (w, h) = app.size();
        let (w, h) = (w.min(area.width), h.min(area.height));
        let id = self.next_id;
        self.next_id += 1;
        let icons = if self.cfg.desktop_icons && area.width > w + 14 { 12 } else { 0 };
        let room = Rect { x: area.x + icons, width: area.width - icons, ..area };
        let rect = self.free_spot(room, w, h);
        let workspace = self.workspace;
        self.windows.push(Win { id, app, rect, restore: None, shaded: None, minimized: false, workspace });
    }

    /// Place for a new window that hides as little of the others as possible.
    fn free_spot(&self, room: Rect, w: u16, h: u16) -> Rect {
        let others: Vec<Rect> = self
            .windows
            .iter()
            .filter(|o| o.workspace == self.workspace && !o.minimized)
            .map(|o| o.rect)
            .collect();
        let (dx, dy) = (room.width - w, room.height - h);
        // Without a free place successive windows step down and right.
        let n = others.len() as u16 % 6;
        let home = (dx / 3 + n * 4, dy / 4 + n * 2);
        let cost = |x: u16, y: u16| {
            let r = Rect::new(room.x + x, room.y + y, w, h);
            let hidden: u32 = others.iter().map(|o| o.intersection(r).area()).sum();
            // Titles that stay visible matter more than a little overlap.
            let titles = others.iter().filter(|o| ui::hit(r, o.x + 2, o.y + 1)).count() as u32;
            (hidden + titles * 400, x.abs_diff(home.0) as u32 + 2 * y.abs_diff(home.1) as u32)
        };
        let xs = (0..=dx).step_by(2).chain([dx, home.0.min(dx)]);
        let best = xs
            .flat_map(|x| (0..=dy).chain([home.1.min(dy)]).map(move |y| (x, y)))
            .min_by_key(|&(x, y)| cost(x, y))
            .unwrap_or((0, 0));
        Rect::new(room.x + best.0, room.y + best.1, w, h)
    }

    fn with_app(&mut self, id: u64, f: impl FnOnce(&mut Box<dyn App>, Rect, &mut Cx)) {
        let focused = self.focused().is_some_and(|i| self.windows[i].id == id);
        let Some(i) = self.index(id) else { return };
        let mut actions = vec![];
        let w = &mut self.windows[i];
        let area = w.content();
        let mut cx = Cx {
            theme: &self.theme,
            cfg: &self.cfg,
            stats: &self.stats,
            focused,
            clipboard: &mut self.clipboard,
            clipboard_dirty: &mut self.clipboard_dirty,
            actions: &mut actions,
            waker: &self.waker,
        };
        f(&mut w.app, area, &mut cx);
        for a in actions {
            self.act(a, Some(id));
        }
    }

    fn close(&mut self, id: u64) {
        let mut ok = true;
        self.with_app(id, |app, _, cx| ok = app.close(cx));
        if ok {
            self.windows.retain(|w| w.id != id);
        }
    }

    pub fn act(&mut self, action: Action, origin: Option<u64>) {
        match action {
            Action::None => {}
            Action::Launch(l) => self.launch(l),
            Action::OpenPath(p) => match apps::files::opener(&p, &self.cfg) {
                Ok(a) => self.act(a, origin),
                Err(e) => self.notify(format!("{e:#}")),
            },
            Action::Browse(url) => match crate::gui::browser_argv(&self.cfg.browser, url.as_deref()) {
                Ok(argv) => self.requests.push(Request::Gui(argv)),
                Err(e) => self.notify(format!("{e:#}")),
            },
            Action::Gui(argv) => self.requests.push(Request::Gui(argv)),
            Action::RunDialog => self.open_dialog(
                Dialog {
                    title: "Run".into(),
                    text: "Program, file, folder or web address:".into(),
                    input: Some(String::new()),
                    buttons: vec![
                        ("Run".into(), Action::App("run".into(), String::new())),
                        ("Cancel".into(), Action::None),
                    ],
                },
                None,
            ),
            Action::Notify(s) => self.notify(s),
            Action::SetConfig(c) => {
                self.theme = Theme::load(&c.theme, c.accent());
                if self.cfg.layouts() != c.layouts() {
                    self.layout_index = 0;
                }
                self.cfg = *c;
                if let Err(e) = self.cfg.save() {
                    self.notify(format!("Settings not saved: {e:#}"));
                }
                self.requests.push(Request::Reconfigure);
            }
            Action::Dialog(d) => self.open_dialog(d, origin),
            Action::Popup { x, y, items } => self.menu = Some(Menu::popup(x, y, items, origin)),
            Action::App(cmd, value) => match origin {
                Some(id) => self.with_app(id, |app, _, cx| app.command(&cmd, &value, cx)),
                None if cmd == "run" => self.run_line(&value),
                None => {}
            },
            Action::Volume(v) => self.sampler.volume(v, &self.waker),
            Action::Lock => self.lock(),
            Action::Window(op) => {
                if let Some(id) = origin {
                    self.window_op(id, op);
                }
            }
            Action::Power(PowerOp::Suspend) => self.suspend(),
            Action::Power(op) => {
                if let Err(e) = self.platform.power(op) {
                    self.notify(format!("{e:#}"));
                }
            }
            Action::CloseWindow => {
                self.windows.retain(|w| Some(w.id) != origin);
            }
            Action::Logout => self.quit = true,
        }
    }

    /// Runs a line typed by the user: address, path, desktop program or shell command.
    fn run_line(&mut self, line: &str) {
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        if is_url(line) {
            return self.act(Action::Browse(Some(line.into())), None);
        }
        let path = util::expand(line);
        if path.is_absolute() && path.exists() && !(path.is_file() && util::is_executable(&path)) {
            return self.act(Action::OpenPath(path), None);
        }
        let argv = util::split_command(line);
        let entry = crate::gui::entries().into_iter().find(|e| {
            !e.terminal
                && (e.name.eq_ignore_ascii_case(line)
                    || e.exec.first().is_some_and(|x| Path::new(x).file_name() == Path::new(&argv[0]).file_name()))
        });
        if let Some(e) = entry {
            let argv = if e.name.eq_ignore_ascii_case(line) { e.argv(None) } else { argv };
            return self.act(Action::Gui(argv), None);
        }
        if util::which(&argv[0]).is_none() {
            return self.notify(format!("{}: command not found", argv[0]));
        }
        let title = argv[0].clone();
        self.launch(Launch::Terminal(TermSpec { argv, title, hold: true, ..TermSpec::default() }));
    }

    fn open_dialog(&mut self, spec: Dialog, origin: Option<u64>) {
        let field = spec.input.as_ref().map(|s| {
            let mut f = Field::new(s);
            f.all_selected = !s.is_empty();
            f
        });
        self.menu = None;
        self.dialog = Some(OpenDialog { spec, field, focus: 0, origin, buttons: Hits::default() });
    }

    fn finish_dialog(&mut self, button: usize) {
        let Some(d) = self.dialog.take() else { return };
        let Some((_, action)) = d.spec.buttons.get(button) else { return };
        let action = match (action.clone(), d.field) {
            (Action::App(cmd, _), Some(f)) => Action::App(cmd, f.value()),
            (a, _) => a,
        };
        self.act(action, d.origin);
    }

    pub fn answer(&mut self, call: Call) {
        let a = call.request.args;
        let first = a.first().cloned().unwrap_or_default();
        let mut text = String::new();
        let mut error = None;
        match call.request.cmd.as_str() {
            _ if self.locked() => error = Some("the screen is locked".into()),
            "open" if is_url(&first) => self.act(Action::Browse(Some(first)), None),
            "open" if Path::new(&first).exists() => self.act(Action::OpenPath(first.into()), None),
            "open" => error = Some(format!("{first}: no such file")),
            "browse" => self.act(Action::Browse((!first.is_empty()).then_some(first)), None),
            "gui" if a.is_empty() => error = Some("gui needs a program".into()),
            "gui" => self.act(Action::Gui(a), None),
            "run" => self.run_line(&a.join(" ")),
            "term" => {
                let title = first.clone();
                self.launch(Launch::Terminal(TermSpec { argv: a, title, ..TermSpec::default() }));
            }
            "notify" => self.notify(a.join(" ")),
            "screenshot" => self.requests.push(Request::Screenshot),
            "windows" => {
                text = self
                    .windows
                    .iter()
                    .map(|w| format!("{}\t{}\t{}", w.id, w.workspace + 1, w.app.title()))
                    .chain(self.gui_tasks.iter().map(|t| format!("{}\tgui\t{}", t.id, t.name)))
                    .collect::<Vec<_>>()
                    .join("\n");
            }
            "clipboard" if a.is_empty() => text = self.clipboard.clone(),
            "clipboard" => self.set_clipboard_shared(a.join(" ")),
            "theme" => match crate::theme::all().into_iter().find(|t| t.name.eq_ignore_ascii_case(&first)) {
                Some(t) => {
                    let cfg = Config { theme: t.name, accent: String::new(), ..self.cfg.clone() };
                    self.act(Action::SetConfig(Box::new(cfg)), None);
                }
                None => error = Some(format!("no theme named {first:?}")),
            },
            other => error = Some(format!("unknown command {other:?}")),
        }
        let reply = match error {
            Some(e) => Reply { ok: false, text: e },
            None => Reply { ok: true, text },
        };
        let _ = call.reply.send(reply);
    }

    // ---- time -----------------------------------------------------------

    /// Runs periodic work and returns how long the main loop may sleep.
    pub fn tick(&mut self) -> Duration {
        self.stats = self.sampler.get();
        self.sampler.want_processes(self.windows.iter().any(|w| w.app.wants_processes() && !w.minimized));
        let ids: Vec<u64> = self.windows.iter().map(|w| w.id).collect();
        for id in ids {
            self.with_app(id, |app, _, cx| app.tick(cx));
        }
        self.guard_tick();
        if self.icons_read.elapsed() > Duration::from_secs(4) {
            self.read_icons();
        }
        // Longer texts take longer to read.
        let reading = |s: &str| Duration::from_millis(6000 + 60 * s.len().min(250) as u64);
        if self.toast.as_ref().is_some_and(|t| t.1.elapsed() > reading(&t.0)) {
            self.toast = None;
        }
        let base = Duration::from_millis(if self.cfg.clock_seconds { 500 } else { 2000 });
        // The lock screen is animated.
        let base = if self.locked() && !self.blanked() { Duration::from_millis(150) } else { base };
        self.windows.iter().filter(|w| !w.minimized).filter_map(|w| w.app.wants_tick()).fold(base, Duration::min)
    }

    // ---- input ----------------------------------------------------------

    pub fn event(&mut self, ev: Event) {
        if let Event::Key(KeyEv { key: Key::Layout(n), .. }) = ev {
            self.layout_index = n as usize;
            return;
        }
        if self.guard_event(&ev) {
            return;
        }
        match ev {
            Event::Key(k) => self.key(k),
            Event::Mouse(m) => self.mouse(m),
            Event::Paste(s) => {
                if let Some(d) = &mut self.dialog {
                    if let Some(f) = &mut d.field {
                        f.insert(&s);
                    }
                } else if let Some(i) = self.focused().filter(|i| self.windows[*i].shaded.is_none()) {
                    let id = self.windows[i].id;
                    self.with_app(id, |app, _, cx| app.paste(&s, cx));
                }
            }
            Event::Redraw => {}
            Event::Quit => self.quit = true,
        }
    }

    fn toggle_menu(&mut self) {
        if self.menu.take().is_some() {
            return;
        }
        let s = self.screen;
        self.menu = Some(match self.layout() {
            Layout::Classic => Menu::start(s.x, s.bottom() - BAR, true, "NEXUS-7 MENU ►", Layout::Classic),
            Layout::Workspace => Menu::start(s.x, s.y + BAR, false, "Start Menu ►", Layout::Workspace),
        });
    }

    fn cycle(&mut self, back: bool) {
        let here: Vec<u64> = self.windows.iter().filter(|w| w.workspace == self.workspace).map(|w| w.id).collect();
        if here.len() < 2 {
            here.first().copied().into_iter().for_each(|id| self.raise(id));
            return;
        }
        if back {
            self.raise(here[0]);
        } else {
            // Send the current window to the bottom so repeated presses visit each one.
            if let Some(i) = self.focused() {
                let w = self.windows.remove(i);
                self.windows.insert(0, w);
            }
            if let Some(id) = self.windows.iter().rfind(|w| w.workspace == self.workspace).map(|w| w.id) {
                self.raise(id);
            }
        }
    }

    fn switch_workspace(&mut self, n: usize) {
        if n < WORKSPACES {
            self.workspace = n;
            self.menu = None;
        }
    }

    fn place(&mut self, i: usize, to: Rect) {
        let w = &mut self.windows[i];
        w.unshade();
        if w.rect != to {
            w.restore.get_or_insert(w.rect);
            w.rect = to;
        }
    }

    fn toggle_maximize(&mut self, i: usize) {
        let area = self.work_area();
        self.windows[i].unshade();
        match self.windows[i].restore.take() {
            Some(r) => self.windows[i].rect = r,
            None => self.place(i, area),
        }
    }

    fn snap(&mut self, i: usize, right: bool) {
        let a = self.work_area();
        let half = a.width / 2;
        let x = if right { a.x + half } else { a.x };
        self.place(i, Rect::new(x, a.y, if right { a.width - half } else { half }, a.height));
    }

    fn window_op(&mut self, id: u64, op: WinOp) {
        let Some(i) = self.index(id) else { return };
        let area = self.work_area();
        match op {
            WinOp::Maximize => self.toggle_maximize(i),
            WinOp::Left => self.snap(i, false),
            WinOp::Right => self.snap(i, true),
            WinOp::Minimize => self.windows[i].minimized = true,
            WinOp::Shade => {
                let w = &mut self.windows[i];
                w.toggle_shade();
                // A title bar parked near the bottom would otherwise unroll off the screen.
                w.rect.y = w.rect.y.min(area.bottom().saturating_sub(w.rect.height)).max(area.y);
            }
            WinOp::Back => {
                let w = self.windows.remove(i);
                self.windows.insert(0, w);
            }
            WinOp::Workspace(n) => self.windows[i].workspace = n,
            WinOp::Close => self.close(id),
        }
    }

    /// Everything the title bar does, reachable with the keyboard.
    fn window_menu(&mut self, id: u64, x: u16, y: u16) {
        let Some(i) = self.index(id) else { return };
        let w = &self.windows[i];
        let op = |label: &str, icon, op| MenuItem::act(label, icon, Action::Window(op));
        let workspaces = (0..WORKSPACES)
            .map(|n| op(&format!("Workspace {}", n + 1), Icon::Desktop, WinOp::Workspace(n)))
            .collect();
        let items = vec![
            op(if w.restore.is_some() { "Restore Size" } else { "Maximize" }, Icon::WinMax, WinOp::Maximize),
            op("Left Half", Icon::ArrowLeft, WinOp::Left),
            op("Right Half", Icon::ArrowRight, WinOp::Right),
            op(if w.shaded.is_some() { "Unroll" } else { "Roll Up" }, Icon::Desktop, WinOp::Shade),
            op("Send to Back", Icon::WinBack, WinOp::Back),
            op("Minimize", Icon::WinMin, WinOp::Minimize),
            MenuItem::sub("Move to Workspace", Icon::Desktop, workspaces),
            MenuItem::separator(),
            op("Close", Icon::WinClose, WinOp::Close),
        ];
        self.open_with_keys(Menu::popup(x, y, items, Some(id)));
    }

    /// Shows a menu with its first entry already chosen.
    fn open_with_keys(&mut self, mut menu: Menu) {
        menu.key(&KeyEv::plain(Key::Down));
        self.menu = Some(menu);
    }

    fn desk_menu(x: u16, y: u16) -> Menu {
        let items = vec![
            MenuItem::act("Open Terminal", Icon::Terminal, Action::Launch(Launch::Terminal(TermSpec::default()))),
            MenuItem::act("Open Files", Icon::Folder, Action::Launch(Launch::Files(config::home()))),
            MenuItem::act("Run…", Icon::Run, Action::RunDialog),
            MenuItem::separator(),
            MenuItem::act("Wallpaper", Icon::Picture, Action::Launch(Launch::Settings("Desktop"))),
            MenuItem::act("Appearance", Icon::Palette, Action::Launch(Launch::Settings("Appearance"))),
            MenuItem::separator(),
            MenuItem::sub("Power", Icon::Power, menu::power_items()),
        ];
        Menu::popup(x, y, items, None)
    }

    /// The keyboard's right click.
    fn context_menu(&mut self) {
        let Some(i) = self.focused() else {
            let at = self.icon_sel.and_then(|n| self.icon_hits.find(|i| *i == n));
            let (x, y) = at.map_or((self.screen.width / 3, self.screen.height / 3), |r| (r.right(), r.y));
            return self.open_with_keys(Self::desk_menu(x, y));
        };
        let (id, r) = (self.windows[i].id, self.windows[i].rect);
        if self.windows[i].shaded.is_some() {
            return self.window_menu(id, r.x + 1, r.y + 2);
        }
        self.with_app(id, |app, area, cx| app.context_menu(area, cx));
        if let Some(menu) = &mut self.menu {
            menu.key(&KeyEv::plain(Key::Down));
        }
    }

    /// Panel items from the top left, so that the arrows move the way they point.
    fn panel_items(&self) -> Vec<(Rect, Zone)> {
        let mut items = self.zones.items().to_vec();
        items.sort_by_key(|(r, _)| (r.y, r.x));
        items
    }

    fn panel_key(&mut self, at: usize, k: &KeyEv) {
        let items = self.panel_items();
        let n = items.len();
        if n == 0 {
            self.panel = None;
            return;
        }
        let at = at.min(n - 1);
        let (r, zone) = items[at].clone();
        let click = |b| MouseEv { kind: MouseKind::Down(b), x: r.x, y: r.y + 1, double: false, mods: Default::default() };
        let options = k.key == Key::Menu || (k.key == Key::F(10) && k.mods.shift);
        match k.key {
            Key::Left | Key::BackTab => self.panel = Some((at + n - 1) % n),
            Key::Right | Key::Tab => self.panel = Some((at + 1) % n),
            Key::Enter | Key::Char(' ') => {
                if !matches!(zone, Zone::Workspace(_)) {
                    self.panel = None;
                }
                self.bar_mouse(zone, &click(Button::Left));
            }
            Key::Delete if matches!(zone, Zone::Task(_) | Zone::GuiTask(_)) => {
                self.bar_mouse(zone, &click(Button::Middle));
            }
            Key::Up | Key::Down if matches!(zone, Zone::Volume) => {
                let step = if k.key == Key::Up { 5 } else { -5 };
                self.act(Action::Volume(VolumeChange::Step(step)), None);
            }
            _ if options => match zone {
                Zone::Volume => self.act(Action::Volume(VolumeChange::Mute), None),
                Zone::Task(id) => {
                    self.panel = None;
                    self.raise(id);
                    let y = if r.y == self.screen.y { r.bottom() } else { r.y.saturating_sub(11) };
                    self.window_menu(id, r.x, y);
                }
                _ => {}
            },
            _ => self.panel = None,
        }
    }

    /// Marks the chosen panel item and says what it is, as most are only an icon.
    fn draw_panel_cursor(&mut self, buf: &mut Buffer) {
        let Some(at) = self.panel else { return };
        let items = self.panel_items();
        let Some((r, zone)) = items.get(at.min(items.len().saturating_sub(1))) else { return };
        let chosen = self.theme.selected();
        for x in r.x..r.right() {
            if let Some(cell) = buf.cell_mut((x, r.y + 1)) {
                cell.set_style(chosen);
            }
        }
        let window = |id: u64| self.index(id).map(|i| self.windows[i].app.title());
        let name = match zone {
            Zone::Start => "Start menu".into(),
            Zone::Workspace(n) => format!("Workspace {}", n + 1),
            Zone::Task(id) => window(*id).unwrap_or_default(),
            Zone::GuiTask(id) => self.gui_tasks.iter().find(|t| t.id == *id).map(|t| t.name.clone()).unwrap_or_default(),
            Zone::Volume => "Volume (↑↓ change, Menu mutes)".into(),
            Zone::Network => "Network".into(),
            Zone::Clock => "Calendar".into(),
            Zone::Memory => "System monitor".into(),
            Zone::Clipboard => "Clipboard history".into(),
            Zone::Notices => "Notifications".into(),
            Zone::Layout => "Keyboard layout".into(),
        };
        let a = self.work_area();
        let text = format!(" {}   ←→ move · Enter open · Esc leave ", ui::clip(&name, 30));
        let w = (text.chars().count() as u16).min(a.width);
        let y = if r.y == self.screen.y { a.y } else { a.bottom() - 1 };
        ui::text(buf, a.x + (a.width - w) / 2, y, &text, w, chosen);
    }

    /// Desktop-wide shortcuts. Returns `false` when the key belongs to the program.
    fn shortcut(&mut self, k: &KeyEv) -> bool {
        let m = k.mods;
        let focused = self.focused();
        match k.key {
            Key::Super => self.toggle_menu(),
            Key::Esc if m.ctrl => self.toggle_menu(),
            Key::F(1) if m.alt => self.toggle_menu(),
            Key::F(2) if m.alt => self.act(Action::RunDialog, None),
            Key::PrintScreen => self.requests.push(Request::Screenshot),
            Key::VolumeUp => self.act(Action::Volume(VolumeChange::Step(5)), None),
            Key::VolumeDown => self.act(Action::Volume(VolumeChange::Step(-5)), None),
            Key::Mute => self.act(Action::Volume(VolumeChange::Mute), None),
            Key::BrightnessUp => util::run_quiet("brightnessctl", &["set", "+5%"]),
            Key::BrightnessDown => util::run_quiet("brightnessctl", &["set", "5%-"]),
            Key::Tab if m.alt || m.logo => self.cycle(false),
            Key::BackTab if m.alt || m.logo => self.cycle(true),
            Key::Left | Key::Right if m.ctrl && m.alt => {
                let d = if k.key == Key::Left { WORKSPACES - 1 } else { 1 };
                self.switch_workspace((self.workspace + d) % WORKSPACES);
            }
            Key::F(4) if m.alt => {
                if let Some(i) = focused {
                    self.close(self.windows[i].id);
                }
            }
            Key::F(10) if m.alt => {
                if let Some(i) = focused {
                    self.toggle_maximize(i);
                }
            }
            Key::Menu => self.context_menu(),
            Key::F(10) if m.shift => {
                if focused.is_some_and(|i| self.windows[i].app.keeps_shift_f10()) {
                    return false;
                }
                self.context_menu();
            }
            Key::Char(' ') if m.alt && !m.ctrl && !m.logo => {
                if let Some(i) = focused {
                    let (id, r) = (self.windows[i].id, self.windows[i].rect);
                    self.window_menu(id, r.x + 1, r.y + 2);
                }
            }
            Key::Char(c @ '1'..='4') if m.logo => {
                let n = c as usize - '1' as usize;
                if m.ctrl {
                    if let Some(i) = focused {
                        self.windows[i].workspace = n;
                    }
                }
                self.switch_workspace(n);
            }
            Key::Char(c) if m.logo => match c.to_ascii_lowercase() {
                't' => self.launch(Launch::Terminal(TermSpec::default())),
                'e' => self.launch(Launch::Files(config::home())),
                'b' => self.act(Action::Browse(None), None),
                'r' => self.act(Action::RunDialog, None),
                'm' => self.launch(Launch::Monitor),
                'i' => self.launch(Launch::Settings("Appearance")),
                'v' => self.launch(Launch::Clipboard),
                'h' => self.launch(Launch::Shortcuts),
                'n' => self.launch(Launch::Notices),
                'p' => self.panel = Some(0),
                'd' => {
                    let ws = self.workspace;
                    let any = focused.is_some();
                    self.windows.iter_mut().filter(|w| w.workspace == ws).for_each(|w| w.minimized = any);
                }
                _ => return false,
            },
            Key::Up | Key::Down | Key::Left | Key::Right if m.logo => {
                let Some(i) = focused else { return true };
                match k.key {
                    Key::Up => {
                        let area = self.work_area();
                        self.place(i, area);
                    }
                    Key::Down if self.windows[i].restore.is_some() => self.toggle_maximize(i),
                    Key::Down => self.windows[i].minimized = true,
                    k => self.snap(i, k == Key::Right),
                }
            }
            _ => return false,
        }
        true
    }

    fn key(&mut self, k: KeyEv) {
        // Locking works whatever is open.
        if k.mods.logo && matches!(k.key, Key::Char('l' | 'L')) {
            return self.lock();
        }
        if let Some(d) = &mut self.dialog {
            let n = d.spec.buttons.len();
            match k.key {
                Key::Esc => return self.finish_dialog(n - 1),
                Key::Enter => {
                    let b = d.focus;
                    return self.finish_dialog(b);
                }
                Key::Tab | Key::BackTab => d.focus = (d.focus + 1) % n,
                Key::Left | Key::Right if d.field.is_none() => d.focus = (d.focus + 1) % n,
                _ => {
                    if let Some(f) = &mut d.field {
                        f.key(&k);
                    }
                }
            }
            return;
        }
        if let Some(m) = &mut self.menu
            && !(k.key == Key::Esc && k.mods.ctrl)
        {
            let origin = m.origin;
            match m.key(&k) {
                MenuEvent::None => {}
                MenuEvent::Close => self.menu = None,
                MenuEvent::Pick(a) => {
                    self.menu = None;
                    self.act(a, origin);
                }
            }
            return;
        }
        if let Some(at) = self.panel {
            return self.panel_key(at, &k);
        }
        if k.key == Key::Esc && k.mods == Default::default() && self.alert.take().is_some() {
            return;
        }
        if self.shortcut(&k) {
            return;
        }
        if let Some(i) = self.focused() {
            if self.windows[i].shaded.is_none() {
                let id = self.windows[i].id;
                self.with_app(id, |app, _, cx| app.key(&k, cx));
            }
            return;
        }
        // Without a window the arrow keys walk the desktop icons.
        let n = self.icons.len();
        match k.key {
            Key::Up => self.icon_sel = Some(self.icon_sel.map_or(0, |i| i.saturating_sub(1))),
            Key::Down | Key::Tab => self.icon_sel = Some(self.icon_sel.map_or(0, |i| (i + 1).min(n - 1))),
            Key::Enter => {
                if let Some(a) = self.icon_sel.and_then(|i| self.icons.get(i)).map(|i| i.action.clone()) {
                    self.act(a, None);
                }
            }
            _ => {}
        }
    }

    fn mouse(&mut self, m: MouseEv) {
        if let Some(d) = &mut self.dialog {
            if let MouseKind::Up(Button::Left) = m.kind
                && let Some(b) = d.buttons.at(m.x, m.y)
            {
                self.finish_dialog(b);
            }
            return;
        }
        if let Some(menu) = &mut self.menu {
            let origin = menu.origin;
            let on_bar = matches!(self.zones.at(m.x, m.y), Some(Zone::Start));
            match menu.mouse(&m, self.screen) {
                // The start button toggles; let its own handler see the click.
                MenuEvent::Close if on_bar => {
                    self.menu = None;
                    return;
                }
                MenuEvent::Close => self.menu = None,
                MenuEvent::Pick(a) => {
                    self.menu = None;
                    self.act(a, origin);
                    return;
                }
                MenuEvent::None => return,
            }
        }
        if let MouseKind::Down(_) = m.kind {
            self.panel = None;
            if self.alert.is_some() && ui::hit(self.alert_area, m.x, m.y) {
                self.alert = None;
                return;
            }
            if self.toast.is_some() && ui::hit(self.toast_area, m.x, m.y) {
                self.toast = None;
                return self.launch(Launch::Notices);
            }
        }
        if self.drag(&m) {
            return;
        }
        if m.kind == MouseKind::Move {
            self.track_pointer(&m);
        }
        if let Some(zone) = self.zones.at(m.x, m.y) {
            return self.bar_mouse(zone, &m);
        }
        let ws = self.workspace;
        let hit = self.windows.iter().rposition(|w| !w.minimized && w.workspace == ws && ui::hit(w.rect, m.x, m.y));
        match hit {
            Some(i) => self.window_mouse(i, &m),
            None => self.desk_mouse(&m),
        }
    }

    /// Tells a program when the pointer moves off its content.
    fn track_pointer(&mut self, m: &MouseEv) {
        let ws = self.workspace;
        let over = self
            .windows
            .iter()
            .rfind(|w| !w.minimized && w.workspace == ws && ui::hit(w.rect, m.x, m.y))
            .filter(|w| ui::hit(w.content(), m.x, m.y) && self.zones.at(m.x, m.y).is_none())
            .map(|w| w.id);
        if let Some(left) = self.hover.filter(|id| Some(*id) != over)
            && let Some(i) = self.index(left)
        {
            self.windows[i].app.pointer_left();
        }
        self.hover = over;
    }

    /// Continues a window move, resize or program drag.
    fn drag(&mut self, m: &MouseEv) -> bool {
        let Some(grab) = self.grab else { return false };
        let area = self.work_area();
        match (grab, m.kind) {
            (Grab::Content { id }, MouseKind::Drag(_) | MouseKind::Up(_)) => {
                self.with_app(id, |app, r, cx| app.mouse(m, r, cx));
            }
            (Grab::Move { id, dx, dy }, MouseKind::Drag(_)) => {
                if let Some(w) = self.windows.iter_mut().find(|w| w.id == id) {
                    let mut dx = dx;
                    if let Some(r) = w.restore.take() {
                        // Pulling a maximized window restores it under the pointer.
                        dx = (dx as u32 * r.width as u32 / w.rect.width.max(1) as u32) as u16;
                        w.rect.width = r.width;
                        match &mut w.shaded {
                            Some(h) => *h = r.height,
                            None => w.rect.height = r.height,
                        }
                        self.grab = Some(Grab::Move { id, dx, dy });
                    }
                    w.rect.x = m.x.saturating_sub(dx).clamp(area.x, (area.right() - w.rect.width).max(area.x));
                    w.rect.y = m.y.saturating_sub(dy).clamp(area.y, (area.bottom() - w.rect.height).max(area.y));
                }
            }
            (Grab::Move { id, .. }, MouseKind::Up(_)) => {
                if let Some(i) = self.index(id) {
                    if m.x == self.screen.x {
                        self.snap(i, false);
                    } else if m.x + 1 >= self.screen.right() {
                        self.snap(i, true);
                    } else if m.y == self.screen.y {
                        self.place(i, area);
                    }
                }
            }
            (Grab::Resize { id, left }, MouseKind::Drag(_)) => {
                if let Some(w) = self.windows.iter_mut().find(|w| w.id == id) {
                    let (mw, mh) = w.app.min_size();
                    w.restore = None;
                    let r = w.rect;
                    if left {
                        let x = m.x.clamp(area.x, r.right().saturating_sub(mw).max(area.x));
                        w.rect.width = r.right() - x;
                        w.rect.x = x;
                    } else {
                        w.rect.width = (m.x + 1).saturating_sub(r.x).max(mw).min(area.right() - r.x);
                    }
                    w.rect.height = (m.y + 1).saturating_sub(r.y).max(mh).min(area.bottom() - r.y);
                }
            }
            (_, MouseKind::Wheel(_)) => return false,
            _ => {}
        }
        if matches!(m.kind, MouseKind::Up(_)) {
            self.grab = None;
        }
        true
    }

    fn window_mouse(&mut self, i: usize, m: &MouseEv) {
        let id = self.windows[i].id;
        if let MouseKind::Down(_) = m.kind {
            self.raise(id);
        }
        let Some(i) = self.index(id) else { return };
        let r = self.windows[i].rect;
        let content = self.windows[i].content();
        if let MouseKind::Down(b) = m.kind {
            let bottom = r.bottom() - 1;
            if b == Button::Right && m.y <= r.y + 1 {
                let area = self.work_area();
                let w = &mut self.windows[i];
                w.toggle_shade();
                // A title bar parked near the bottom would otherwise unroll off the screen.
                w.rect.y = w.rect.y.min(area.bottom().saturating_sub(w.rect.height)).max(area.y);
                return;
            }
            if b == Button::Left && m.y <= r.y + 1 {
                match r.right().saturating_sub(m.x) {
                    2..=4 => return self.close(id),
                    5..=7 => return self.toggle_maximize(i),
                    8..=10 => {
                        self.windows[i].minimized = true;
                        return;
                    }
                    11..=13 => {
                        let w = self.windows.remove(i);
                        self.windows.insert(0, w);
                        return;
                    }
                    _ if m.double => return self.toggle_maximize(i),
                    _ => self.grab = Some(Grab::Move { id, dx: m.x - r.x, dy: m.y - r.y }),
                }
                return;
            }
            // Holding Alt moves a window from anywhere inside it.
            if b == Button::Left && m.mods.alt {
                self.grab = Some(Grab::Move { id, dx: m.x - r.x, dy: m.y - r.y });
                return;
            }
            let edge = m.y == bottom || m.x == r.x || m.x == r.right() - 1;
            if b == Button::Left && edge && self.windows[i].shaded.is_none() {
                self.grab = Some(Grab::Resize { id, left: m.x == r.x });
                return;
            }
        }
        if ui::hit(content, m.x, m.y) {
            if let MouseKind::Down(_) = m.kind {
                self.grab = Some(Grab::Content { id });
            }
            self.with_app(id, |app, r, cx| app.mouse(m, r, cx));
        }
    }

    fn desk_mouse(&mut self, m: &MouseEv) {
        match m.kind {
            MouseKind::Down(Button::Left) => {
                self.icon_sel = self.icon_hits.at(m.x, m.y);
                if m.double
                    && let Some(a) = self.icon_sel.and_then(|i| self.icons.get(i)).map(|i| i.action.clone())
                {
                    self.act(a, None);
                }
            }
            MouseKind::Down(Button::Right) => self.menu = Some(Self::desk_menu(m.x, m.y)),
            _ => {}
        }
    }

    fn bar_mouse(&mut self, zone: Zone, m: &MouseEv) {
        if let (Zone::Volume, MouseKind::Wheel(n)) = (&zone, m.kind) {
            return self.act(Action::Volume(VolumeChange::Step(-5 * n)), None);
        }
        let MouseKind::Down(b) = m.kind else { return };
        match zone {
            Zone::Start => self.toggle_menu(),
            Zone::Workspace(n) => self.switch_workspace(n),
            Zone::Task(id) if b == Button::Middle => self.close(id),
            Zone::GuiTask(id) if b == Button::Middle => self.requests.push(Request::GuiKill(id)),
            Zone::GuiTask(id) => self.requests.push(Request::GuiRestore(id)),
            Zone::Task(id) => {
                let top = self.focused().map(|i| self.windows[i].id);
                match self.index(id) {
                    Some(i) if top == Some(id) => self.windows[i].minimized = true,
                    _ => self.raise(id),
                }
            }
            Zone::Volume if b == Button::Right => self.act(Action::Volume(VolumeChange::Mute), None),
            Zone::Volume => self.launch(Launch::Settings("Sound")),
            Zone::Network if util::which("nmtui").is_some() => self.launch(Launch::Terminal(TermSpec {
                argv: vec!["nmtui".into()],
                title: "Network".into(),
                icon: Some(Icon::Wifi),
                ..TermSpec::default()
            })),
            Zone::Network => self.notify("Install NetworkManager to manage connections here"),
            Zone::Clock => self.launch(Launch::Terminal(TermSpec {
                argv: vec!["sh".into(), "-c".into(), "cal -3; read _".into()],
                title: "Calendar".into(),
                icon: Some(Icon::Desktop),
                ..TermSpec::default()
            })),
            Zone::Memory => self.launch(Launch::Monitor),
            Zone::Clipboard => self.launch(Launch::Clipboard),
            Zone::Notices => self.launch(Launch::Notices),
            Zone::Layout => self.launch(Launch::Settings("Keyboard")),
        }
    }

    // ---- drawing --------------------------------------------------------

    pub fn render(&mut self, area: Rect, buf: &mut Buffer) {
        if self.screen != area {
            self.screen = area;
            self.menu = None;
            let work = self.work_area();
            for w in &mut self.windows {
                // Sized unshaded, then shaded again.
                let shaded = w.shaded.is_some();
                w.unshade();
                w.rect.width = w.rect.width.min(work.width);
                w.rect.height = w.rect.height.min(work.height);
                w.rect.x = w.rect.x.clamp(work.x, work.right() - w.rect.width);
                w.rect.y = w.rect.y.clamp(work.y, work.bottom() - w.rect.height);
                if w.restore.is_some() && w.rect.width >= work.width / 2 {
                    // Maximized windows follow the screen.
                    w.rect = work;
                }
                if shaded {
                    w.toggle_shade();
                }
            }
        }
        if area.width < 40 || area.height < 14 {
            ui::centered(buf, area, area.height / 2, "Screen too small", self.theme.base());
            return;
        }
        self.zones.clear();
        if let Some(lock) = &self.guard.lock {
            let layout = self.layout_name();
            return lock.render(area, buf, &self.theme, self.cfg.clock_24h, layout.as_deref());
        }
        self.draw_icons(buf);
        let top = self.focused().map(|i| self.windows[i].id);
        for i in 0..self.windows.len() {
            if !self.windows[i].minimized && self.windows[i].workspace == self.workspace {
                self.draw_window(i, Some(self.windows[i].id) == top, buf);
            }
        }
        match self.layout() {
            Layout::Classic => self.draw_classic(buf),
            Layout::Workspace => self.draw_workspace(buf),
        }
        if let Some(m) = &mut self.menu {
            m.render(area, buf, &self.theme);
        }
        self.draw_panel_cursor(buf);
        self.draw_dialog(buf);
        self.draw_messages(buf);
    }

    fn draw_icons(&mut self, buf: &mut Buffer) {
        self.icon_hits.clear();
        if !self.cfg.desktop_icons {
            return;
        }
        let t = &self.theme;
        let a = self.work_area();
        let (cw, ch) = (12, 5);
        let per = (a.height.saturating_sub(1) / ch).max(1) as usize;
        for (i, ic) in self.icons.iter().enumerate() {
            let (col, row) = ((i / per) as u16, (i % per) as u16);
            let r = Rect::new(a.x + 1 + col * cw, a.y + 1 + row * ch, cw - 1, 4);
            if r.right() > a.right() {
                break;
            }
            self.icon_hits.add(r, i);
            let on = self.icon_sel == Some(i);
            let style = if on { t.soft_selected() } else { t.on_desktop() };
            if on {
                ui::fill(buf, r, style);
            }
            crate::tiles::draw_icon(buf, Rect::new(r.x + (r.width - 6) / 2, r.y, 6, 3), ic.icon, style.fg(t.accent.mix(t.text, 0.35).into()));
            ui::centered(buf, r, r.y + 3, &ic.name, style);
        }
    }

    fn draw_window(&mut self, i: usize, focused: bool, buf: &mut Buffer) {
        let mut actions = vec![];
        let w = &mut self.windows[i];
        let (t, r) = (&self.theme, w.rect);
        let border = if focused { t.border() } else { t.border().fg(t.surface.mix(t.accent, 0.55).into()) };
        ui::panel(buf, r, border, t.base());
        if w.shaded.is_none() {
            ui::divider(buf, r, r.y + 2, border);
        }
        let title = if focused { t.title() } else { t.dimmed() };
        let name = ui::clip(&w.app.title(), r.width.saturating_sub(17) as usize);
        ui::text(buf, r.x + 2, r.y + 1, &name, r.width.saturating_sub(16), title);
        for (off, icon) in [(13, Icon::WinBack), (10, Icon::WinMin), (7, Icon::WinMax), (4, Icon::WinClose)] {
            ui::icon(buf, r.right() - off, r.y + 1, icon, border);
        }
        let content = w.content();
        if content.is_empty() {
            return;
        }
        let mut cx = Cx {
            theme: t,
            cfg: &self.cfg,
            stats: &self.stats,
            focused,
            clipboard: &mut self.clipboard,
            clipboard_dirty: &mut self.clipboard_dirty,
            actions: &mut actions,
            waker: &self.waker,
        };
        w.app.render(content, buf, &mut cx);
        if w.app.joins_frame() {
            ui::join_frame(buf, r, r.y + 2);
        }
    }

    /// Status icons right-aligned before `right`; returns the left edge.
    fn draw_tray(&mut self, buf: &mut Buffer, right: u16, y: u16, clock: bool) -> u16 {
        let layout = self.layout_name();
        let t = &self.theme;
        let mut x = right;
        if clock {
            let s = util::clock(self.cfg.clock_24h, self.cfg.clock_seconds);
            x -= s.chars().count() as u16 + 1;
            ui::text(buf, x, y, &s, 12, t.base());
            self.zones.add(Rect::new(x, y - 1, right - x, 3), Zone::Clock);
            x -= 2;
            ui::vline(buf, x, y, 1, t.border());
        }
        x -= 3;
        let net = match self.stats.network {
            Network::Wifi => Icon::Wifi,
            Network::Wired => Icon::Wired,
            Network::Offline => Icon::Offline,
        };
        ui::icon(buf, x, y, net, t.border());
        self.zones.add(Rect::new(x, y - 1, 2, 3), Zone::Network);
        x -= 4;
        ui::icon(buf, x, y, Icon::Clipboard, t.border());
        self.zones.add(Rect::new(x, y - 1, 2, 3), Zone::Clipboard);
        let unread = notices::unread();
        let count = if unread > 0 { unread.to_string() } else { String::new() };
        x -= 4 + count.len() as u16;
        ui::icon(buf, x, y, Icon::Bell, t.border());
        ui::text(buf, x + 2, y, &count, 2, t.title());
        self.zones.add(Rect::new(x, y - 1, 2 + count.len() as u16, 3), Zone::Notices);
        if let Some(name) = layout {
            x -= name.len() as u16 + 2;
            ui::text(buf, x, y, &name, 6, t.base());
            self.zones.add(Rect::new(x, y - 1, name.len() as u16, 3), Zone::Layout);
        }
        if let Some((pct, charging)) = self.stats.battery {
            let s = format!("{pct}%{}", if charging { "+" } else { "" });
            x -= s.len() as u16 + 1;
            ui::text(buf, x, y, &s, 5, t.base());
            x -= 3;
            ui::icon(buf, x, y, Icon::Battery, t.border());
        }
        x
    }

    fn draw_volume(&mut self, buf: &mut Buffer, right: u16, y: u16) -> u16 {
        let t = &self.theme;
        let (s, icon) = match self.stats.volume {
            Some((v, false)) => (format!("{v}%"), Icon::Speaker),
            Some((_, true)) => ("mute".into(), Icon::SpeakerMute),
            None => (String::new(), Icon::SpeakerMute),
        };
        let x = right - s.len() as u16 - 4;
        ui::icon(buf, x, y, icon, t.border());
        ui::text(buf, x + 3, y, &s, 4, t.base());
        self.zones.add(Rect::new(x, y - 1, right - x, 3), Zone::Volume);
        x
    }

    fn draw_tasks(&mut self, buf: &mut Buffer, mut x: u16, y: u16, end: u16) {
        let t = &self.theme;
        let top = self.focused().map(|i| self.windows[i].id);
        let mut tasks: Vec<&Win> = self.windows.iter().filter(|w| w.workspace == self.workspace).collect();
        tasks.sort_by_key(|w| w.id);
        let room = end.saturating_sub(x);
        let each = (room / (tasks.len() + self.gui_tasks.len()).max(1) as u16).min(22);
        if each < 6 {
            return;
        }
        for w in tasks {
            let style = if Some(w.id) == top {
                t.soft_selected()
            } else if w.minimized {
                t.dimmed()
            } else {
                t.base()
            };
            let r = Rect::new(x, y, each - 1, 1);
            ui::fill(buf, r, style);
            ui::icon(buf, x + 1, y, w.app.icon(), style);
            ui::text(buf, x + 4, y, &ui::clip(&w.app.name(), each as usize - 6), each - 5, style);
            self.zones.add(Rect::new(x, y - 1, each - 1, 3), Zone::Task(w.id));
            x += each;
        }
        for task in &self.gui_tasks {
            let style = t.soft_selected().fg(t.accent.into());
            ui::icon(buf, x + 1, y, Icon::Program, style);
            ui::text(buf, x + 4, y, &ui::clip(&task.name, each as usize - 6), each - 5, style);
            self.zones.add(Rect::new(x, y - 1, each - 1, 3), Zone::GuiTask(task.id));
            x += each;
        }
    }

    fn draw_classic(&mut self, buf: &mut Buffer) {
        let s = self.screen;
        let r = Rect::new(s.x, s.bottom() - BAR, s.width, BAR);
        let y = r.y + 1;
        ui::panel(buf, r, self.theme.border(), self.theme.base());
        let on = if self.menu.as_ref().is_some_and(|m| m.origin.is_none()) { self.theme.selected() } else { self.theme.soft_selected() };
        ui::fill(buf, Rect::new(r.x + 1, y, 11, 1), on);
        ui::icon(buf, r.x + 2, y, Icon::Prompt, on);
        ui::text(buf, r.x + 5, y, "Start", 6, on.add_modifier(Modifier::BOLD));
        self.zones.add(Rect::new(r.x, r.y, 12, 3), Zone::Start);
        ui::text(buf, r.x + 12, r.y, "┬", 1, self.theme.border());
        ui::text(buf, r.x + 12, r.bottom() - 1, "┴", 1, self.theme.border());
        ui::vline(buf, r.x + 12, y, 1, self.theme.border());
        let mut x = r.x + 14;
        for n in 0..WORKSPACES {
            let here = n == self.workspace;
            if !here && !self.windows.iter().any(|w| w.workspace == n) {
                continue;
            }
            let style = if here { self.theme.selected() } else { self.theme.dimmed() };
            ui::text(buf, x, y, &format!(" {} ", n + 1), 3, style);
            self.zones.add(Rect::new(x, r.y, 3, 3), Zone::Workspace(n));
            x += 4;
        }
        let left = self.draw_tray(buf, r.right() - 1, y, true);
        let left = self.draw_volume(buf, left, y);
        if self.windows.iter().any(|w| w.workspace == self.workspace) {
            self.draw_tasks(buf, x, y, left - 1);
        } else {
            ui::text(buf, x, y, "Desktop", 8, self.theme.base());
        }
    }

    fn draw_workspace(&mut self, buf: &mut Buffer) {
        let s = self.screen;
        let top = Rect::new(s.x, s.y, s.width, BAR);
        let y = top.y + 1;
        ui::panel(buf, top, self.theme.border(), self.theme.base());
        ui::text(buf, top.x + 2, y, "NEXUS-7", 8, self.theme.title());
        ui::text(buf, top.x + 12, y, concat!("v", env!("CARGO_PKG_VERSION")), 10, self.theme.base());
        self.zones.add(Rect::new(top.x, top.y, 20, 3), Zone::Start);
        let when = format!("{}  {}", util::date(), util::clock(self.cfg.clock_24h, self.cfg.clock_seconds));
        ui::centered(buf, top, y, &when, self.theme.base());
        let w = when.chars().count() as u16;
        self.zones.add(Rect::new(top.x + (top.width - w) / 2, top.y, w, 3), Zone::Clock);
        let left = self.draw_tray(buf, top.right() - 1, y, false);
        let gb = |v: u64| format!("{:.1}G", v as f64 / (1u64 << 30) as f64);
        let mem = format!("{}/{}", gb(self.stats.mem_used), gb(self.stats.mem_total));
        let x = left - mem.len() as u16 - 2;
        ui::text(buf, x, y, &mem, 14, self.theme.base());
        self.zones.add(Rect::new(x, top.y, mem.len() as u16, 3), Zone::Memory);
        ui::vline(buf, x - 2, y, 1, self.theme.border());
        self.draw_volume(buf, x - 2, y);

        let r = Rect::new(s.x, s.bottom() - BAR, s.width, BAR);
        let y = r.y + 1;
        ui::panel(buf, r, self.theme.border(), self.theme.base());
        let mut x = r.x + 2;
        let used = (0..WORKSPACES).rev().find(|n| self.windows.iter().any(|w| w.workspace == *n)).unwrap_or(0);
        for n in 0..WORKSPACES.min(used.max(self.workspace).max(1) + 1) {
            let here = n == self.workspace;
            let style = if here { self.theme.selected() } else { self.theme.soft_selected() };
            ui::text(buf, x, y, &format!(" {} ", n + 1), 3, style);
            let busiest = self.windows.iter().rfind(|w| w.workspace == n).map(|w| w.app.name());
            let name = ui::clip(&busiest.unwrap_or_else(|| "Desktop".into()), 12);
            let end = ui::text(buf, x + 4, y, &name, 12, if here { self.theme.base() } else { self.theme.dimmed() });
            self.zones.add(Rect::new(x, r.y, end - x, 3), Zone::Workspace(n));
            x = end + 2;
            ui::vline(buf, x, y, 1, self.theme.border());
            x += 2;
        }
        self.draw_tasks(buf, x, y, r.right() - 2);
    }

    fn draw_dialog(&mut self, buf: &mut Buffer) {
        let Some(d) = &mut self.dialog else { return };
        let (t, s) = (&self.theme, self.screen);
        let wrap = 56.min(s.width as usize - 8);
        let lines = wrap_text(&d.spec.text, wrap);
        let extra = if d.field.is_some() { 4 } else { 1 };
        let w = (wrap as u16 + 6).min(s.width);
        let h = lines.len() as u16 + extra + 8;
        let r = Rect::new(s.x + (s.width - w) / 2, s.y + s.height.saturating_sub(h) / 3, w, h.min(s.height));
        ui::panel(buf, r, t.border(), t.base());
        ui::divider(buf, r, r.y + 2, t.border());
        ui::text(buf, r.x + 2, r.y + 1, &d.spec.title, w - 4, t.title());
        let mut y = r.y + 4;
        for l in &lines {
            ui::text(buf, r.x + 3, y, l, w - 6, t.base());
            y += 1;
        }
        if let Some(f) = &d.field {
            y += 1;
            ui::frame(buf, Rect::new(r.x + 2, y - 1, w - 4, 3), t.border());
            f.draw(buf, r.x + 4, y, w - 8, true, t);
        }
        d.buttons.clear();
        let mut x = r.right() - 2;
        for (i, (label, _)) in d.spec.buttons.iter().enumerate().rev() {
            x -= label.chars().count() as u16 + 6;
            let area = ui::button(buf, x, r.bottom() - 4, label, i == d.focus, t);
            d.buttons.add(area, i);
            x = x.saturating_sub(1);
        }
    }

    /// The standing warning and the latest notification, one below the other.
    fn draw_messages(&mut self, buf: &mut Buffer) {
        let (t, a) = (&self.theme, self.work_area());
        let mut y = a.y + 1;
        let mut draw = |msg: &str, icon, footer: &str| {
            let mut lines = wrap_text(msg, 50.min(a.width as usize - 8));
            lines.extend((!footer.is_empty()).then(|| footer.to_string()));
            let w = lines.iter().map(|l| l.chars().count()).max().unwrap_or(1) as u16 + 8;
            let h = lines.len() as u16 + 2;
            let r = Rect::new(a.right() - w - 1, y, w, h).intersection(a);
            ui::panel(buf, r, t.border(), t.base());
            ui::icon(buf, r.x + 2, r.y + 1, icon, t.border());
            for (i, l) in lines.iter().enumerate() {
                ui::text(buf, r.x + 5, r.y + 1 + i as u16, l, w - 6, t.base());
            }
            y += h;
            r
        };
        self.alert_area = self.alert.as_deref().map_or_else(Rect::default, |m| draw(m, Icon::Info, "Esc or click to dismiss"));
        self.toast_area = self.toast.as_ref().map_or_else(Rect::default, |m| draw(&m.0, Icon::Bell, ""));
    }
}

pub fn is_url(s: &str) -> bool {
    ["http://", "https://", "file://", "about:", "chrome://"].iter().any(|p| s.starts_with(p))
        || (s.starts_with("www.") && !s.contains(' '))
}

pub fn wrap_text(s: &str, w: usize) -> Vec<String> {
    let w = w.max(1);
    let mut out = vec![];
    for para in s.lines() {
        let mut line = String::new();
        for word in para.split(' ') {
            let mut word: Vec<char> = word.chars().collect();
            if !line.is_empty() && line.chars().count() + 1 + word.len() > w {
                out.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            while word.len() > w {
                out.push(word.drain(..w).collect());
            }
            line.extend(word);
        }
        out.push(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_words_and_long_tokens() {
        assert_eq!(wrap_text("aa bb cc", 5), ["aa bb", "cc"]);
        assert_eq!(wrap_text("abcdefg", 3), ["abc", "def", "g"]);
    }

    #[test]
    fn recognises_addresses() {
        assert!(is_url("https://example.org") && is_url("www.example.org"));
        assert!(!is_url("htop") && !is_url("/etc"));
    }
}
