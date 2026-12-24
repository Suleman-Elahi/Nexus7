//! Start menu contents, extensions and the cascading menu widget.
use crate::{
    apps::{Action, Dialog, Launch, MenuItem, MenuKind, TermSpec},
    config,
    gui::{self, DesktopEntry},
    icons::Icon,
    input::{Key, KeyEv, MouseEv, MouseKind},
    platform::PowerOp,
    theme::{Layout, Theme},
    ui::{self, Field},
    util,
};
use ratatui::{buffer::Buffer, layout::Rect, style::Modifier};
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Debug, Deserialize)]
struct Manifest {
    name: String,
    #[serde(default)]
    icon: String,
    /// Menu section: Applications, Games, Utilities, Development, ...
    #[serde(default)]
    section: String,
    /// Program and arguments. A relative program path is looked up beside the manifest.
    command: Vec<String>,
    /// `terminal` (default) or `gui`.
    #[serde(default)]
    kind: String,
    #[serde(default)]
    hold: bool,
}

/// Extensions are directories with an `extension.toml`, run as separate processes.
fn extensions() -> Vec<(String, MenuItem)> {
    let dirs = [config::system_data_dir(), config::user_data_home().join("nexus7")];
    let mut out: Vec<(String, MenuItem)> = vec![];
    for dir in dirs.iter().filter_map(|d| std::fs::read_dir(d.join("extensions")).ok()).flatten().flatten() {
        let path = dir.path();
        let Ok(text) = std::fs::read_to_string(path.join("extension.toml")) else { continue };
        let mut m: Manifest = match toml::from_str(&text) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("nexus7: extension {}: {e}", path.display());
                continue;
            }
        };
        for arg in &mut m.command {
            let local = path.join(&*arg);
            if !arg.is_empty() && !arg.starts_with('-') && local.is_file() {
                *arg = local.to_string_lossy().into_owned();
            }
        }
        let icon = Icon::by_name(&m.icon).unwrap_or(Icon::Program);
        let action = if m.kind == "gui" {
            Action::Gui(m.command)
        } else {
            Action::Launch(Launch::Terminal(TermSpec {
                argv: m.command,
                title: m.name.clone(),
                icon: Some(icon),
                cwd: None,
                hold: m.hold,
            }))
        };
        out.retain(|(_, i)| i.label != m.name);
        out.push((m.section, MenuItem::act(&m.name, icon, action)));
    }
    out.sort_by(|a, b| a.1.label.cmp(&b.1.label));
    out
}

fn term(label: &str, icon: Icon, argv: &[&str], hold: bool) -> MenuItem {
    MenuItem::act(
        label,
        icon,
        Action::Launch(Launch::Terminal(TermSpec {
            argv: argv.iter().map(|s| s.to_string()).collect(),
            title: label.into(),
            icon: Some(icon),
            cwd: None,
            hold,
        })),
    )
}

/// `item` when its program is installed.
fn if_found(program: &str, item: MenuItem) -> Option<MenuItem> {
    util::which(program).map(|_| item)
}

pub fn music_player(target: Option<PathBuf>) -> Action {
    let dir = target.unwrap_or_else(|| config::home().join("Music"));
    if util::which("mpv").is_none() {
        return Action::Notify("mpv is not installed; add it with the Package Manager".into());
    }
    Action::Launch(Launch::Terminal(TermSpec {
        argv: vec![
            "mpv".into(),
            "--no-video".into(),
            "--loop-playlist=no".into(),
            "--display-tags-clr".into(),
            dir.to_string_lossy().into_owned(),
        ],
        title: "Music Player".into(),
        icon: Some(Icon::Music),
        cwd: None,
        hold: true,
    }))
}

pub fn power_items() -> Vec<MenuItem> {
    let ask = |title: &str, text: &str, op| Dialog::confirm(title, text, title, Action::Power(op));
    vec![
        MenuItem::act("Lock", Icon::Lock, Action::Lock),
        MenuItem::act("Suspend", Icon::Moon, Action::Power(PowerOp::Suspend)),
        MenuItem::act("Restart", Icon::Restart, ask("Restart", "Restart the computer now?", PowerOp::Reboot)),
        MenuItem::act("Shut Down", Icon::Power, ask("Shut Down", "Turn the computer off now?", PowerOp::Shutdown)),
        MenuItem::act(
            "Exit to Console",
            Icon::Exit,
            Dialog::confirm("Exit", "Close all windows and return to the console?", "Exit", Action::Logout),
        ),
    ]
}

pub fn build(layout: Layout) -> Vec<MenuItem> {
    let run = |l| Action::Launch(l);
    let home = config::home();
    let entries = gui::entries();
    let exts = extensions();
    let of = |section: &str| -> Vec<MenuItem> {
        let gui = entries.iter().filter(|e| e.section() == section).map(entry_item);
        exts.iter().filter(|(s, _)| s == section).map(|(_, i)| i.clone()).chain(gui).collect()
    };

    let mut programs = vec![
        MenuItem::act("Terminal", Icon::Terminal, run(Launch::Terminal(TermSpec::default()))),
        MenuItem::act("Web Browser", Icon::Globe, Action::Browse(None)),
        MenuItem::act("File Manager", Icon::Folder, run(Launch::Files(home.clone()))),
        MenuItem::act("Text Editor", Icon::Edit, run(Launch::Editor(None))),
        MenuItem::act("Music Player", Icon::Music, music_player(None)),
        MenuItem::act("Image Viewer", Icon::Picture, run(Launch::Files(home.join("Pictures")))),
        MenuItem::act("Package Manager", Icon::Package, run(Launch::Packages)),
    ];
    programs.extend(of("Applications"));

    let mut games = vec![MenuItem::act("Snake", Icon::Game, run(Launch::Snake))];
    games.extend(of("Games"));
    let mut accessories = of("Accessories");
    accessories.push(MenuItem::act("Clipboard History", Icon::Clipboard, run(Launch::Clipboard)));
    accessories.push(MenuItem::act("Notifications", Icon::Bell, run(Launch::Notices)));
    accessories.push(MenuItem::act("Keyboard Shortcuts", Icon::Keyboard, run(Launch::Shortcuts)));
    accessories.extend(of("Utilities"));
    let mut internet = vec![MenuItem::act("Web Browser", Icon::Globe, Action::Browse(None))];
    internet.extend(of("Internet"));
    let development: Vec<MenuItem> = [
        if_found("python3", term("Python", Icon::CodeFile, &["python3"], false)),
        if_found("vim", term("Vim", Icon::Edit, &["vim"], false)),
        if_found("nano", term("Nano", Icon::Edit, &["nano"], false)),
    ]
    .into_iter()
    .flatten()
    .chain(of("Development"))
    .collect();
    let mut multimedia = vec![MenuItem::act("Music Player", Icon::Music, music_player(None))];
    multimedia.extend(of("Multimedia"));
    let mut system: Vec<MenuItem> = vec![MenuItem::act("System Monitor", Icon::Monitor, run(Launch::Monitor))];
    system.extend(
        [
            if_found("nmtui", term("Network", Icon::Wifi, &["nmtui"], false)),
            if_found("bluetoothctl", term("Bluetooth", Icon::Bluetooth, &["bluetoothctl"], false)),
            if_found("htop", term("Processes (htop)", Icon::Cpu, &["htop"], false)),
        ]
        .into_iter()
        .flatten(),
    );
    system.push(MenuItem::act("Package Manager", Icon::Package, run(Launch::Packages)));
    let me = crate::util::own_path();
    system.push(term("About Nexus-7", Icon::Info, &[&me, "fetch"], true));
    system.extend(of("System"));

    let settings = crate::apps::settings::PAGES
        .iter()
        .map(|&(name, icon)| MenuItem::act(name, icon, run(Launch::Settings(name))))
        .collect();
    let places = crate::apps::files::places()
        .into_iter()
        .map(|(name, icon, path)| MenuItem::act(&name, icon, run(Launch::Files(path))))
        .collect();
    let runner = MenuItem::act("Run…", Icon::Run, Action::RunDialog);

    match layout {
        Layout::Classic => {
            programs.push(MenuItem::sub("Internet", Icon::Browser, internet));
            programs.push(MenuItem::sub("Multimedia", Icon::VideoFile, multimedia));
            if !development.is_empty() {
                programs.push(MenuItem::sub("Development", Icon::CodeFile, development));
            }
            programs.push(MenuItem::sub("Games", Icon::Game, games));
            if !accessories.is_empty() {
                programs.push(MenuItem::sub("Accessories", Icon::Tools, accessories));
            }
            vec![
                MenuItem::sub("Programs", Icon::Program, programs),
                MenuItem::sub("Files", Icon::Folder, places),
                MenuItem::sub("Settings", Icon::Gear, settings),
                MenuItem::sub("System", Icon::Cpu, system),
                runner,
                MenuItem::sub("Shutdown…", Icon::Power, power_items()),
            ]
        }
        Layout::Workspace => {
            accessories.extend(games);
            system.push(MenuItem::sub("Settings", Icon::Gear, settings));
            let mut v = vec![
                MenuItem::sub("Applications", Icon::Program, programs),
                MenuItem::sub("System", Icon::Gear, system),
            ];
            if !development.is_empty() {
                v.push(MenuItem::sub("Development", Icon::CodeFile, development));
            }
            v.extend([
                MenuItem::sub("Internet", Icon::Globe, internet),
                MenuItem::sub("Multimedia", Icon::Music, multimedia),
                MenuItem::sub("Places", Icon::Folder, places),
                MenuItem::sub("Utilities", Icon::Tools, accessories),
                MenuItem::sub("Power", Icon::Power, power_items()),
                runner,
            ]);
            v
        }
    }
}

pub fn entry_item(e: &DesktopEntry) -> MenuItem {
    let action = if e.terminal {
        Action::Launch(Launch::Terminal(TermSpec { argv: e.argv(None), title: e.name.clone(), ..TermSpec::default() }))
    } else {
        Action::Gui(e.argv(None))
    };
    MenuItem::act(&e.name, if e.section() == "Internet" { Icon::Globe } else { Icon::Program }, action)
}

/// A cascade of menu columns; the start menu adds a header and a search line.
pub struct Menu {
    items: Vec<MenuItem>,
    /// Highlighted row in each open column. Only the last may be unset.
    path: Vec<Option<usize>>,
    tops: Vec<usize>,
    columns: Vec<Rect>,
    anchor: (u16, u16),
    /// Grows upwards from the anchor when set.
    upward: bool,
    start: Option<&'static str>,
    search: Field,
    results: Vec<MenuItem>,
    /// Window that opened the popup.
    pub origin: Option<u64>,
}

pub enum MenuEvent {
    None,
    Close,
    Pick(Action),
}

impl Menu {
    pub fn popup(x: u16, y: u16, items: Vec<MenuItem>, origin: Option<u64>) -> Menu {
        Menu {
            items,
            path: vec![None],
            tops: vec![0],
            columns: vec![],
            anchor: (x, y),
            upward: false,
            start: None,
            search: Field::default(),
            results: vec![],
            origin,
        }
    }

    pub fn start(x: u16, y: u16, upward: bool, title: &'static str, layout: Layout) -> Menu {
        let mut m = Menu::popup(x, y, build(layout), None);
        (m.upward, m.start, m.path) = (upward, Some(title), vec![Some(0)]);
        m
    }

    fn searching(&self) -> bool {
        !self.search.is_empty()
    }

    /// Entries of column `depth`.
    fn column(&self, depth: usize) -> &[MenuItem] {
        if self.searching() {
            return &self.results;
        }
        let mut items = &self.items;
        for sel in self.path.iter().take(depth) {
            match sel.and_then(|i| items.get(i)).map(|i| &i.kind) {
                Some(MenuKind::Sub(sub)) => items = sub,
                _ => return &[],
            }
        }
        items
    }

    fn selected(&self) -> Option<&MenuItem> {
        let d = self.path.len() - 1;
        self.column(d).get(self.path[d]?)
    }

    /// Entries in the longest of the first two levels. Sizing the start menu by this keeps
    /// its rows in place under the pointer whichever submenu is shown.
    fn longest(&self) -> usize {
        let sub = |i: &MenuItem| if let MenuKind::Sub(s) = &i.kind { s.len() } else { 0 };
        self.items.iter().map(sub).max().unwrap_or(0).max(self.items.len())
    }

    /// Rows per entry: the start menu is spaced out when the screen is tall enough.
    fn pitch(&self, depth: usize, screen: Rect) -> u16 {
        let n = if depth < 2 { self.longest() } else { self.column(depth).len() } as u16;
        if self.start.is_some() && !self.searching() && n * 2 + 12 <= screen.height * 4 / 5 { 2 } else { 1 }
    }

    pub fn render(&mut self, screen: Rect, buf: &mut Buffer, t: &Theme) {
        self.columns.clear();
        // A highlighted submenu is previewed before it is entered.
        let preview = !self.searching() && matches!(self.selected().map(|i| &i.kind), Some(MenuKind::Sub(_)));
        let depth = if self.searching() { 1 } else { self.path.len() + usize::from(preview) };
        let head = if self.start.is_some() { 2 } else { 0 };
        let foot = if self.start.is_some() { 2 } else { 0 };
        let main_h = (self.longest() as u16 * self.pitch(0, screen))
            .min(screen.height.saturating_sub(4 + head + foot));
        let mut x = self.anchor.0;
        for d in 0..depth {
            let items = self.column(d);
            let pitch = self.pitch(d, screen);
            let widest = items.iter().map(|i| i.label.chars().count()).max().unwrap_or(8) as u16;
            let w = (widest + 9).clamp(if d == 0 && self.start.is_some() { 24 } else { 18 }, 44).min(screen.width);
            let w = if self.searching() { 48.min(screen.width) } else { w };
            let joined = self.start.is_some() && d < 2;
            let rows = if joined { main_h } else { (items.len() as u16 * pitch).min(screen.height.saturating_sub(2)) };
            let h = rows + 2 + if joined { head + foot } else { 0 };
            let y = if d == 0 {
                if self.upward { self.anchor.1.saturating_sub(h) } else { self.anchor.1.min(screen.bottom().saturating_sub(h)) }
            } else if joined {
                self.columns[0].y
            } else {
                let parent = self.columns[d - 1];
                let row = self.path[d - 1].unwrap_or(0).saturating_sub(self.tops[d - 1]) as u16;
                let extra = if self.start.is_some() && d == 2 { head } else { 0 };
                (parent.y + extra + row * self.pitch(d - 1, screen)).min(screen.bottom().saturating_sub(h))
            };
            if d > 0 {
                x = self.columns[d - 1].right() - 1;
                if x + w > screen.right() {
                    x = self.columns[d - 1].x.saturating_sub(w - 1);
                }
            } else {
                x = x.min(screen.right().saturating_sub(w));
            }
            let r = Rect::new(x, y.max(screen.y), w, h.min(screen.height));
            self.columns.push(r);
            if self.tops.len() <= d {
                self.tops.push(0);
            }
            let body = self.body(d, r);
            let visible = (body.height / pitch).max(1) as usize;
            if let Some(Some(sel)) = self.path.get(d) {
                ui::scroll_to(&mut self.tops[d], *sel, visible);
            }
            ui::panel(buf, r, t.border(), t.base());
            let items = self.column(d);
            for (i, item) in items.iter().enumerate().skip(self.tops[d]).take(visible) {
                let row = body.y + (i - self.tops[d]) as u16 * pitch;
                let line = Rect::new(body.x, row, body.width, 1);
                if item.kind == MenuKind::Separator {
                    ui::hline(buf, line.x, row, line.width, t.dimmed());
                    continue;
                }
                let on = self.path.get(d).copied().flatten() == Some(i);
                let style = if on { t.selected() } else { t.base() };
                ui::fill(buf, line, style);
                if let Some(ic) = item.icon {
                    ui::icon(buf, line.x + 1, row, ic, if on { style } else { t.border() });
                }
                ui::text(buf, line.x + 4, row, &ui::clip(&item.label, line.width as usize - 6), line.width - 6, style);
                if matches!(item.kind, MenuKind::Sub(_)) {
                    ui::text(buf, line.right() - 2, row, "►", 1, style);
                }
            }
            ui::scrollbar(buf, r.right() - 1, body.y, body.height, self.tops[d], items.len() * pitch as usize, t);
            if items.is_empty() {
                ui::text(buf, body.x + 1, body.y, "Nothing found", body.width - 1, t.dimmed());
            }
        }
        let Some(title) = self.start else { return };
        let first = self.columns[0];
        let last = self.columns[if self.columns.len() > 1 { 1 } else { 0 }];
        let all = Rect::new(first.x, first.y, last.right() - first.x, first.height);
        // Header and search line span both columns.
        for y in [first.y + 1, first.bottom() - 2] {
            ui::fill(buf, Rect::new(all.x + 1, y, all.width - 2, 1), t.base());
        }
        ui::divider(buf, all, all.y + 2, t.border());
        ui::divider(buf, all, all.bottom() - 3, t.border());
        if self.columns.len() > 1 {
            ui::hline(buf, first.right() - 1, all.y, 1, t.border());
            ui::hline(buf, first.right() - 1, all.bottom() - 1, 1, t.border());
            for (y, c) in [(all.y + 2, "┬"), (all.bottom() - 3, "┴")] {
                ui::text(buf, first.right() - 1, y, c, 1, t.border());
            }
        }
        ui::text(buf, all.x + 2, all.y + 1, title, all.width - 4, t.title());
        if all.width > 36 {
            ui::text(buf, all.right() - 9, all.y + 1, "NEXUS-7", 7, t.border());
        }
        let y = all.bottom() - 2;
        ui::icon(buf, all.x + 2, y, Icon::Prompt, t.border());
        if self.searching() {
            self.search.draw(buf, all.x + 5, y, all.width - 7, true, t);
        } else {
            let end = ui::text(buf, all.x + 5, y, "Search...", all.width - 7, t.dimmed());
            ui::text(buf, end, y, "█", 1, t.border().add_modifier(Modifier::BOLD));
        }
    }

    /// Part of a column that holds entries.
    fn body(&self, d: usize, r: Rect) -> Rect {
        let (head, foot) = if self.start.is_some() && d < 2 { (3, 3) } else { (1, 1) };
        Rect::new(r.x + 1, r.y + head, r.width - 2, r.height.saturating_sub(head + foot))
    }

    fn refresh_search(&mut self) {
        fn collect(items: &[MenuItem], q: &str, out: &mut Vec<MenuItem>) {
            for i in items {
                match &i.kind {
                    MenuKind::Sub(sub) => collect(sub, q, out),
                    MenuKind::Act(_) if i.label.to_lowercase().contains(q) => {
                        if !out.iter().any(|o| o.label == i.label) {
                            out.push(i.clone());
                        }
                    }
                    _ => {}
                }
            }
        }
        let q = self.search.value().to_lowercase();
        self.results.clear();
        let mut found = vec![];
        collect(&self.items, &q, &mut found);
        // The sort is stable, so built-in programs stay ahead of installed ones.
        found.sort_by_key(|i| {
            let l = i.label.to_lowercase();
            if l.starts_with(&q) { 0 } else if l.split(' ').any(|w| w.starts_with(&q)) { 1 } else { 2 }
        });
        self.results = found;
        self.tops.iter_mut().for_each(|t| *t = 0);
        self.path = vec![Some(0)];
    }

    fn advance(&mut self, by: isize) {
        let d = self.path.len() - 1;
        let n = self.column(d).len() as isize;
        if n == 0 {
            return;
        }
        let mut i = self.path[d].map_or(if by > 0 { -1 } else { n }, |i| i as isize);
        for _ in 0..n {
            i = (i + by).rem_euclid(n);
            if self.column(d)[i as usize].kind != MenuKind::Separator {
                break;
            }
        }
        self.path[d] = Some(i as usize);
    }

    fn activate(&mut self) -> MenuEvent {
        match self.selected().map(|i| i.kind.clone()) {
            Some(MenuKind::Act(a)) => MenuEvent::Pick(a),
            Some(MenuKind::Sub(_)) => {
                self.path.push(None);
                self.advance(1);
                MenuEvent::None
            }
            _ => MenuEvent::None,
        }
    }

    pub fn key(&mut self, k: &KeyEv) -> MenuEvent {
        match k.key {
            Key::Esc if self.searching() => {
                self.search = Field::default();
                self.path = vec![Some(0)];
            }
            Key::Esc | Key::Super | Key::Menu => return MenuEvent::Close,
            Key::Up => self.advance(-1),
            Key::Down | Key::Tab => self.advance(1),
            Key::Enter => return self.activate(),
            Key::Right if !self.searching() => {
                if matches!(self.selected().map(|i| &i.kind), Some(MenuKind::Sub(_))) {
                    return self.activate();
                }
            }
            Key::Left if !self.searching() && self.path.len() > 1 => {
                self.path.pop();
            }
            _ if self.start.is_some() => {
                if self.search.key(k) {
                    self.refresh_search();
                }
            }
            _ => {}
        }
        MenuEvent::None
    }

    pub fn mouse(&mut self, m: &MouseEv, screen: Rect) -> MenuEvent {
        let Some(d) = self.columns.iter().rposition(|r| ui::hit(*r, m.x, m.y)) else {
            return if matches!(m.kind, MouseKind::Down(_)) { MenuEvent::Close } else { MenuEvent::None };
        };
        // Columns are those last drawn. Events that arrive together can outlast them.
        let shown = if self.searching() { 1 } else { self.path.len() + 1 };
        if d >= shown {
            return MenuEvent::None;
        }
        let body = self.body(d, self.columns[d]);
        if let MouseKind::Wheel(n) = m.kind {
            let n_items = self.column(d).len();
            let visible = (body.height / self.pitch(d, screen)) as usize;
            self.tops[d] = self.tops[d].saturating_add_signed(n as isize).min(n_items.saturating_sub(visible));
            return MenuEvent::None;
        }
        if !ui::hit(body, m.x, m.y) {
            return MenuEvent::None;
        }
        let i = self.tops[d] + ((m.y - body.y) / self.pitch(d, screen)) as usize;
        let Some(item) = self.column(d).get(i) else { return MenuEvent::None };
        if item.kind == MenuKind::Separator {
            return MenuEvent::None;
        }
        let is_sub = matches!(item.kind, MenuKind::Sub(_));
        self.path.truncate(d);
        self.path.push(Some(i));
        // `tops` never shrinks: a column still on screen may be hit before the next draw.
        self.tops.iter_mut().skip(d + 1).for_each(|t| *t = 0);
        match m.kind {
            // Acting on release lets the user press, slide to an entry and let go.
            MouseKind::Up(_) if !is_sub => self.activate(),
            _ => MenuEvent::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_menu_rows_stay_put() {
        for (w, h) in [(160, 50), (80, 25)] {
            let screen = Rect::new(0, 0, w, h);
            let mut m = Menu::start(0, h - 1, true, "MENU", Layout::Classic);
            let mut seen = vec![];
            for i in 0..m.items.len() {
                m.path = vec![Some(i)];
                m.render(screen, &mut Buffer::empty(screen), &Theme::load("CRT-Orange", None));
                seen.push((m.columns[0], m.pitch(0, screen)));
            }
            assert!(seen.iter().all(|s| *s == seen[0]), "{seen:?}");
        }
    }
}
