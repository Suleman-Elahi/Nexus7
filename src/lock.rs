//! The lock screen. While it is up the desktop draws nothing else and passes no input on.
use crate::{
    auth,
    backend::Waker,
    config,
    input::{Key, KeyEv},
    theme::Theme,
    ui, util,
};
use ratatui::{buffer::Buffer, layout::Rect, style::Style};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver},
    time::Instant,
};

/// Exists while the screen is locked, so that a restarted desktop comes back locked. The
/// session script looks for the same file.
fn marker() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map_or_else(config::state_dir, PathBuf::from).join("nexus7-locked")
}

pub fn was_locked() -> bool {
    marker().exists()
}

pub struct Lock {
    user: String,
    password: String,
    attempts: u32,
    checking: Option<Receiver<bool>>,
    since: Instant,
}

impl Lock {
    pub fn new() -> Lock {
        let _ = std::fs::write(marker(), "");
        Lock { user: auth::user(), password: String::new(), attempts: 0, checking: None, since: Instant::now() }
    }

    fn wipe(&mut self) {
        // Overwritten before release so that the password does not linger in memory.
        let mut bytes = std::mem::take(&mut self.password).into_bytes();
        bytes.fill(0);
        std::hint::black_box(&bytes);
        self.password = String::with_capacity(256);
    }

    pub fn key(&mut self, k: &KeyEv, waker: &Waker) {
        if self.checking.is_some() {
            return;
        }
        match k.key {
            Key::Enter if !self.password.is_empty() => {
                let (tx, rx) = mpsc::channel();
                let (user, password, waker) = (self.user.clone(), self.password.clone(), waker.clone());
                std::thread::spawn(move || {
                    let _ = tx.send(auth::verify(&user, &password));
                    crate::request_redraw(&waker);
                });
                self.wipe();
                self.checking = Some(rx);
            }
            Key::Esc => self.wipe(),
            Key::Char('u') if k.mods.ctrl => self.wipe(),
            Key::Backspace => {
                self.password.pop();
            }
            _ => {
                if let Some(c) = k.text()
                    && self.password.len() < 200
                {
                    self.password.push(c);
                }
            }
        }
    }

    /// Returns whether the password was accepted.
    pub fn poll(&mut self) -> bool {
        match self.checking.as_ref().map(Receiver::try_recv) {
            Some(Ok(true)) => {
                let _ = std::fs::remove_file(marker());
                true
            }
            Some(Ok(false) | Err(mpsc::TryRecvError::Disconnected)) => {
                self.checking = None;
                self.attempts += 1;
                false
            }
            _ => false,
        }
    }

    pub fn render(&self, area: Rect, buf: &mut Buffer, t: &Theme, h24: bool, layout: Option<&str>) {
        ui::fill(buf, area, t.base());
        self.rain(area, buf, t);
        let (w, h) = (46.min(area.width), 17.min(area.height));
        let r = Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h);
        ui::panel(buf, r, t.border(), t.base());

        let now = util::local_time(util::now());
        let hour = if h24 { now.tm_hour } else { (now.tm_hour + 11) % 12 + 1 };
        big_text(buf, r, r.y + 2, &format!("{hour:02}:{:02}", now.tm_min), t.title());
        ui::centered(buf, r, r.y + 8, &util::date(), t.dimmed());
        ui::centered(buf, r, r.y + 9, "NEXUS-7 // LOCKED", t.title());
        ui::centered(buf, r, r.y + 11, &format!("user: {}", self.user), t.base());
        let stars = "*".repeat(self.password.chars().count().min(24));
        let cursor = if self.since.elapsed().as_millis() / 500 % 2 == 0 { "█" } else { " " };
        ui::centered(buf, r, r.y + 12, &format!("passphrase: {stars}{cursor}"), t.base());
        let (message, style) = if self.checking.is_some() {
            ("> VERIFYING…".to_string(), t.base())
        } else if self.attempts > 0 {
            (format!("> ACCESS DENIED (attempt {})", self.attempts), t.title())
        } else {
            ("> type your password and press Enter".to_string(), t.dimmed())
        };
        ui::centered(buf, r, r.y + 14, &message, style);
        // A password typed with the wrong layout is refused without saying why.
        if let Some(layout) = layout {
            ui::centered(buf, r, r.y + 15, &format!("layout: {layout}  (Super+Space)"), t.dimmed());
        }
    }

    /// Falling characters in every third column.
    fn rain(&self, area: Rect, buf: &mut Buffer, t: &Theme) {
        const GLYPHS: &[u8] = b"0123456789ABCDEF<>[]{}/\\|=+*#$%&";
        let step = self.since.elapsed().as_millis() as u64 / 140;
        let faint = Style::new().fg(t.surface.mix(t.accent, 0.22).into()).bg(t.surface.into());
        let head = Style::new().fg(t.surface.mix(t.accent, 0.65).into()).bg(t.surface.into());
        let scramble = |n: u64| n.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32;
        for x in (area.x + 1..area.right()).step_by(3) {
            let seed = scramble(x as u64 + 1);
            let tail = 6 + seed % 12;
            let cycle = area.height as u64 + tail + seed % 23;
            let front = (step / (1 + seed % 3) + seed) % cycle;
            for y in 0..area.height {
                let behind = front.wrapping_sub(y as u64);
                if behind < tail {
                    let pick = scramble((x as u64) << 24 | (y as u64) << 8 | (step / 12 % 7));
                    let glyph = GLYPHS[pick as usize % GLYPHS.len()] as char;
                    let style = if behind == 0 { head } else { faint };
                    ui::text(buf, x, area.y + y, glyph.encode_utf8(&mut [0; 4]), 1, style);
                }
            }
        }
    }
}

/// Digits and colons drawn five rows high from blocks.
fn big_text(buf: &mut Buffer, within: Rect, y: u16, s: &str, style: Style) {
    const DIGITS: [[u8; 5]; 10] = [
        [7, 5, 5, 5, 7],
        [2, 6, 2, 2, 7],
        [7, 1, 7, 4, 7],
        [7, 1, 7, 1, 7],
        [5, 5, 7, 1, 1],
        [7, 4, 7, 1, 7],
        [7, 4, 7, 5, 7],
        [7, 1, 1, 1, 1],
        [7, 5, 7, 5, 7],
        [7, 5, 7, 1, 7],
    ];
    // Each dot is two columns wide; digits are separated by two blank columns.
    let width: u16 = s.chars().map(|c| if c == ':' { 4 } else { 8 }).sum::<u16>().saturating_sub(2);
    let mut x = within.x + within.width.saturating_sub(width) / 2;
    for c in s.chars() {
        match c.to_digit(10) {
            Some(d) => {
                for (row, bits) in DIGITS[d as usize].iter().enumerate() {
                    for col in 0..3 {
                        if bits & (4 >> col) != 0 {
                            ui::text(buf, x + col * 2, y + row as u16, "██", 2, style);
                        }
                    }
                }
                x += 8;
            }
            None => {
                for row in [1, 3] {
                    ui::text(buf, x, y + row, "██", 2, style);
                }
                x += 4;
            }
        }
    }
}
