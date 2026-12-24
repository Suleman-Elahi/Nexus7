//! Drawing helpers and small widgets shared by the desktop and its programs.
use crate::{
    icons::Icon,
    input::{Key, KeyEv},
    theme::Theme,
    tiles,
};
use ratatui::{buffer::Buffer, layout::Rect, style::Style};

pub fn text(buf: &mut Buffer, x: u16, y: u16, s: &str, max: u16, style: Style) -> u16 {
    if y >= buf.area.bottom() || x >= buf.area.right() {
        return x;
    }
    buf.set_stringn(x, y, s, max as usize, style).0
}

pub fn centered(buf: &mut Buffer, area: Rect, y: u16, s: &str, style: Style) {
    let s = clip(s, area.width as usize);
    let w = s.chars().count() as u16;
    text(buf, area.x + (area.width - w) / 2, y, &s, area.width, style);
}

/// Shortens `s` to `n` characters, marking the cut.
pub fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.into();
    }
    let mut out: String = s.chars().take(n.saturating_sub(1)).collect();
    if n > 0 {
        out.push('…');
    }
    out
}

pub fn fill(buf: &mut Buffer, area: Rect, style: Style) {
    let area = area.intersection(buf.area);
    for pos in area.positions() {
        let c = &mut buf[pos];
        c.reset();
        c.set_style(style);
    }
}

pub fn hline(buf: &mut Buffer, x: u16, y: u16, w: u16, style: Style) {
    for x in x..x + w {
        if let Some(c) = buf.cell_mut((x, y)) {
            c.set_char('─').set_style(style);
        }
    }
}

pub fn vline(buf: &mut Buffer, x: u16, y: u16, h: u16, style: Style) {
    for y in y..y + h {
        if let Some(c) = buf.cell_mut((x, y)) {
            c.set_char('│').set_style(style);
        }
    }
}

pub fn frame(buf: &mut Buffer, r: Rect, style: Style) {
    if r.width < 2 || r.height < 2 {
        return;
    }
    hline(buf, r.x, r.y, r.width, style);
    hline(buf, r.x, r.bottom() - 1, r.width, style);
    vline(buf, r.x, r.y, r.height, style);
    vline(buf, r.right() - 1, r.y, r.height, style);
    for (x, y, c) in [
        (r.x, r.y, '┌'),
        (r.right() - 1, r.y, '┐'),
        (r.x, r.bottom() - 1, '└'),
        (r.right() - 1, r.bottom() - 1, '┘'),
    ] {
        if let Some(cell) = buf.cell_mut((x, y)) {
            cell.set_char(c);
        }
    }
}

/// Frame with a filled inside.
pub fn panel(buf: &mut Buffer, r: Rect, border: Style, inside: Style) {
    fill(buf, r, inside);
    frame(buf, r, border);
}

/// Divider across a frame, joined to its sides.
pub fn divider(buf: &mut Buffer, r: Rect, y: u16, style: Style) {
    hline(buf, r.x, y, r.width, style);
    if let Some(c) = buf.cell_mut((r.x, y)) {
        c.set_char('├');
    }
    if let Some(c) = buf.cell_mut((r.right().saturating_sub(1), y)) {
        c.set_char('┤');
    }
}

/// Connects line art drawn inside `r` to its frame.
pub fn join_frame(buf: &mut Buffer, r: Rect, top: u16) {
    let get = |b: &Buffer, x, y| b.cell((x, y)).and_then(|c| c.symbol().chars().next()).unwrap_or(' ');
    let set = |b: &mut Buffer, x, y, from: char, to: char| {
        if get(b, x, y) == from
            && let Some(c) = b.cell_mut((x, y))
        {
            c.set_char(to);
        }
    };
    for x in r.x + 1..r.right() - 1 {
        if get(buf, x, top + 1) == '│' {
            set(buf, x, top, '─', '┬');
        }
        if get(buf, x, r.bottom() - 2) == '│' {
            set(buf, x, r.bottom() - 1, '─', '┴');
        }
    }
    for y in top + 1..r.bottom() - 1 {
        if get(buf, r.x + 1, y) == '─' {
            set(buf, r.x, y, '│', '├');
        }
        if get(buf, r.right() - 2, y) == '─' {
            set(buf, r.right() - 1, y, '│', '┤');
        }
    }
}

pub fn icon(buf: &mut Buffer, x: u16, y: u16, i: Icon, style: Style) {
    tiles::draw_icon(buf, Rect::new(x, y, 2, 1), i, style);
}

/// Horizontal gauge; `v` in 0..1.
pub fn gauge(buf: &mut Buffer, x: u16, y: u16, w: u16, v: f32, t: &Theme) {
    let eighths = (v.clamp(0.0, 1.0) * w as f32 * 8.0).round() as u16;
    let style = Style::new().fg(t.accent.into()).bg(t.surface.mix(t.accent, 0.14).into());
    for i in 0..w {
        let c = match eighths.saturating_sub(i * 8).min(8) {
            0 => ' ',
            n => char::from_u32(0x2590 - n as u32).unwrap_or('█'),
        };
        text(buf, x + i, y, &c.to_string(), 1, style);
    }
}

/// `[ Label ]` style push button occupying three rows; returns its area.
pub fn button(buf: &mut Buffer, x: u16, y: u16, label: &str, primary: bool, t: &Theme) -> Rect {
    let w = label.chars().count() as u16 + 6;
    let r = Rect::new(x, y, w, 3);
    let inside = if primary { t.selected() } else { t.base() };
    panel(buf, r, t.border(), t.base());
    fill(buf, Rect::new(x + 1, y + 1, w - 2, 1), inside);
    centered(buf, r, y + 1, label, inside);
    r
}

pub fn scrollbar(buf: &mut Buffer, x: u16, y: u16, h: u16, top: usize, total: usize, t: &Theme) {
    if total <= h as usize || h == 0 {
        return;
    }
    let size = (h as usize * h as usize / total).max(1);
    let pos = top * (h as usize - size) / (total - h as usize).max(1);
    for i in 0..h {
        let on = (pos..pos + size).contains(&(i as usize));
        text(buf, x, y + i, if on { "█" } else { "│" }, 1, if on { t.border() } else { t.dimmed() });
    }
}

/// Keeps `cursor` inside a view of `h` rows starting at `top`.
pub fn scroll_to(top: &mut usize, cursor: usize, h: usize) {
    if cursor < *top {
        *top = cursor;
    } else if h > 0 && cursor >= *top + h {
        *top = cursor + 1 - h;
    }
}

/// Moves `v` by `d`, staying inside `0..len`.
pub fn step(v: &mut usize, d: isize, len: usize) {
    *v = v.saturating_add_signed(d).min(len.saturating_sub(1));
}

pub fn hit(r: Rect, x: u16, y: u16) -> bool {
    r.contains((x, y).into())
}

/// Clickable areas collected while drawing.
pub struct Hits<T>(Vec<(Rect, T)>);

impl<T> Default for Hits<T> {
    fn default() -> Self {
        Hits(vec![])
    }
}

impl<T: Clone> Hits<T> {
    pub fn clear(&mut self) {
        self.0.clear();
    }
    pub fn add(&mut self, r: Rect, v: T) {
        self.0.push((r, v));
    }
    pub fn items(&self) -> &[(Rect, T)] {
        &self.0
    }
    pub fn find(&self, f: impl Fn(&T) -> bool) -> Option<Rect> {
        self.0.iter().find(|(_, v)| f(v)).map(|(r, _)| *r)
    }
    /// Topmost (last added) area under the pointer.
    pub fn at(&self, x: u16, y: u16) -> Option<T> {
        self.0.iter().rev().find(|(r, _)| hit(*r, x, y)).map(|(_, v)| v.clone())
    }
}

/// Single-line text input.
#[derive(Clone, Debug, Default)]
pub struct Field {
    chars: Vec<char>,
    cursor: usize,
    /// Everything is replaced by the next typed character.
    pub all_selected: bool,
}

impl Field {
    pub fn new(s: &str) -> Field {
        let chars: Vec<char> = s.chars().collect();
        Field { cursor: chars.len(), chars, all_selected: false }
    }
    pub fn value(&self) -> String {
        self.chars.iter().collect()
    }
    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }
    pub fn insert(&mut self, s: &str) {
        if std::mem::take(&mut self.all_selected) {
            *self = Field::default();
        }
        for c in s.chars().filter(|c| !c.is_control()) {
            self.chars.insert(self.cursor, c);
            self.cursor += 1;
        }
    }
    /// Returns whether the key was used.
    pub fn key(&mut self, k: &KeyEv) -> bool {
        if let Some(c) = k.text() {
            self.insert(c.encode_utf8(&mut [0; 4]));
            return true;
        }
        if self.all_selected && matches!(k.key, Key::Backspace | Key::Delete) {
            *self = Field::default();
            return true;
        }
        self.all_selected = false;
        match k.key {
            Key::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                self.chars.remove(self.cursor);
            }
            Key::Delete if self.cursor < self.chars.len() => {
                self.chars.remove(self.cursor);
            }
            Key::Backspace | Key::Delete => {}
            Key::Left => self.cursor = self.cursor.saturating_sub(1),
            Key::Right => self.cursor = (self.cursor + 1).min(self.chars.len()),
            Key::Home => self.cursor = 0,
            Key::End => self.cursor = self.chars.len(),
            Key::Char('u') if k.mods.ctrl => *self = Field::default(),
            Key::Char('a') if k.mods.ctrl => self.all_selected = true,
            _ => return false,
        }
        true
    }
    pub fn draw(&self, buf: &mut Buffer, x: u16, y: u16, w: u16, active: bool, t: &Theme) {
        let style = if self.all_selected && active { t.selected() } else { t.base() };
        let start = (self.cursor + 1).saturating_sub(w as usize);
        let shown: String = self.chars[start..].iter().take(w as usize).collect();
        fill(buf, Rect::new(x, y, w, 1), t.base());
        text(buf, x, y, &shown, w, style);
        if active && let Some(c) = buf.cell_mut((x + (self.cursor - start) as u16, y)) {
            c.set_fg(t.background.into()).set_bg(t.text.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_edits_at_the_cursor() {
        let mut f = Field::new("ac");
        f.key(&KeyEv::plain(Key::Left));
        f.key(&KeyEv::plain(Key::Char('b')));
        assert_eq!(f.value(), "abc");
        f.all_selected = true;
        f.insert("x\ny");
        assert_eq!(f.value(), "xy");
    }

    #[test]
    fn lines_join_the_frame() {
        let mut b = Buffer::empty(Rect::new(0, 0, 7, 5));
        let r = b.area;
        frame(&mut b, r, Style::new());
        vline(&mut b, 3, 1, 3, Style::new());
        hline(&mut b, 1, 2, 2, Style::new());
        join_frame(&mut b, r, 0);
        assert_eq!(b[(3, 0)].symbol(), "┬");
        assert_eq!(b[(3, 4)].symbol(), "┴");
        assert_eq!(b[(0, 2)].symbol(), "├");
    }
}
