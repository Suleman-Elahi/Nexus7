//! Front end for apt and pacman.
use super::{App, Cx, terminal};
use crate::{
    backend::Waker,
    icons::Icon,
    input::{Button, Key, KeyEv, MouseEv, MouseKind},
    platform::{self, PackageTool},
    ui::{self, Field, Hits},
    util,
};
use ratatui::{buffer::Buffer, layout::Rect};
use std::{
    collections::HashSet,
    process::Command,
    sync::mpsc::{self, Receiver},
};

#[derive(Clone, Debug, PartialEq)]
struct Package {
    name: String,
    about: String,
    installed: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Search,
    Main,
    Update,
    Installed,
}

pub struct Packages {
    tool: Option<PackageTool>,
    query: Field,
    typing: bool,
    found: Vec<Package>,
    pending: Option<Receiver<Vec<Package>>>,
    listing_installed: bool,
    cursor: usize,
    top: usize,
    list: Rect,
    buttons: Hits<Act>,
}

fn output(cmd: &str, args: &[&str]) -> String {
    Command::new(cmd)
        .args(args)
        .env("LC_ALL", "C.UTF-8")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn dpkg_installed() -> Vec<Package> {
    output("dpkg-query", &["-W", "-f", "${db:Status-Abbrev}\t${Package}\t${binary:Summary}\n"])
        .lines()
        .filter(|l| l.starts_with("ii"))
        .filter_map(|l| {
            let mut f = l.splitn(3, '\t').skip(1);
            Some(Package { name: f.next()?.into(), about: f.next().unwrap_or("").into(), installed: true })
        })
        .collect()
}

/// `pacman -Ss` and `-Qs` print a name line followed by an indented description.
fn parse_pacman(text: &str, all_installed: bool) -> Vec<Package> {
    let mut out: Vec<Package> = vec![];
    for l in text.lines() {
        if l.starts_with(' ') {
            if let Some(p) = out.last_mut() {
                p.about = l.trim().into();
            }
        } else if let Some(full) = l.split_whitespace().next() {
            let name = full.rsplit('/').next().unwrap_or(full).to_string();
            out.push(Package { name, about: String::new(), installed: all_installed || l.contains("[installed") });
        }
    }
    out
}

fn search(tool: PackageTool, q: &str) -> Vec<Package> {
    let words: Vec<&str> = q.split_whitespace().collect();
    let mut out = match (tool, words.is_empty()) {
        (PackageTool::Apt, true) => dpkg_installed(),
        (PackageTool::Apt, false) => {
            let have: HashSet<String> = dpkg_installed().into_iter().map(|p| p.name).collect();
            let args: Vec<&str> = ["search", "--"].into_iter().chain(words.iter().copied()).collect();
            output("apt-cache", &args)
                .lines()
                .filter_map(|l| l.split_once(" - "))
                .map(|(n, a)| Package { name: n.into(), about: a.into(), installed: have.contains(n) })
                .collect()
        }
        (PackageTool::Pacman, true) => parse_pacman(&output("pacman", &["-Qs"]), true),
        (PackageTool::Pacman, false) => {
            let args: Vec<&str> = ["-Ss", "--"].into_iter().chain(words.iter().copied()).collect();
            parse_pacman(&output("pacman", &args), false)
        }
    };
    let q = q.to_lowercase();
    let rank = |p: &Package| match () {
        _ if p.name == q => 0,
        _ if p.name.starts_with(&q) => 1,
        _ if p.name.contains(&q) => 2,
        _ => 3,
    };
    out.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.name.cmp(&b.name)));
    out
}

impl Packages {
    pub fn new(waker: &Waker) -> Packages {
        let mut p = Packages {
            tool: platform::detect().packages(),
            query: Field::default(),
            typing: true,
            found: vec![],
            pending: None,
            listing_installed: true,
            cursor: 0,
            top: 0,
            list: Rect::default(),
            buttons: Hits::default(),
        };
        p.search(waker);
        p
    }

    fn search(&mut self, waker: &Waker) {
        let Some(tool) = self.tool else { return };
        let q = self.query.value();
        self.listing_installed = q.trim().is_empty();
        let (tx, rx) = mpsc::channel();
        let waker = waker.clone();
        std::thread::spawn(move || {
            let _ = tx.send(search(tool, &q));
            crate::request_redraw(&waker);
        });
        self.pending = Some(rx);
        (self.cursor, self.top) = (0, 0);
    }

    /// Changes run in a terminal so that prompts and passwords work as usual.
    fn run(&self, title: &str, args: &[&str], cx: &mut Cx) {
        // SAFETY: no arguments and cannot fail.
        let root = unsafe { libc::geteuid() } == 0;
        let mut argv: Vec<&str> = vec![];
        if !root {
            match ["sudo", "doas"].into_iter().find(|c| util::which(c).is_some()) {
                Some(c) => argv.push(c),
                None => return cx.notify("sudo is needed to change installed programs"),
            }
        }
        argv.extend(args);
        cx.send(terminal::held(title, Icon::Package, &argv));
    }

    fn act(&mut self, a: Act, cx: &mut Cx) {
        let Some(tool) = self.tool else { return };
        let apt = tool == PackageTool::Apt;
        match a {
            Act::Search => self.search(cx.waker),
            Act::Installed => {
                self.query = Field::default();
                self.search(cx.waker);
            }
            Act::Update => {
                let args: &[&str] =
                    if apt { &["sh", "-c", "apt-get update && apt-get upgrade"] } else { &["pacman", "-Syu"] };
                self.run("Update System", args, cx);
            }
            Act::Main => {
                let Some(p) = self.found.get(self.cursor) else { return };
                let (verb, args): (&str, Vec<&str>) = match (p.installed, apt) {
                    (true, true) => ("Remove", vec!["apt-get", "remove", "--"]),
                    (true, false) => ("Remove", vec!["pacman", "-Rs", "--"]),
                    (false, true) => ("Install", vec!["apt-get", "install", "--"]),
                    (false, false) => ("Install", vec!["pacman", "-S", "--"]),
                };
                let args: Vec<&str> = args.into_iter().chain([p.name.as_str()]).collect();
                self.run(&format!("{verb} {}", p.name), &args, cx);
            }
        }
    }
}

impl App for Packages {
    fn title(&self) -> String {
        "Package Manager".into()
    }
    fn name(&self) -> String {
        "Packages".into()
    }
    fn icon(&self) -> Icon {
        Icon::Package
    }
    fn size(&self) -> (u16, u16) {
        (88, 30)
    }
    fn min_size(&self) -> (u16, u16) {
        (60, 14)
    }

    fn render(&mut self, area: Rect, buf: &mut Buffer, cx: &mut Cx) {
        let t = cx.theme;
        self.buttons.clear();
        if self.tool.is_none() {
            return ui::centered(buf, area, area.y + area.height / 3, "No supported package tool (apt or pacman)", t.base());
        }
        ui::icon(buf, area.x + 1, area.y, Icon::Search, t.border());
        let w = area.width - 6;
        if self.query.is_empty() && !(self.typing && cx.focused) {
            ui::text(buf, area.x + 4, area.y, "Search for a program...", w, t.dimmed());
        } else {
            self.query.draw(buf, area.x + 4, area.y, w, self.typing && cx.focused, t);
        }
        ui::hline(buf, area.x, area.y + 1, area.width, t.border());

        let foot = area.bottom() - 4;
        self.list = Rect::new(area.x, area.y + 2, area.width - 1, foot.saturating_sub(area.y + 2));
        let h = self.list.height as usize;
        self.top = self.top.min(self.found.len().saturating_sub(h));
        if self.found.is_empty() {
            let s = if self.pending.is_some() { "Searching..." } else { "Nothing found" };
            ui::centered(buf, self.list, self.list.y + 1, s, t.dimmed());
        }
        for (i, p) in self.found.iter().enumerate().skip(self.top).take(h) {
            let y = self.list.y + (i - self.top) as u16;
            let style = match (i == self.cursor, self.typing) {
                (true, false) => t.selected(),
                (true, true) => t.soft_selected(),
                _ => t.base(),
            };
            ui::fill(buf, Rect::new(area.x, y, area.width - 1, 1), style);
            ui::icon(buf, area.x + 1, y, if p.installed { Icon::CheckOn } else { Icon::CheckOff }, style);
            ui::text(buf, area.x + 4, y, &ui::clip(&p.name, 26), 26, style);
            let room = area.width.saturating_sub(33);
            ui::text(buf, area.x + 32, y, &ui::clip(&p.about, room as usize), room, style);
        }
        ui::scrollbar(buf, area.right() - 1, self.list.y, self.list.height, self.top, self.found.len(), t);

        ui::hline(buf, area.x, foot, area.width, t.border());
        let what = if self.listing_installed { "installed" } else { "found" };
        ui::text(buf, area.x + 1, foot + 2, &format!("{} {what}", self.found.len()), 20, t.base());
        let main = match self.found.get(self.cursor) {
            Some(p) if p.installed => "Remove",
            _ => "Install",
        };
        let mut x = area.right() - 1;
        for (label, act) in [(main, Act::Main), ("Update All", Act::Update), ("Installed", Act::Installed)] {
            x -= label.len() as u16 + 7;
            let r = ui::button(buf, x, foot + 1, label, act == Act::Main, t);
            self.buttons.add(r, act);
        }
    }

    fn key(&mut self, k: &KeyEv, cx: &mut Cx) {
        let h = self.list.height.max(1) as isize;
        let d = match k.key {
            Key::Up => -1,
            Key::Down => 1,
            Key::PageUp => -h,
            Key::PageDown => h,
            Key::Tab => {
                self.typing = !self.typing;
                return;
            }
            Key::Enter if self.typing => {
                self.act(Act::Search, cx);
                self.typing = false;
                return;
            }
            Key::Enter => return self.act(Act::Main, cx),
            _ => {
                self.typing = true;
                self.query.key(k);
                return;
            }
        };
        self.typing = false;
        ui::step(&mut self.cursor, d, self.found.len());
        ui::scroll_to(&mut self.top, self.cursor, h as usize);
    }

    fn mouse(&mut self, m: &MouseEv, area: Rect, cx: &mut Cx) {
        match m.kind {
            MouseKind::Wheel(n) => self.top = self.top.saturating_add_signed(n as isize * 3),
            MouseKind::Down(Button::Left) => {
                if let Some(a) = self.buttons.at(m.x, m.y) {
                    self.act(a, cx);
                } else if m.y == area.y {
                    self.typing = true;
                } else if ui::hit(self.list, m.x, m.y) {
                    self.typing = false;
                    let i = self.top + (m.y - self.list.y) as usize;
                    if i < self.found.len() {
                        self.cursor = i;
                        if m.double {
                            self.act(Act::Main, cx);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn paste(&mut self, s: &str, _cx: &mut Cx) {
        self.typing = true;
        self.query.insert(s);
    }

    fn tick(&mut self, _cx: &mut Cx) {
        if let Some(v) = self.pending.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.found = v;
            self.pending = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_pacman_listings() {
        let v = parse_pacman("extra/mpv 1:0.40.0-1 [installed]\n    a media player\nextra/mpv-mpris 1.1-1\n    MPRIS\n", false);
        assert_eq!(v[0], Package { name: "mpv".into(), about: "a media player".into(), installed: true });
        assert_eq!((v[1].name.as_str(), v[1].installed), ("mpv-mpris", false));
    }
}
