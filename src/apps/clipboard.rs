//! Clipboard history: pick an earlier copy to make it current again.
use super::{Action, App, Cx};
use crate::{
    history,
    icons::Icon,
    input::{Button, Key, KeyEv, MouseEv, MouseKind},
    ui::{self, Field, Hits},
};
use ratatui::{buffer::Buffer, layout::Rect};

#[derive(Clone)]
enum Spot {
    Entry(usize),
    Remove(usize),
    Clear,
}

#[derive(Default)]
pub struct Clipboard {
    search: Field,
    cursor: usize,
    top: usize,
    hits: Hits<Spot>,
}

impl Clipboard {
    fn shown(&self) -> Vec<String> {
        let q = self.search.value().to_lowercase();
        history::entries().into_iter().filter(|e| q.is_empty() || e.to_lowercase().contains(&q)).collect()
    }

    fn pick(&self, i: usize, cx: &mut Cx) {
        if let Some(text) = self.shown().into_iter().nth(i) {
            cx.set_clipboard(text);
            cx.send(Action::CloseWindow);
        }
    }

    fn remove(&self, i: usize) {
        if let Some(text) = self.shown().get(i) {
            history::remove(text);
        }
    }
}

impl App for Clipboard {
    fn title(&self) -> String {
        "Clipboard History".into()
    }
    fn name(&self) -> String {
        "Clipboard".into()
    }
    fn icon(&self) -> Icon {
        Icon::Clipboard
    }
    fn size(&self) -> (u16, u16) {
        (64, 20)
    }
    fn min_size(&self) -> (u16, u16) {
        (36, 10)
    }

    fn render(&mut self, area: Rect, buf: &mut Buffer, cx: &mut Cx) {
        let t = cx.theme;
        self.hits.clear();
        ui::text(buf, area.x + 1, area.y, "Find: ", 6, t.label());
        self.search.draw(buf, area.x + 7, area.y, area.width.saturating_sub(8), cx.focused, t);
        ui::hline(buf, area.x, area.y + 1, area.width, t.border());

        let shown = self.shown();
        self.cursor = self.cursor.min(shown.len().saturating_sub(1));
        let list = Rect::new(area.x, area.y + 2, area.width, area.height.saturating_sub(4));
        ui::scroll_to(&mut self.top, self.cursor, list.height as usize);
        self.top = self.top.min(shown.len().saturating_sub(list.height as usize));
        if shown.is_empty() {
            let message = if self.search.is_empty() { "Nothing has been copied yet" } else { "Nothing found" };
            ui::centered(buf, list, list.y + list.height / 3, message, t.dimmed());
        }
        for (i, text) in shown.iter().enumerate().skip(self.top).take(list.height as usize) {
            let y = list.y + (i - self.top) as u16;
            let style = if i == self.cursor { t.selected() } else { t.base() };
            let row = Rect::new(list.x, y, list.width.saturating_sub(1), 1);
            ui::fill(buf, row, style);
            let lines = text.lines().count();
            let note = if lines > 1 { format!(" ({lines} lines)") } else { String::new() };
            let room = (row.width as usize).saturating_sub(note.len() + 6);
            let start: String = text.chars().take(1000).collect();
            let preview = start.split_whitespace().collect::<Vec<_>>().join(" ");
            ui::text(buf, row.x + 1, y, &ui::clip(&preview, room), room as u16, style);
            ui::text(buf, row.right().saturating_sub(note.len() as u16 + 4), y, &note, note.len() as u16, style);
            ui::icon(buf, row.right() - 3, y, Icon::WinClose, style);
            self.hits.add(row, Spot::Entry(i));
            self.hits.add(Rect::new(row.right() - 4, y, 4, 1), Spot::Remove(i));
        }
        ui::scrollbar(buf, area.right() - 1, list.y, list.height, self.top, shown.len(), t);

        let foot = area.bottom() - 1;
        ui::hline(buf, area.x, foot - 1, area.width, t.border());
        ui::text(buf, area.x + 1, foot, "Enter: use  Del: remove  Shift+Del: all", area.width.saturating_sub(14), t.dimmed());
        let clear = "[ Clear all ]";
        let x = area.right().saturating_sub(clear.len() as u16 + 1);
        ui::text(buf, x, foot, clear, clear.len() as u16, t.soft_selected());
        self.hits.add(Rect::new(x, foot, clear.len() as u16, 1), Spot::Clear);
    }

    fn key(&mut self, k: &KeyEv, cx: &mut Cx) {
        match k.key {
            Key::Up => self.cursor = self.cursor.saturating_sub(1),
            Key::Down => self.cursor = (self.cursor + 1).min(self.shown().len().saturating_sub(1)),
            Key::PageUp => self.cursor = self.cursor.saturating_sub(10),
            Key::PageDown => self.cursor = (self.cursor + 10).min(self.shown().len().saturating_sub(1)),
            Key::Enter => self.pick(self.cursor, cx),
            Key::Delete if k.mods.shift => history::clear(),
            Key::Delete => self.remove(self.cursor),
            Key::Esc if !self.search.is_empty() => self.search = Field::default(),
            Key::Esc => cx.send(Action::CloseWindow),
            _ => {
                if self.search.key(k) {
                    self.cursor = 0;
                }
            }
        }
    }

    fn mouse(&mut self, m: &MouseEv, _area: Rect, cx: &mut Cx) {
        match m.kind {
            MouseKind::Wheel(n) => {
                self.cursor = self.cursor.saturating_add_signed(n as isize * 3).min(self.shown().len().saturating_sub(1));
            }
            MouseKind::Down(Button::Left) => match self.hits.at(m.x, m.y) {
                Some(Spot::Entry(i)) => self.pick(i, cx),
                Some(Spot::Remove(i)) => self.remove(i),
                Some(Spot::Clear) => history::clear(),
                None => {}
            },
            _ => {}
        }
    }

    fn paste(&mut self, s: &str, _cx: &mut Cx) {
        self.search.insert(s);
    }
}
