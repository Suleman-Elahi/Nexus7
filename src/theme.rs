use ratatui::style::{Color, Modifier, Style};
use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u32);

impl Rgb {
    pub fn parts(self) -> [u32; 3] {
        [self.0 >> 16 & 255, self.0 >> 8 & 255, self.0 & 255]
    }
    pub fn mix(self, other: Rgb, t: f32) -> Rgb {
        let (a, b) = (self.parts(), other.parts());
        let m = |i: usize| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t.clamp(0.0, 1.0)).round() as u32;
        Rgb(m(0) << 16 | m(1) << 8 | m(2))
    }
    pub fn scale(self, k: f32) -> Rgb {
        let m = |v: u32| ((v as f32 * k).round() as u32).min(255);
        let [r, g, b] = self.parts();
        Rgb(m(r) << 16 | m(g) << 8 | m(b))
    }
    pub fn luma(self) -> f32 {
        let [r, g, b] = self.parts();
        (r as f32 * 0.299 + g as f32 * 0.587 + b as f32 * 0.114) / 255.0
    }
    pub fn parse(s: &str) -> Option<Rgb> {
        let s = s.trim_start_matches('#');
        (s.len() == 6).then(|| u32::from_str_radix(s, 16).ok().map(Rgb)).flatten()
    }
    pub fn hex(self) -> String {
        format!("#{:06x}", self.0)
    }
}

impl From<Rgb> for Color {
    fn from(c: Rgb) -> Color {
        Color::from_u32(c.0)
    }
}

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Rgb::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("expected #rrggbb, got {s:?}")))
    }
}

/// WCAG contrast ratio, from 1 to 21.
fn contrast(a: Rgb, b: Rgb) -> f32 {
    let light = |c: Rgb| {
        let [r, g, b] = c.parts().map(|v| {
            let v = v as f32 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `color`, brightened or darkened just enough to be read on `on`: first towards `toward`,
/// which keeps the theme's hue, then towards white or black.
fn readable(color: Rgb, toward: Rgb, on: Rgb) -> Rgb {
    const ENOUGH: f32 = 4.5;
    let (white, black) = (Rgb(0xffffff), Rgb(0));
    let pole = if contrast(white, on) > contrast(black, on) { white } else { black };
    let steps = |from: Rgb, to: Rgb| (0..=20).map(move |i| from.mix(to, i as f32 / 20.0));
    steps(color, toward).chain(steps(toward, pole)).find(|c| contrast(*c, on) >= ENOUGH).unwrap_or(pole)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scene {
    Peak,
    Sunset,
    Grid,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    /// Start button and task list on a bottom panel.
    Classic,
    /// Status bar on top, numbered workspaces at the bottom.
    Workspace,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Theme {
    pub name: String,
    pub background: Rgb,
    pub surface: Rgb,
    pub text: Rgb,
    pub accent: Rgb,
    pub second: Rgb,
    pub dim: Rgb,
    pub select: Rgb,
    pub select_text: Rgb,
    pub scene: Scene,
    pub layout: Layout,
    pub ansi: [Rgb; 16],
}

const BUILTIN: &[&str] = &[
    include_str!("../assets/themes/crt-orange.toml"),
    include_str!("../assets/themes/aurora.toml"),
    include_str!("../assets/themes/dos-blue.toml"),
    include_str!("../assets/themes/amber.toml"),
    include_str!("../assets/themes/mono.toml"),
];

/// Built-in themes followed by the user's; a user theme replaces a built-in of the same name.
pub fn all() -> Vec<Theme> {
    let mut themes: Vec<Theme> =
        BUILTIN.iter().map(|s| toml::from_str(s).expect("built-in theme is valid")).collect();
    let dirs = [crate::config::system_data_dir().join("themes"), crate::config::config_dir().join("themes")];
    for path in dirs.iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten().map(|e| e.path()) {
        if path.extension().is_none_or(|e| e != "toml") {
            continue;
        }
        match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|s| {
            toml::from_str::<Theme>(&s).map_err(|e| e.to_string())
        }) {
            Ok(t) => match themes.iter_mut().find(|o| o.name == t.name) {
                Some(old) => *old = t,
                None => themes.push(t),
            },
            Err(e) => eprintln!("nexus7: ignoring theme {}: {e}", path.display()),
        }
    }
    themes
}

impl Theme {
    pub fn load(name: &str, accent: Option<Rgb>) -> Theme {
        let mut themes = all();
        let i = themes.iter().position(|t| t.name.eq_ignore_ascii_case(name)).unwrap_or(0);
        let t = themes.swap_remove(i);
        let mut t = match accent {
            Some(a) => t.with_accent(a),
            None => t,
        };
        t.text = readable(t.text, t.text, t.surface);
        t.dim = readable(t.dim, t.text, t.surface);
        t.select_text = readable(t.select_text, t.select_text, t.select);
        t
    }

    fn with_accent(mut self, a: Rgb) -> Theme {
        let white = Rgb(0xffffff);
        self.accent = a;
        self.second = a.mix(self.second, 0.3);
        self.text = a.mix(white, 0.35);
        self.dim = self.surface.mix(a, 0.5);
        self.select = self.surface.mix(a, 0.75);
        self.select_text = if self.select.luma() > 0.3 { self.background } else { white };
        self
    }

    pub fn base(&self) -> Style {
        Style::new().fg(self.text.into()).bg(self.surface.into())
    }
    pub fn border(&self) -> Style {
        Style::new().fg(self.accent.into()).bg(self.surface.into())
    }
    pub fn dimmed(&self) -> Style {
        Style::new().fg(self.dim.into()).bg(self.surface.into())
    }
    pub fn label(&self) -> Style {
        self.border()
    }
    pub fn title(&self) -> Style {
        self.border().add_modifier(Modifier::BOLD)
    }
    pub fn selected(&self) -> Style {
        Style::new().fg(self.select_text.into()).bg(self.select.into()).add_modifier(Modifier::BOLD)
    }
    /// Selection in a pane that does not have the keyboard.
    pub fn soft_selected(&self) -> Style {
        Style::new().fg(self.text.into()).bg(self.surface.mix(self.accent, 0.3).into())
    }
    /// Text drawn directly on the wallpaper.
    pub fn on_desktop(&self) -> Style {
        Style::new().fg(self.text.into()).bg(Color::Reset)
    }
}
