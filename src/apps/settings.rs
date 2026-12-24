//! Settings.
use super::{Action, App, Cx, Dialog, MenuItem};
use crate::{
    config::{Config, LidAction},
    font, gui,
    icons::Icon,
    input::{Button, Key, KeyEv, MouseEv, MouseKind},
    platform::{self, AudioDevice, VolumeChange},
    power,
    theme::{self, Rgb, Theme},
    ui::{self, Hits},
    util,
};
use ratatui::{buffer::Buffer, layout::Rect, style::Style};
use std::sync::mpsc::{self, Receiver};

pub const PAGES: &[(&str, Icon)] = &[
    ("Appearance", Icon::Picture),
    ("Desktop", Icon::Desktop),
    ("Panel", Icon::Panel),
    ("Fonts", Icon::Font),
    ("Colors", Icon::Palette),
    ("Keyboard", Icon::Keyboard),
    ("Mouse", Icon::Mouse),
    ("Sound", Icon::Speaker),
    ("Power", Icon::Battery),
    ("System", Icon::Gear),
];

const ACCENTS: [u32; 8] = [0xff7a1a, 0x2ee67a, 0x1fc8c8, 0x4d8fe8, 0xa06bff, 0xe65aa8, 0xf2c14e, 0xd8d8d0];

/// One line of a page. Keys name the setting changed through `Settings::set`.
enum Row {
    Select { label: &'static str, key: &'static str, value: String, options: Vec<(String, String)> },
    Toggle { label: &'static str, key: &'static str, on: bool },
    Swatches,
    Slider { label: &'static str, key: &'static str, value: u32, muted: bool },
    Preview,
    PanelPreview,
    Palette,
    Text(&'static str, String),
    Note(&'static str),
}

impl Row {
    fn height(&self) -> u16 {
        match self {
            Row::Text(..) => 1,
            Row::Preview | Row::Palette | Row::PanelPreview => 5,
            _ => 2,
        }
    }
    fn focusable(&self) -> bool {
        matches!(self, Row::Select { .. } | Row::Toggle { .. } | Row::Swatches | Row::Slider { .. })
    }
}

#[derive(Clone)]
enum Spot {
    Page(usize),
    Row(usize),
    Swatch(usize),
    Slider(&'static str, u32),
    Apply,
    Cancel,
}

#[derive(Clone, Copy, PartialEq)]
enum Focus {
    Pages,
    Rows,
    Apply,
    Cancel,
}

type Audio = (Vec<AudioDevice>, Vec<AudioDevice>);

pub struct Settings {
    page: usize,
    draft: Config,
    /// Configuration the draft started from.
    base: Config,
    preview: Theme,
    themes: Vec<String>,
    layouts: Vec<(String, String)>,
    facts: Vec<(&'static str, String)>,
    /// Active power mode and those on offer; asked for when the page is first shown.
    profiles: Option<Option<(String, Vec<String>)>>,
    audio: Audio,
    incoming: Option<Receiver<Audio>>,
    focus: Focus,
    row: usize,
    hits: Hits<Spot>,
}

/// Keyboard layouts known to xkb as code and description.
fn xkb_layouts() -> Vec<(String, String)> {
    let text = std::fs::read_to_string("/usr/share/X11/xkb/rules/base.lst").unwrap_or_default();
    let mut v: Vec<(String, String)> = text
        .lines()
        .skip_while(|l| !l.starts_with("! layout"))
        .skip(1)
        .take_while(|l| !l.starts_with('!'))
        .filter_map(|l| l.trim().split_once(char::is_whitespace))
        .map(|(c, d)| (c.to_string(), format!("{} ({c})", d.trim())))
        .collect();
    v.sort_by(|a, b| a.1.cmp(&b.1));
    if v.is_empty() {
        v = [("us", "English (US)"), ("gb", "English (UK)"), ("de", "German"), ("fr", "French"), ("es", "Spanish")]
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .to_vec();
    }
    v
}

fn options(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

fn page_index(name: &str) -> usize {
    PAGES.iter().position(|p| p.0 == name).unwrap_or(0)
}

impl Settings {
    pub fn new(page: &str, cfg: &Config) -> Settings {
        Settings {
            page: page_index(page),
            draft: cfg.clone(),
            base: cfg.clone(),
            preview: Theme::load(&cfg.theme, cfg.accent()),
            themes: theme::all().into_iter().map(|t| t.name).collect(),
            layouts: xkb_layouts(),
            facts: vec![],
            profiles: None,
            audio: Default::default(),
            incoming: None,
            focus: Focus::Pages,
            row: 0,
            hits: Hits::default(),
        }
    }

    fn rows(&self, cx: &Cx) -> Vec<Row> {
        let c = &self.draft;
        let toggle = |label, key, on| Row::Toggle { label, key, on };
        let select = |label, key, value: &str, options| Row::Select { label, key, value: value.into(), options };
        match PAGES[self.page].0 {
            "Appearance" => vec![
                select("Theme:", "theme", &c.theme, self.themes.iter().map(|t| (t.clone(), t.clone())).collect()),
                Row::Swatches,
                Row::Preview,
                toggle("CRT Effect", "crt", c.crt_effect),
                toggle("Scanlines", "scanlines", c.scanlines),
                toggle("Pixel Perfect", "pixel", c.pixel_perfect),
            ],
            "Desktop" => {
                let mut o = options(&[
                    ("theme", "From theme"),
                    ("peak", "Mountain Peak"),
                    ("sunset", "Sunset"),
                    ("grid", "Grid"),
                    ("none", "Plain"),
                    ("ask", "Image file…"),
                ]);
                if c.wallpaper.contains('/') {
                    o.push((c.wallpaper.clone(), util::tilde(c.wallpaper.as_ref())));
                }
                vec![
                    select("Wallpaper:", "wallpaper", &c.wallpaper, o),
                    toggle("Desktop icons", "icons", c.desktop_icons),
                    Row::Note("Items in ~/Desktop appear beside the standard icons."),
                ]
            }
            "Panel" => vec![
                select(
                    "Layout:",
                    "panel",
                    &c.panel,
                    options(&[
                        ("theme", "From theme"),
                        ("classic", "Classic (Start button)"),
                        ("workspace", "Status bar + workspaces"),
                    ]),
                ),
                Row::PanelPreview,
                toggle("24-hour clock", "h24", c.clock_24h),
                toggle("Show seconds", "seconds", c.clock_seconds),
            ],
            "Fonts" => {
                let mut o = options(&[("0", "Automatic")]);
                o.extend(font::SIZES.iter().map(|s| (s.to_string(), format!("Terminus {s}"))));
                vec![
                    select("Size:", "font", &c.font_size.to_string(), o),
                    Row::Text("Sample", "The quick brown fox 0123456789".into()),
                    Row::Text("", "░▒▓█ ┌─┬─┐ ► ◄ ▲ ▼ {}[]()<>".into()),
                    Row::Note("Smaller text shows more on the screen."),
                ]
            }
            "Colors" => vec![Row::Swatches, Row::Note("The first swatch is the theme's own colour."), Row::Palette],
            "Keyboard" => {
                let ms = |v: &[u32], unit: &str| v.iter().map(|n| (n.to_string(), format!("{n} {unit}"))).collect();
                vec![
                    select("Layout:", "layout", &c.keyboard_layout, self.layouts.clone()),
                    select("Second layout:", "layout2", &c.keyboard_layout2, {
                        let mut all = options(&[("", "None")]);
                        all.extend(self.layouts.iter().cloned());
                        all
                    }),
                    select("Repeat after:", "delay", &c.key_repeat_delay.to_string(), ms(&[200, 300, 400, 600, 900], "ms")),
                    select("Repeat rate:", "rate", &c.key_repeat_rate.to_string(), ms(&[10, 20, 30, 45, 60], "per second")),
                    Row::Note("Super+Space switches layout. Super+H lists shortcuts."),
                ]
            }
            "Mouse" => vec![
                select(
                    "Speed:",
                    "speed",
                    &format!("{:.1}", c.mouse_speed),
                    options(&[
                        ("-0.8", "Slowest"),
                        ("-0.4", "Slow"),
                        ("0.0", "Normal"),
                        ("0.4", "Fast"),
                        ("0.8", "Fastest"),
                    ]),
                ),
                toggle("Natural scrolling", "natural", c.natural_scroll),
                toggle("Tap to click", "tap", c.tap_to_click),
            ],
            "Sound" => {
                let dev = |v: &[AudioDevice]| {
                    let now = v.iter().find(|d| d.default).map_or(String::new(), |d| d.id.clone());
                    (now, v.iter().map(|d| (d.id.clone(), d.name.clone())).collect::<Vec<_>>())
                };
                let Some((value, muted)) = cx.stats.volume else {
                    return vec![Row::Note("PipeWire is not running, so there is no sound.")];
                };
                let (out, outs) = dev(&self.audio.0);
                let (mic, mics) = dev(&self.audio.1);
                vec![
                    Row::Slider { label: "Volume:", key: "volume", value, muted },
                    toggle("Mute", "mute", muted),
                    select("Output:", "sink", &out, outs),
                    select("Input:", "source", &mic, mics),
                    Row::Note("Changes on this page take effect at once."),
                ]
            }
            "Power" => {
                let p = c.power;
                let minutes = |values: &[u32]| {
                    let name = |m: &u32| match m {
                        0 => "Never".to_string(),
                        1 => "1 minute".into(),
                        m => format!("{m} minutes"),
                    };
                    values.iter().map(|m| (m.to_string(), name(m))).collect::<Vec<_>>()
                };
                let battery = platform::battery().is_some();
                let mut v = vec![
                    select("Screen off:", "screen_off", &p.screen_off.to_string(), minutes(&[0, 1, 5, 10, 15, 30])),
                    toggle("Lock when screen off", "lock_blank", p.lock_on_blank),
                ];
                let sleep = minutes(&[0, 15, 30, 60, 120]);
                if battery {
                    v.push(select("Sleep, battery:", "sleep_battery", &p.suspend_battery.to_string(), sleep.clone()));
                }
                let label = if battery { "Sleep, mains:" } else { "Sleep when idle:" };
                v.push(select(label, "sleep_ac", &p.suspend_ac.to_string(), sleep));
                v.push(toggle("Lock after sleeping", "lock_sleep", p.lock_on_suspend));
                if power::lid_closed().is_some() {
                    let lid = match p.lid {
                        LidAction::Suspend => "suspend",
                        LidAction::Lock => "lock",
                        LidAction::Nothing => "nothing",
                    };
                    let o = options(&[("suspend", "Sleep"), ("lock", "Lock, stay awake"), ("nothing", "Nothing")]);
                    v.push(select("Closing the lid:", "lid", lid, o));
                }
                if battery {
                    v.push(toggle("Warn on low battery", "low_battery", p.low_battery));
                }
                if let Some(value) = power::brightness() {
                    v.push(Row::Slider { label: "Brightness:", key: "brightness", value, muted: false });
                }
                if let Some(Some((now, all))) = &self.profiles {
                    let name = |n: &str| match n {
                        "power-saver" => "Power saver",
                        "performance" => "Performance",
                        _ => "Balanced",
                    };
                    let o = all.iter().map(|n| (n.clone(), name(n).to_string())).collect();
                    v.push(select("Power mode:", "profile", now, o));
                }
                v.push(Row::Note("Super+L locks at once. Brightness and mode apply at once."));
                v
            }
            _ => {
                let mut browsers = options(&[("", "First installed")]);
                browsers.extend(gui::installed_browsers().into_iter().map(|b| (b.to_string(), b.to_string())));
                let mut v = vec![select("Web browser:", "browser", &c.browser, browsers)];
                v.extend(self.facts.iter().map(|(k, f)| Row::Text(k, f.clone())));
                v
            }
        }
    }

    fn set(&mut self, key: &str, v: &str, cx: &mut Cx) {
        let c = &mut self.draft;
        let num = |old: u32| v.parse().unwrap_or(old);
        match key {
            "theme" => c.theme = v.into(),
            "wallpaper" if v == "ask" => {
                return cx.send(Dialog::prompt("Wallpaper", "Path of a PNG, JPEG or WebP image:", "~/Pictures/", "image"));
            }
            "wallpaper" => c.wallpaper = v.into(),
            "panel" => c.panel = v.into(),
            "font" => c.font_size = num(c.font_size as u32) as u16,
            "layout" => c.keyboard_layout = v.into(),
            "layout2" => c.keyboard_layout2 = v.into(),
            "delay" => c.key_repeat_delay = num(c.key_repeat_delay),
            "rate" => c.key_repeat_rate = num(c.key_repeat_rate),
            "speed" => c.mouse_speed = v.parse().unwrap_or(0.0),
            "browser" => c.browser = v.into(),
            "screen_off" => c.power.screen_off = num(c.power.screen_off),
            "sleep_battery" => c.power.suspend_battery = num(c.power.suspend_battery),
            "sleep_ac" => c.power.suspend_ac = num(c.power.suspend_ac),
            "lid" => {
                c.power.lid = match v {
                    "lock" => LidAction::Lock,
                    "nothing" => LidAction::Nothing,
                    _ => LidAction::Suspend,
                }
            }
            "profile" => {
                power::set_profile(v);
                if let Some(Some((now, _))) = &mut self.profiles {
                    *now = v.into();
                }
            }
            "sink" | "source" => {
                util::run_quiet("wpctl", &["set-default", v]);
                let list = if key == "sink" { &mut self.audio.0 } else { &mut self.audio.1 };
                list.iter_mut().for_each(|d| d.default = d.id == v);
            }
            _ => {}
        }
        self.preview = Theme::load(&self.draft.theme, self.draft.accent());
    }

    fn toggle(&mut self, key: &str, cx: &mut Cx) {
        let c = &mut self.draft;
        let flag = match key {
            "crt" => &mut c.crt_effect,
            "scanlines" => &mut c.scanlines,
            "pixel" => &mut c.pixel_perfect,
            "icons" => &mut c.desktop_icons,
            "h24" => &mut c.clock_24h,
            "seconds" => &mut c.clock_seconds,
            "natural" => &mut c.natural_scroll,
            "tap" => &mut c.tap_to_click,
            "lock_blank" => &mut c.power.lock_on_blank,
            "lock_sleep" => &mut c.power.lock_on_suspend,
            "low_battery" => &mut c.power.low_battery,
            "mute" => return cx.send(Action::Volume(VolumeChange::Mute)),
            _ => return,
        };
        *flag = !*flag;
    }

    fn slide(&mut self, key: &str, value: u32, cx: &mut Cx) {
        match key {
            "brightness" => power::set_brightness(value),
            _ => cx.send(Action::Volume(VolumeChange::Set(value))),
        }
    }

    fn accent(&mut self, i: usize) {
        self.draft.accent = if i == 0 { String::new() } else { Rgb(ACCENTS[i - 1]).hex() };
        self.preview = Theme::load(&self.draft.theme, self.draft.accent());
    }

    fn swatch(&self) -> usize {
        self.draft.accent().map_or(0, |a| ACCENTS.iter().position(|c| *c == a.0).map_or(0, |i| i + 1))
    }

    fn popup(&self, row: &Row, x: u16, y: u16, cx: &mut Cx) {
        let Row::Select { key, options, value, .. } = row else { return };
        let items = options
            .iter()
            .map(|(v, label)| {
                let icon = if v == value { Icon::CheckOn } else { Icon::CheckOff };
                MenuItem::act(label, icon, Action::App(format!("set {key}"), v.clone()))
            })
            .collect();
        cx.send(Action::Popup { x, y, items });
    }

    fn apply(&mut self, cx: &mut Cx) {
        self.base = self.draft.clone();
        cx.send(Action::SetConfig(Box::new(self.draft.clone())));
    }

    fn activate(&mut self, i: usize, at: (u16, u16), cx: &mut Cx) {
        let rows = self.rows(cx);
        match rows.get(i) {
            Some(Row::Toggle { key, .. }) => self.toggle(key, cx),
            Some(row @ Row::Select { .. }) => self.popup(row, at.0, at.1, cx),
            Some(Row::Swatches) => self.accent((self.swatch() + 1) % (ACCENTS.len() + 1)),
            _ => {}
        }
    }

    fn draw_row(&mut self, i: usize, row: &Row, r: Rect, buf: &mut Buffer, cx: &Cx) {
        let t = cx.theme;
        let on = self.focus == Focus::Rows && self.row == i && cx.focused;
        let label = if on { t.title() } else { t.label() };
        let vx = r.x + 16;
        let vw = r.width.saturating_sub(17).min(34);
        let mark = |buf: &mut Buffer| {
            if on {
                ui::text(buf, r.x - 2, r.y, "►", 1, t.title());
            }
        };
        match row {
            Row::Select { label: l, value, options, .. } => {
                mark(buf);
                ui::text(buf, r.x, r.y, l, 15, label);
                let shown = options.iter().find(|o| o.0 == *value).map_or(value.as_str(), |o| &o.1);
                let style = if on { t.selected() } else { t.soft_selected() };
                ui::fill(buf, Rect::new(vx, r.y, vw, 1), style);
                ui::text(buf, vx + 1, r.y, &ui::clip(shown, vw as usize - 5), vw - 4, style);
                ui::icon(buf, vx + vw - 3, r.y, Icon::DropDown, style);
                self.hits.add(Rect::new(vx, r.y, vw, 1), Spot::Row(i));
            }
            Row::Toggle { label: l, on: set, .. } => {
                mark(buf);
                ui::icon(buf, r.x, r.y, if *set { Icon::CheckOn } else { Icon::CheckOff }, t.border());
                ui::text(buf, r.x + 3, r.y, l, r.width - 12, if on { t.title() } else { t.base() });
                let (s, style) = if *set { (" ON  ", t.selected()) } else { (" OFF ", t.soft_selected()) };
                ui::text(buf, vx + 9, r.y, s, 5, style);
                self.hits.add(Rect::new(r.x, r.y, 30, 1), Spot::Row(i));
            }
            Row::Swatches => {
                mark(buf);
                ui::text(buf, r.x, r.y, "Accent color:", 15, label);
                let own = Theme::load(&self.draft.theme, None).accent;
                let now = self.swatch();
                for (n, c) in std::iter::once(own).chain(ACCENTS.map(Rgb)).enumerate() {
                    let x = vx + n as u16 * 4;
                    if x + 3 > r.right() {
                        break;
                    }
                    let text = if n == now { "[■]" } else { "   " };
                    let ink = if c.luma() > 0.4 { Rgb(0) } else { Rgb(0xffffff) };
                    ui::text(buf, x, r.y, text, 3, Style::new().fg(ink.into()).bg(c.into()));
                    self.hits.add(Rect::new(x, r.y, 3, 1), Spot::Swatch(n));
                }
            }
            Row::Slider { label: l, key, value, muted } => {
                mark(buf);
                ui::text(buf, r.x, r.y, l, 15, label);
                let w = vw - 6;
                ui::gauge(buf, vx, r.y, w, *value as f32 / 100.0, t);
                let s = if *muted { "mute".into() } else { format!("{value}%") };
                ui::text(buf, vx + w + 1, r.y, &s, 5, t.base());
                for x in 0..w {
                    self.hits.add(Rect::new(vx + x, r.y, 1, 1), Spot::Slider(key, (x as u32 * 100 / (w as u32 - 1)).min(100)));
                }
            }
            Row::Preview => {
                let p = &self.preview;
                let b = Rect { width: r.width - 1, height: 4, ..r };
                ui::panel(buf, b, p.border(), p.base());
                ui::text(buf, b.x + 2, b.y + 1, "Nexus-7 Terminal", b.width - 4, p.title());
                let end = ui::text(buf, b.x + 2, b.y + 2, "> Customize your experience", b.width - 4, p.base());
                ui::text(buf, end, b.y + 2, "█", 1, p.border());
            }
            Row::PanelPreview => {
                let p = &self.preview;
                let b = Rect { width: r.width - 1, height: 4, ..r };
                ui::panel(buf, Rect { height: 3, ..b }, p.border(), p.base());
                let y = b.y + 1;
                let layout = match self.draft.panel.as_str() {
                    "classic" => theme::Layout::Classic,
                    "workspace" => theme::Layout::Workspace,
                    _ => p.layout,
                };
                let clock = util::clock(self.draft.clock_24h, self.draft.clock_seconds);
                match layout {
                    theme::Layout::Classic => {
                        ui::text(buf, b.x + 1, y, " >_ Start ", 10, p.selected());
                        ui::vline(buf, b.x + 12, y, 1, p.border());
                        for (n, ic) in [Icon::Folder, Icon::Gear, Icon::Globe].into_iter().enumerate() {
                            ui::icon(buf, b.x + 14 + n as u16 * 4, y, ic, p.border());
                        }
                        ui::text(buf, b.right() - clock.len() as u16 - 2, y, &clock, 12, p.base());
                    }
                    theme::Layout::Workspace => {
                        ui::text(buf, b.x + 2, y, "NEXUS-7", 8, p.title());
                        ui::centered(buf, b, y, &clock, p.base());
                        ui::icon(buf, b.right() - 4, y, Icon::Wifi, p.border());
                    }
                }
            }
            Row::Palette => {
                for n in 0..16u16 {
                    let c = self.preview.ansi[n as usize];
                    ui::text(buf, r.x + n % 8 * 5, r.y + n / 8 * 2, "    ", 4, Style::new().bg(c.into()));
                }
            }
            Row::Text(k, v) => {
                ui::text(buf, r.x, r.y, k, 15, t.label());
                let w = r.width.saturating_sub(12);
                ui::text(buf, r.x + 11, r.y, &ui::clip(v, w as usize), w, t.base());
            }
            Row::Note(s) => {
                ui::text(buf, r.x, r.y, &ui::clip(s, r.width as usize), r.width, t.dimmed());
            }
        }
    }
}

impl App for Settings {
    fn title(&self) -> String {
        format!("Settings - {}", PAGES[self.page].0)
    }
    fn name(&self) -> String {
        "Settings".into()
    }
    fn icon(&self) -> Icon {
        Icon::Gear
    }
    fn size(&self) -> (u16, u16) {
        (80, 25)
    }
    fn min_size(&self) -> (u16, u16) {
        (66, 20)
    }

    fn render(&mut self, area: Rect, buf: &mut Buffer, cx: &mut Cx) {
        let t = cx.theme;
        self.hits.clear();
        const SIDE: u16 = 19;
        // Short windows list the pages without gaps.
        let gap = if area.height as usize >= PAGES.len() * 2 - 1 { 2 } else { 1 };
        for (i, (name, icon)) in PAGES.iter().enumerate() {
            let r = Rect::new(area.x, area.y + i as u16 * gap, SIDE, 1);
            if r.y >= area.bottom() {
                break;
            }
            let on = i == self.page;
            let style = match (on, self.focus == Focus::Pages) {
                (true, true) => t.selected(),
                (true, false) => t.soft_selected(),
                _ => t.base(),
            };
            ui::fill(buf, r, style);
            ui::icon(buf, r.x + 1, r.y, *icon, if on { style } else { t.border() });
            ui::text(buf, r.x + 5, r.y, name, SIDE - 5, style);
            self.hits.add(r, Spot::Page(i));
        }
        ui::vline(buf, area.x + SIDE, area.y, area.height, t.border());

        let rows = self.rows(cx);
        let x = area.x + SIDE + 4;
        let mut y = area.y + 1;
        let foot = area.bottom() - 3;
        for (i, row) in rows.iter().enumerate() {
            if y + row.height() > foot + 1 {
                break;
            }
            self.draw_row(i, row, Rect::new(x, y, area.right() - x, row.height()), buf, cx);
            y += row.height();
        }
        let cancel = ui::button(buf, area.right() - 13, foot, "Cancel", self.focus == Focus::Cancel && cx.focused, t);
        let apply = ui::button(buf, area.right() - 25, foot, "Apply", self.focus != Focus::Cancel, t);
        self.hits.add(cancel, Spot::Cancel);
        self.hits.add(apply, Spot::Apply);
        if self.draft != *cx.cfg {
            ui::text(buf, x, foot + 1, "Not applied yet", area.right() - x - 26, t.dimmed());
        }
    }

    fn key(&mut self, k: &KeyEv, cx: &mut Cx) {
        let rows = self.rows(cx);
        let usable: Vec<usize> = (0..rows.len()).filter(|i| rows[*i].focusable()).collect();
        let order = [Focus::Pages, Focus::Rows, Focus::Apply, Focus::Cancel];
        let at = order.iter().position(|f| *f == self.focus).unwrap_or(0);
        match (k.key, self.focus) {
            (Key::Tab | Key::BackTab, _) => {
                let d = if k.key == Key::Tab { 1 } else { 3 };
                self.focus = order[(at + d) % 4];
                if self.focus == Focus::Rows {
                    match usable.first() {
                        Some(r) => self.row = *r,
                        None => self.focus = order[(at + 2 * d) % 4],
                    }
                }
            }
            (Key::Esc, _) if self.focus != Focus::Pages => self.focus = Focus::Pages,
            (Key::Up | Key::Down, Focus::Pages) => {
                ui::step(&mut self.page, if k.key == Key::Up { -1 } else { 1 }, PAGES.len());
            }
            (Key::Right | Key::Enter, Focus::Pages) => {
                if let Some(r) = usable.first() {
                    (self.focus, self.row) = (Focus::Rows, *r);
                }
            }
            (Key::Up | Key::Down, Focus::Rows) => {
                let mut i = usable.iter().position(|r| *r == self.row).unwrap_or(0);
                if k.key == Key::Down && i + 1 == usable.len() {
                    self.focus = Focus::Apply;
                } else {
                    ui::step(&mut i, if k.key == Key::Up { -1 } else { 1 }, usable.len());
                    self.row = usable.get(i).copied().unwrap_or(0);
                }
            }
            (Key::Left | Key::Right, Focus::Rows) => {
                let d: isize = if k.key == Key::Left { -1 } else { 1 };
                match rows.get(self.row) {
                    Some(Row::Swatches) => {
                        let mut i = self.swatch();
                        ui::step(&mut i, d, ACCENTS.len() + 1);
                        self.accent(i);
                    }
                    Some(Row::Slider { key, value, .. }) => match *key {
                        "volume" => cx.send(Action::Volume(VolumeChange::Step(d as i32 * 5))),
                        key => self.slide(key, value.saturating_add_signed(d as i32 * 5).min(100), cx),
                    },
                    Some(Row::Select { key, value, options, .. }) => {
                        let mut i = options.iter().position(|o| o.0 == *value).unwrap_or(0);
                        ui::step(&mut i, d, options.len());
                        if let Some((v, _)) = options.get(i).filter(|o| o.0 != "ask") {
                            self.set(key, v, cx);
                        }
                    }
                    _ if d < 0 => self.focus = Focus::Pages,
                    _ => {}
                }
            }
            (Key::Enter | Key::Char(' '), Focus::Rows) => {
                // The popup belongs next to the control, whose place is known from drawing.
                let spot = self.spot_of(self.row);
                self.activate(self.row, spot, cx);
            }
            (Key::Up, Focus::Apply | Focus::Cancel) => {
                if let Some(r) = usable.last() {
                    (self.focus, self.row) = (Focus::Rows, *r);
                }
            }
            (Key::Left | Key::Right, Focus::Apply | Focus::Cancel) => {
                self.focus = if self.focus == Focus::Apply { Focus::Cancel } else { Focus::Apply };
            }
            (Key::Enter | Key::Char(' '), Focus::Apply) => self.apply(cx),
            (Key::Enter | Key::Char(' '), Focus::Cancel) => cx.send(Action::CloseWindow),
            _ => {}
        }
    }

    fn mouse(&mut self, m: &MouseEv, _area: Rect, cx: &mut Cx) {
        let spot = self.hits.at(m.x, m.y);
        match (m.kind, spot) {
            (MouseKind::Drag(Button::Left), Some(Spot::Slider(key, v))) => self.slide(key, v, cx),
            (MouseKind::Down(Button::Left), Some(spot)) => match spot {
                Spot::Page(i) => {
                    self.page = i;
                    self.focus = Focus::Pages;
                }
                Spot::Row(i) => {
                    (self.focus, self.row) = (Focus::Rows, i);
                    let at = self.spot_of(i);
                    self.activate(i, at, cx);
                }
                Spot::Swatch(i) => self.accent(i),
                Spot::Slider(key, v) => self.slide(key, v, cx),
                Spot::Apply => self.apply(cx),
                Spot::Cancel => cx.send(Action::CloseWindow),
            },
            _ => {}
        }
    }

    fn command(&mut self, cmd: &str, value: &str, cx: &mut Cx) {
        if let Some(key) = cmd.strip_prefix("set ") {
            return self.set(key, value, cx);
        }
        match cmd {
            "page" => {
                self.page = page_index(value);
                self.focus = Focus::Pages;
            }
            "image" => {
                let p = util::expand(value.trim());
                if p.is_file() {
                    self.draft.wallpaper = p.to_string_lossy().into_owned();
                } else {
                    cx.notify("No such image file");
                }
            }
            _ => {}
        }
    }

    fn tick(&mut self, cx: &mut Cx) {
        // File windows own this part; applying here must not undo their changes.
        (self.draft.files, self.base.files) = (cx.cfg.files, cx.cfg.files);
        // Follow changes made elsewhere while nothing is being edited here.
        if self.draft == self.base && self.base != *cx.cfg {
            self.base = cx.cfg.clone();
            self.draft = cx.cfg.clone();
            self.preview = Theme::load(&self.draft.theme, self.draft.accent());
        }
        match PAGES[self.page].0 {
            "Sound" if self.incoming.is_none() && self.audio.0.is_empty() => {
                let (tx, rx) = mpsc::channel();
                let waker = cx.waker.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(platform::audio_devices());
                    crate::request_redraw(&waker);
                });
                self.incoming = Some(rx);
            }
            "Power" if self.profiles.is_none() => self.profiles = Some(power::profiles()),
            "System" if self.facts.is_empty() => self.facts = crate::fetch::facts(),
            _ => {}
        }
        if let Some(a) = self.incoming.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.audio = a;
        }
    }
}

impl Settings {
    /// Corner for the popup of a row: below its control.
    fn spot_of(&self, row: usize) -> (u16, u16) {
        self.hits.find(|s| matches!(s, Spot::Row(i) if *i == row)).map_or((0, 0), |r| (r.x, r.y + 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_choice_round_trips() {
        let mut s = Settings::new("Colors", &Config::default());
        assert_eq!((s.page, s.swatch()), (4, 0));
        s.accent(3);
        assert_eq!((s.draft.accent.as_str(), s.swatch()), ("#1fc8c8", 3));
        s.accent(0);
        assert!(s.draft.accent.is_empty());
    }

    #[test]
    fn finds_keyboard_layouts() {
        assert!(xkb_layouts().iter().any(|l| l.0 == "us"));
    }
}
