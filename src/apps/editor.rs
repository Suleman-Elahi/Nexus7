//! Plain text editor.
use super::{Action, App, Cx, Dialog, MenuItem};
use crate::{
    icons::Icon,
    input::{Button, Key, KeyEv, MouseEv, MouseKind},
    ui::{self, Field},
    util,
};
use anyhow::{Context, Result, bail};
use ratatui::{buffer::Buffer, layout::Rect};
use std::{fs, path::PathBuf};

const MAX_FILE: u64 = 16 << 20;
const TAB: usize = 4;

/// Line and character index.
type Pos = (usize, usize);

#[derive(Clone, Default)]
struct Snapshot {
    lines: Vec<String>,
    cursor: Pos,
}

pub struct Editor {
    path: Option<PathBuf>,
    lines: Vec<String>,
    cursor: Pos,
    anchor: Option<Pos>,
    /// Column kept while moving vertically.
    want: usize,
    top: usize,
    left: usize,
    crlf: bool,
    final_newline: bool,
    changed: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// Consecutive typing shares one undo step.
    typing: bool,
    find: Option<Field>,
    last_find: String,
    view: Rect,
    close_after_save: bool,
}

fn byte(s: &str, col: usize) -> usize {
    s.char_indices().nth(col).map_or(s.len(), |(i, _)| i)
}

fn len(s: &str) -> usize {
    s.chars().count()
}

/// Screen column of a character index, with tabs expanded.
fn screen_col(s: &str, col: usize) -> usize {
    s.chars().take(col).fold(0, |x, c| if c == '\t' { (x / TAB + 1) * TAB } else { x + 1 })
}

fn char_col(s: &str, x: usize) -> usize {
    let mut at = 0;
    for (i, c) in s.chars().enumerate() {
        at = if c == '\t' { (at / TAB + 1) * TAB } else { at + 1 };
        if at > x {
            return i;
        }
    }
    len(s)
}

impl Editor {
    pub fn new(path: Option<PathBuf>) -> Result<Editor> {
        let mut text = String::new();
        if let Some(p) = &path
            && let Ok(m) = p.metadata()
        {
            if !m.is_file() {
                bail!("{} is not a regular file", p.display());
            }
            if m.len() > MAX_FILE {
                bail!("The file is larger than {}", util::human(MAX_FILE));
            }
            let bytes = fs::read(p).with_context(|| format!("opening {}", p.display()))?;
            text = String::from_utf8(bytes).ok().context("The file is not UTF-8 text")?;
        }
        let crlf = text.contains("\r\n");
        let final_newline = text.is_empty() || text.ends_with('\n');
        let body = text.strip_suffix('\n').unwrap_or(&text);
        let lines = body.split('\n').map(|l| l.strip_suffix('\r').filter(|_| crlf).unwrap_or(l).to_string()).collect();
        Ok(Editor {
            path,
            lines,
            cursor: (0, 0),
            anchor: None,
            want: 0,
            top: 0,
            left: 0,
            crlf,
            final_newline,
            changed: false,
            undo: vec![],
            redo: vec![],
            typing: false,
            find: None,
            last_find: String::new(),
            view: Rect::default(),
            close_after_save: false,
        })
    }

    fn text(&self) -> String {
        let nl = if self.crlf { "\r\n" } else { "\n" };
        let mut s = self.lines.join(nl);
        if self.final_newline && !s.is_empty() {
            s.push_str(nl);
        }
        s
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot { lines: self.lines.clone(), cursor: self.cursor }
    }

    /// Records an undo step before a change.
    fn begin(&mut self, typing: bool) {
        if !(typing && self.typing) {
            self.undo.push(self.snapshot());
            if self.undo.len() > 200 {
                self.undo.remove(0);
            }
        }
        self.typing = typing;
        self.redo.clear();
        self.changed = true;
    }

    fn restore(&mut self, undo: bool) {
        let now = self.snapshot();
        let (from, to) = if undo { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        if let Some(s) = from.pop() {
            to.push(now);
            (self.lines, self.cursor) = (s.lines, s.cursor);
            self.anchor = None;
            self.typing = false;
            self.changed = true;
        }
    }

    fn selection(&self) -> Option<(Pos, Pos)> {
        self.anchor.filter(|a| *a != self.cursor).map(|a| (a.min(self.cursor), a.max(self.cursor)))
    }

    fn selected_text(&self) -> Option<String> {
        let ((l0, c0), (l1, c1)) = self.selection()?;
        if l0 == l1 {
            let s = &self.lines[l0];
            return Some(s[byte(s, c0)..byte(s, c1)].into());
        }
        let first = &self.lines[l0];
        let last = &self.lines[l1];
        let mut out = vec![&first[byte(first, c0)..]];
        out.extend(self.lines[l0 + 1..l1].iter().map(String::as_str));
        out.push(&last[..byte(last, c1)]);
        Some(out.join("\n"))
    }

    fn remove_range(&mut self, (l0, c0): Pos, (l1, c1): Pos) {
        let tail = self.lines[l1][byte(&self.lines[l1], c1)..].to_string();
        let cut = byte(&self.lines[l0], c0);
        self.lines[l0].truncate(cut);
        self.lines[l0].push_str(&tail);
        self.lines.drain(l0 + 1..=l1);
        self.cursor = (l0, c0);
        self.anchor = None;
    }

    fn insert(&mut self, s: &str, typing: bool) {
        let sel = self.selection();
        self.begin(typing && sel.is_none());
        if let Some((a, b)) = sel {
            self.remove_range(a, b);
        }
        self.anchor = None;
        let s = s.replace("\r\n", "\n");
        let (l, c) = self.cursor;
        let at = byte(&self.lines[l], c);
        let tail = self.lines[l].split_off(at);
        for (i, part) in s.split('\n').enumerate() {
            if i > 0 {
                self.lines.insert(l + i, String::new());
                self.cursor = (l + i, 0);
            }
            self.lines[l + i].push_str(part);
            self.cursor.1 += len(part);
        }
        let end = self.cursor.0;
        self.lines[end].push_str(&tail);
        self.want = self.cursor.1;
    }

    fn word(&self, forward: bool) -> Pos {
        let (mut l, mut c) = self.cursor;
        let chars: Vec<char> = self.lines[l].chars().collect();
        let word = |c: char| c.is_alphanumeric() || c == '_';
        if forward {
            if c >= chars.len() {
                if l + 1 < self.lines.len() {
                    (l, c) = (l + 1, 0);
                }
                return (l, c);
            }
            while c < chars.len() && word(chars[c]) {
                c += 1;
            }
            while c < chars.len() && !word(chars[c]) {
                c += 1;
            }
        } else {
            if c == 0 {
                return if l > 0 { (l - 1, len(&self.lines[l - 1])) } else { (0, 0) };
            }
            while c > 0 && !word(chars[c - 1]) {
                c -= 1;
            }
            while c > 0 && word(chars[c - 1]) {
                c -= 1;
            }
        }
        (l, c)
    }

    fn move_to(&mut self, to: Pos, select: bool) {
        self.typing = false;
        if select {
            self.anchor.get_or_insert(self.cursor);
        } else {
            self.anchor = None;
        }
        self.cursor = to;
    }

    fn vertical(&mut self, d: isize, select: bool) {
        let l = self.cursor.0.saturating_add_signed(d).min(self.lines.len() - 1);
        self.move_to((l, self.want.min(len(&self.lines[l]))), select);
    }

    fn save(&mut self, cx: &mut Cx) {
        let Some(p) = self.path.clone() else {
            return cx.send(Dialog::prompt("Save As", "File to save to:", "~/Untitled.txt", "save-as"));
        };
        // Writing in place keeps permissions, owner and links of the file.
        match fs::write(&p, self.text()) {
            Ok(()) => {
                self.changed = false;
                if self.close_after_save {
                    cx.send(Action::CloseWindow);
                } else {
                    cx.notify(format!("Saved {}", util::tilde(&p)));
                }
            }
            Err(e) => {
                self.close_after_save = false;
                cx.notify(format!("Not saved: {e}"));
            }
        }
    }

    fn find_next(&mut self, cx: &mut Cx) {
        let q = self.last_find.to_lowercase();
        if q.is_empty() {
            return;
        }
        let n = self.lines.len();
        let (l0, c0) = self.cursor;
        for i in 0..=n {
            let l = (l0 + i) % n;
            let low: Vec<char> = self.lines[l].chars().flat_map(|c| c.to_lowercase().next()).collect();
            let needle: Vec<char> = q.chars().collect();
            let from = if i == 0 { c0 } else { 0 };
            let found = (from..low.len().saturating_sub(needle.len() - 1)).find(|&c| low[c..].starts_with(&needle));
            if let Some(c) = found {
                self.anchor = Some((l, c));
                self.cursor = (l, c + needle.len());
                self.want = self.cursor.1;
                return;
            }
        }
        cx.notify(format!("{:?} was not found", self.last_find));
    }

    fn gutter(&self) -> u16 {
        self.lines.len().to_string().len().max(3) as u16 + 2
    }

    fn at(&self, m: &MouseEv) -> Pos {
        let y = m.y.saturating_sub(self.view.y) as usize;
        let l = (self.top + y).min(self.lines.len() - 1);
        let x = m.x.saturating_sub(self.view.x) as usize + self.left;
        (l, char_col(&self.lines[l], x))
    }

    fn follow(&mut self) {
        let h = self.view.height.max(1) as usize;
        ui::scroll_to(&mut self.top, self.cursor.0, h);
        let x = screen_col(&self.lines[self.cursor.0], self.cursor.1);
        ui::scroll_to(&mut self.left, x, self.view.width.max(1) as usize);
    }
}

impl Editor {
    fn menu_at(&self, x: u16, y: u16, cx: &mut Cx) {
        let items = vec![
            MenuItem::cmd("Copy", Icon::File, "copy"),
            MenuItem::cmd("Paste", Icon::Edit, "paste"),
            MenuItem::separator(),
            MenuItem::cmd("Save", Icon::Disk, "save"),
            MenuItem::cmd("Save As…", Icon::Disk, "ask-save-as"),
        ];
        cx.send(Action::Popup { x, y, items });
    }
}

impl App for Editor {
    fn title(&self) -> String {
        let name = self.path.as_ref().map_or_else(|| "Untitled".into(), |p| util::tilde(p));
        format!("{}{name} - Text Editor", if self.changed { "* " } else { "" })
    }
    fn name(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map_or_else(|| "Editor".into(), |n| n.to_string_lossy().into_owned())
    }
    fn icon(&self) -> Icon {
        Icon::Edit
    }
    fn size(&self) -> (u16, u16) {
        (86, 30)
    }
    fn min_size(&self) -> (u16, u16) {
        (40, 10)
    }

    fn render(&mut self, area: Rect, buf: &mut Buffer, cx: &mut Cx) {
        let t = cx.theme;
        let g = self.gutter();
        let text = Rect::new(area.x + g + 1, area.y, area.width - g - 2, area.height - 2);
        if text != self.view {
            self.view = text;
            self.follow();
        }
        ui::vline(buf, area.x + g, area.y, text.height, t.border());
        let sel = self.selection();
        for row in 0..text.height {
            let l = self.top + row as usize;
            let Some(line) = self.lines.get(l) else { break };
            let y = text.y + row;
            let num = format!("{:>w$}", l + 1, w = g as usize - 1);
            ui::text(buf, area.x, y, &num, g, if l == self.cursor.0 { t.label() } else { t.dimmed() });
            let mut x = 0;
            for (c, ch) in line.chars().enumerate() {
                let next = if ch == '\t' { (x / TAB + 1) * TAB } else { x + 1 };
                let on = sel.is_some_and(|(a, b)| (a..b).contains(&(l, c)));
                for sx in x..next {
                    if sx >= self.left && sx - self.left < text.width as usize {
                        let shown = if ch == '\t' || ch.is_control() { ' ' } else { ch };
                        let style = if on { t.selected() } else { t.base() };
                        ui::text(buf, text.x + (sx - self.left) as u16, y, &shown.to_string(), 1, style);
                    }
                }
                x = next;
                if x > self.left + text.width as usize {
                    break;
                }
            }
        }
        let (l, c) = self.cursor;
        let x = screen_col(&self.lines[l], c);
        if cx.focused && self.find.is_none() && l >= self.top && l - self.top < text.height as usize && x >= self.left {
            let at = (text.x + (x - self.left) as u16, text.y + (l - self.top) as u16);
            if at.0 < area.right()
                && let Some(cell) = buf.cell_mut(at)
            {
                cell.set_fg(t.surface.into()).set_bg(t.text.into());
            }
        }
        ui::scrollbar(buf, area.right() - 1, text.y, text.height, self.top, self.lines.len(), t);
        let y = area.bottom() - 1;
        ui::hline(buf, area.x, y - 1, area.width, t.border());
        ui::text(buf, area.x + g, y - 1, "┴", 1, t.border());
        if let Some(f) = &self.find {
            ui::text(buf, area.x + 1, y, "Find:", 6, t.label());
            f.draw(buf, area.x + 7, y, area.width - 8, cx.focused, t);
            return;
        }
        ui::text(buf, area.x + 1, y, "^S Save  ^F Find  ^Z Undo", area.width / 2 + 6, t.dimmed());
        let s = format!("Ln {}, Col {}  {}", l + 1, c + 1, if self.crlf { "CRLF" } else { "LF" });
        ui::text(buf, area.right() - s.len() as u16 - 1, y, &s, 40, t.base());
    }

    fn key(&mut self, k: &KeyEv, cx: &mut Cx) {
        if let Some(f) = &mut self.find {
            match k.key {
                Key::Esc => self.find = None,
                Key::Enter => {
                    self.last_find = f.value();
                    self.find = None;
                    self.find_next(cx);
                    self.follow();
                }
                _ => {
                    f.key(k);
                }
            }
            return;
        }
        let (shift, ctrl) = (k.mods.shift, k.mods.ctrl);
        let (l, c) = self.cursor;
        let page = self.view.height.saturating_sub(1).max(1) as isize;
        let mut keep = false;
        match k.key {
            Key::Up => {
                self.vertical(-1, shift);
                keep = true;
            }
            Key::Down => {
                self.vertical(1, shift);
                keep = true;
            }
            Key::PageUp => {
                self.vertical(-page, shift);
                keep = true;
            }
            Key::PageDown => {
                self.vertical(page, shift);
                keep = true;
            }
            Key::Left if ctrl => self.move_to(self.word(false), shift),
            Key::Right if ctrl => self.move_to(self.word(true), shift),
            Key::Left if self.selection().is_some() && !shift => {
                let a = self.selection().map_or(self.cursor, |s| s.0);
                self.move_to(a, false);
            }
            Key::Right if self.selection().is_some() && !shift => {
                let b = self.selection().map_or(self.cursor, |s| s.1);
                self.move_to(b, false);
            }
            Key::Left if c > 0 => self.move_to((l, c - 1), shift),
            Key::Left if l > 0 => self.move_to((l - 1, len(&self.lines[l - 1])), shift),
            Key::Right if c < len(&self.lines[l]) => self.move_to((l, c + 1), shift),
            Key::Right if l + 1 < self.lines.len() => self.move_to((l + 1, 0), shift),
            Key::Home if ctrl => self.move_to((0, 0), shift),
            Key::End if ctrl => {
                let last = self.lines.len() - 1;
                self.move_to((last, len(&self.lines[last])), shift);
            }
            Key::Home => {
                let indent = self.lines[l].chars().take_while(|c| c.is_whitespace()).count();
                self.move_to((l, if c == indent { 0 } else { indent }), shift);
            }
            Key::End => self.move_to((l, len(&self.lines[l])), shift),
            Key::Enter => {
                let indent: String = self.lines[l].chars().take(c).take_while(|c| *c == ' ' || *c == '\t').collect();
                self.insert(&format!("\n{indent}"), false);
            }
            Key::Tab => self.insert("\t", true),
            Key::Backspace | Key::Delete => {
                let range = self.selection().or_else(|| {
                    let other = match (k.key, ctrl) {
                        (Key::Backspace, true) => self.word(false),
                        (Key::Delete, true) => self.word(true),
                        (Key::Backspace, _) if c > 0 => (l, c - 1),
                        (Key::Backspace, _) if l > 0 => (l - 1, len(&self.lines[l - 1])),
                        (Key::Delete, _) if c < len(&self.lines[l]) => (l, c + 1),
                        (Key::Delete, _) if l + 1 < self.lines.len() => (l + 1, 0),
                        _ => return None,
                    };
                    (other != self.cursor).then(|| (other.min(self.cursor), other.max(self.cursor)))
                });
                if let Some((a, b)) = range {
                    self.begin(false);
                    self.remove_range(a, b);
                }
            }
            Key::F(3) => self.find_next(cx),
            _ if k.ctrl('s') => self.save(cx),
            Key::Char('S') if ctrl => self.command("ask-save-as", "", cx),
            _ if k.ctrl('z') => self.restore(true),
            _ if k.ctrl('y') => self.restore(false),
            _ if k.ctrl('f') => {
                let mut f = Field::new(&self.last_find);
                f.all_selected = true;
                self.find = Some(f);
            }
            _ if k.ctrl('g') => self.find_next(cx),
            _ if k.ctrl('a') => {
                let last = self.lines.len() - 1;
                self.anchor = Some((0, 0));
                self.cursor = (last, len(&self.lines[last]));
            }
            _ if k.ctrl('c') || k.ctrl('x') => {
                if let Some(s) = self.selected_text() {
                    cx.set_clipboard(s);
                    if k.ctrl('x')
                        && let Some((a, b)) = self.selection()
                    {
                        self.begin(false);
                        self.remove_range(a, b);
                    }
                }
            }
            _ if k.ctrl('v') => {
                let s = cx.clipboard.clone();
                self.insert(&s, false);
            }
            _ => match k.text() {
                Some(ch) => self.insert(ch.encode_utf8(&mut [0; 4]), true),
                None => return,
            },
        }
        if !keep {
            self.want = self.cursor.1;
        }
        self.follow();
    }

    fn mouse(&mut self, m: &MouseEv, _area: Rect, cx: &mut Cx) {
        match m.kind {
            MouseKind::Down(Button::Left) if ui::hit(self.view, m.x, m.y) || m.x < self.view.x => {
                let p = self.at(m);
                self.move_to(p, m.mods.shift);
                if m.double {
                    self.cursor.1 = (self.cursor.1 + 1).min(len(&self.lines[p.0]));
                    let start = self.word(false);
                    self.cursor = start;
                    let line: Vec<char> = self.lines[start.0].chars().collect();
                    let end = (start.1..line.len()).find(|&i| !(line[i].is_alphanumeric() || line[i] == '_'));
                    self.anchor = Some(start);
                    self.cursor = (start.0, end.unwrap_or(line.len()));
                }
                self.want = self.cursor.1;
            }
            MouseKind::Drag(Button::Left) => {
                if m.y < self.view.y {
                    self.top = self.top.saturating_sub(1);
                } else if m.y >= self.view.bottom() && self.top + 1 < self.lines.len() {
                    self.top += 1;
                }
                let p = self.at(m);
                self.move_to(p, true);
            }
            MouseKind::Wheel(n) => {
                self.top = self.top.saturating_add_signed(n as isize * 3).min(self.lines.len().saturating_sub(1));
            }
            MouseKind::Down(Button::Right) => self.menu_at(m.x, m.y, cx),
            _ => {}
        }
    }

    fn context_menu(&mut self, _area: Rect, cx: &mut Cx) {
        let (l, c) = self.cursor;
        let x = screen_col(&self.lines[l], c).saturating_sub(self.left) as u16;
        let y = l.saturating_sub(self.top) as u16;
        self.menu_at(self.view.x + x, self.view.y + y + 1, cx);
    }

    fn paste(&mut self, s: &str, _cx: &mut Cx) {
        match &mut self.find {
            Some(f) => f.insert(s),
            None => self.insert(s, false),
        }
        self.follow();
    }

    fn command(&mut self, cmd: &str, value: &str, cx: &mut Cx) {
        match cmd {
            "copy" => {
                if let Some(s) = self.selected_text() {
                    cx.set_clipboard(s);
                }
            }
            "paste" => {
                let s = cx.clipboard.clone();
                self.paste(&s, cx);
            }
            "save" => self.save(cx),
            "save-close" => {
                self.close_after_save = true;
                self.save(cx);
            }
            "ask-save-as" => {
                let now = self.path.as_ref().map_or_else(|| "~/Untitled.txt".into(), |p| util::tilde(p));
                cx.send(Dialog::prompt("Save As", "File to save to:", &now, "save-as"));
            }
            "save-as" | "replace" => {
                let p = util::expand(value.trim());
                let p = if p.is_absolute() { p } else { crate::config::home().join(p) };
                if value.trim().is_empty() || p.is_dir() {
                    return cx.notify("That is not a file name");
                }
                if cmd == "save-as" && p.exists() && self.path.as_ref() != Some(&p) {
                    let ask = format!("{} already exists. Replace it?", util::tilde(&p));
                    let go = Action::App("replace".into(), value.into());
                    return cx.send(Dialog::confirm("Save As", &ask, "Replace", go));
                }
                let old = self.path.replace(p);
                self.save(cx);
                if self.changed {
                    self.path = old;
                }
            }
            _ => {}
        }
    }

    fn close(&mut self, cx: &mut Cx) -> bool {
        if !self.changed {
            return true;
        }
        self.close_after_save = false;
        cx.send(Action::Dialog(Dialog {
            title: "Unsaved Changes".into(),
            text: format!("Save the changes to {}?", self.name()),
            input: None,
            buttons: vec![
                ("Save".into(), Action::App("save-close".into(), String::new())),
                ("Discard".into(), Action::CloseWindow),
                ("Cancel".into(), Action::None),
            ],
        }));
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_undo_and_selection() {
        let mut e = Editor::new(None).unwrap();
        for c in ["a", "b", "é"] {
            e.insert(c, true);
        }
        e.insert("\nx\ny", false);
        assert_eq!(e.lines, ["abé", "x", "y"]);
        e.anchor = Some((0, 1));
        assert_eq!(e.selected_text().unwrap(), "bé\nx\ny");
        e.insert("Z", true);
        assert_eq!(e.text(), "aZ\n");
        e.restore(true);
        e.restore(true);
        assert_eq!(e.lines, ["abé"]);
        e.restore(true);
        assert_eq!(e.lines, [""]);
        e.restore(false);
        assert_eq!(e.lines, ["abé"]);
    }

    #[test]
    fn keeps_line_endings() {
        let p = std::env::temp_dir().join(format!("nexus7-edit-{}", std::process::id()));
        for text in ["a\r\nb\r\n", "a\nb", "a\n\n", "", "\n\n"] {
            fs::write(&p, text).unwrap();
            assert_eq!(Editor::new(Some(p.clone())).unwrap().text(), text);
        }
        fs::remove_file(p).unwrap();
    }

    #[test]
    fn tabs_map_between_columns() {
        assert_eq!(screen_col("a\tb", 2), 4);
        assert_eq!(char_col("a\tb", 4), 2);
        assert_eq!(char_col("a\tb", 2), 1);
    }
}
