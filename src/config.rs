use crate::theme::Rgb;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub theme: String,
    /// `#rrggbb`, or empty to use the theme's own accent.
    pub accent: String,
    pub crt_effect: bool,
    pub scanlines: bool,
    pub pixel_perfect: bool,
    /// `theme`, `peak`, `sunset`, `grid`, `none`, or the path of an image.
    pub wallpaper: String,
    pub desktop_icons: bool,
    /// `theme`, `classic` or `workspace`.
    pub panel: String,
    pub clock_24h: bool,
    pub clock_seconds: bool,
    /// Font height in pixels; 0 selects one from the screen size.
    pub font_size: u16,
    pub keyboard_layout: String,
    /// Another layout to switch to with Super+Space; empty for none.
    pub keyboard_layout2: String,
    pub key_repeat_delay: u32,
    pub key_repeat_rate: u32,
    /// libinput acceleration, -1.0 to 1.0.
    pub mouse_speed: f64,
    pub natural_scroll: bool,
    pub tap_to_click: bool,
    /// Browser command; empty picks the first one installed.
    pub browser: String,
    /// Program for terminal windows; empty uses `$SHELL`.
    pub shell: String,
    /// How file windows look. Kept last: TOML tables follow the plain values.
    pub files: FileView,
    pub power: Power,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Power {
    /// Minutes without input; 0 for never, as for the two sleep times.
    pub screen_off: u32,
    pub lock_on_blank: bool,
    pub suspend_ac: u32,
    pub suspend_battery: u32,
    pub lock_on_suspend: bool,
    pub lid: LidAction,
    pub low_battery: bool,
}

impl Default for Power {
    fn default() -> Self {
        Power {
            screen_off: 10,
            lock_on_blank: true,
            suspend_ac: 0,
            suspend_battery: 30,
            lock_on_suspend: true,
            lid: LidAction::Suspend,
            low_battery: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LidAction {
    Suspend,
    Lock,
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileView {
    pub details: bool,
    pub hidden: bool,
    pub folders_first: bool,
    pub sort: SortKey,
    pub reverse: bool,
}

impl Default for FileView {
    fn default() -> Self {
        FileView { details: false, hidden: false, folders_first: true, sort: SortKey::Name, reverse: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortKey {
    Name,
    Size,
    Type,
    Modified,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            theme: "CRT-Orange".into(),
            accent: String::new(),
            crt_effect: true,
            scanlines: true,
            pixel_perfect: false,
            wallpaper: "theme".into(),
            desktop_icons: true,
            panel: "theme".into(),
            clock_24h: true,
            clock_seconds: false,
            font_size: 0,
            keyboard_layout: system_layout().split(',').next().unwrap_or("us").into(),
            keyboard_layout2: system_layout().split(',').nth(1).unwrap_or_default().into(),
            key_repeat_delay: 400,
            key_repeat_rate: 30,
            mouse_speed: 0.0,
            natural_scroll: false,
            tap_to_click: true,
            browser: String::new(),
            shell: String::new(),
            files: FileView::default(),
            power: Power::default(),
        }
    }
}

impl Config {
    /// The chosen keyboard layouts as name and variant: `de(nodeadkeys)` selects a variant.
    pub fn layouts(&self) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for one in self.keyboard_layout.split(',').chain(self.keyboard_layout2.split(',')) {
            let (name, variant) = one.trim().split_once('(').unwrap_or((one.trim(), ""));
            let layout = (name.to_string(), variant.trim_end_matches(')').to_string());
            if !name.is_empty() && out.len() < 4 && !out.contains(&layout) {
                out.push(layout);
            }
        }
        out
    }

    /// Layout, variant and options in the form xkb takes them.
    pub fn xkb(&self) -> (String, String, &'static str) {
        let all = self.layouts();
        let join = |f: fn(&(String, String)) -> &str| all.iter().map(f).collect::<Vec<_>>().join(",");
        let options = if all.len() > 1 { "grp:win_space_toggle" } else { "" };
        (join(|l| &l.0), join(|l| &l.1), options)
    }
}

/// Console keyboard layout recorded by Debian (`/etc/default/keyboard`) or systemd.
fn system_layout() -> String {
    for (file, key) in [
        ("/etc/default/keyboard", "XKBLAYOUT="),
        ("/etc/vconsole.conf", "XKBLAYOUT="),
        ("/etc/vconsole.conf", "KEYMAP="),
    ] {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        if let Some(v) = text.lines().find_map(|l| l.strip_prefix(key)) {
            let v = v.trim().trim_matches(['"', '\'']);
            let v = v.split(if key == "KEYMAP=" { '-' } else { '\0' }).next().unwrap_or(v);
            if !v.is_empty() {
                return v.into();
            }
        }
    }
    "us".into()
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| "/".into(), PathBuf::from)
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var).filter(|v| !v.is_empty()).map_or_else(|| home().join(fallback), PathBuf::from)
}

pub fn config_dir() -> PathBuf {
    xdg("XDG_CONFIG_HOME", ".config").join("nexus7")
}
pub fn user_data_home() -> PathBuf {
    xdg("XDG_DATA_HOME", ".local/share")
}
pub fn state_dir() -> PathBuf {
    xdg("XDG_STATE_HOME", ".local/state").join("nexus7")
}
/// Installed data files; `NEXUS7_DATA` points at a source checkout during development.
pub fn system_data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("NEXUS7_DATA") {
        return d.into();
    }
    let local = PathBuf::from("/usr/local/share/nexus7");
    if local.is_dir() { local } else { "/usr/share/nexus7".into() }
}

impl Config {
    fn path() -> PathBuf {
        config_dir().join("config.toml")
    }

    /// Returns the configuration and, if the file is unusable, why defaults were used.
    pub fn load() -> (Config, Option<String>) {
        match std::fs::read_to_string(Self::path()) {
            Ok(s) => match toml::from_str(&s) {
                Ok(c) => (c, None),
                Err(e) => (Config::default(), Some(format!("config.toml: {}", e.message()))),
            },
            Err(_) => (Config::default(), None),
        }
    }

    pub fn save(&self) -> anyhow::Result<()> {
        std::fs::create_dir_all(config_dir())?;
        let tmp = config_dir().join(".config.toml.new");
        std::fs::write(&tmp, toml::to_string_pretty(self)?)?;
        std::fs::rename(tmp, Self::path())?;
        Ok(())
    }

    pub fn accent(&self) -> Option<Rgb> {
        Rgb::parse(&self.accent)
    }
}
