#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Esc,
    Backspace,
    Tab,
    BackTab,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    F(u8),
    /// Super pressed and released without another key in between.
    Super,
    VolumeUp,
    VolumeDown,
    Mute,
    BrightnessUp,
    BrightnessDown,
    PrintScreen,
    /// The context menu key.
    Menu,
    /// Not a key press: the keyboard switched to this layout.
    Layout(u8),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub logo: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct KeyEv {
    pub key: Key,
    pub mods: Mods,
}

impl KeyEv {
    pub fn plain(key: Key) -> Self {
        Self { key, mods: Mods::default() }
    }
    pub fn ctrl(&self, c: char) -> bool {
        self.mods.ctrl && !self.mods.alt && self.key == Key::Char(c)
    }
    /// A character that should be inserted as text.
    pub fn text(&self) -> Option<char> {
        match self.key {
            Key::Char(c) if !self.mods.ctrl && !self.mods.alt && !self.mods.logo => Some(c),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseKind {
    Down(Button),
    Up(Button),
    Drag(Button),
    Move,
    Wheel(i32),
}

/// Mouse event in cell coordinates.
#[derive(Clone, Copy, Debug)]
pub struct MouseEv {
    pub kind: MouseKind,
    pub x: u16,
    pub y: u16,
    pub double: bool,
    pub mods: Mods,
}

#[derive(Clone, Debug)]
pub enum Event {
    Key(KeyEv),
    Mouse(MouseEv),
    Paste(String),
    /// Contents must be redrawn in full (resize, VT switch, hotplug).
    Redraw,
    Quit,
}

/// Turns raw button and pointer transitions into `MouseEv`s.
#[derive(Default)]
pub struct Pointer {
    held: Option<Button>,
    pos: (u16, u16),
    last: Option<(std::time::Instant, Button, (u16, u16))>,
}

impl Pointer {
    pub fn motion(&mut self, x: u16, y: u16, mods: Mods) -> Option<MouseEv> {
        if self.pos == (x, y) {
            return None;
        }
        self.pos = (x, y);
        let kind = self.held.map_or(MouseKind::Move, MouseKind::Drag);
        Some(MouseEv { kind, x, y, double: false, mods })
    }

    pub fn button(&mut self, b: Button, down: bool, mods: Mods) -> MouseEv {
        let (x, y) = self.pos;
        if !down {
            self.held = None;
            return MouseEv { kind: MouseKind::Up(b), x, y, double: false, mods };
        }
        self.held = Some(b);
        let now = std::time::Instant::now();
        let double = self
            .last
            .is_some_and(|(t, lb, lp)| lb == b && lp == self.pos && now.duration_since(t).as_millis() < 400);
        self.last = (!double).then_some((now, b, self.pos));
        MouseEv { kind: MouseKind::Down(b), x, y, double, mods }
    }

    pub fn wheel(&self, delta: i32, mods: Mods) -> MouseEv {
        MouseEv { kind: MouseKind::Wheel(delta), x: self.pos.0, y: self.pos.1, double: false, mods }
    }
}
