//! Scrollable read-only lists: the keyboard shortcuts and past notifications.
use super::{Action, App, Cx};
use crate::{
    desktop::wrap_text,
    icons::Icon,
    input::{Key, KeyEv, MouseEv, MouseKind},
    notices, ui, util,
};
use ratatui::{buffer::Buffer, layout::Rect};

/// Heading, or keys and what they do.
const SHORTCUTS: &[(&str, &str)] = &[
    ("Desktop", ""),
    ("Super, Ctrl+Esc, Alt+F1", "Menu; type to search"),
    ("Super+H", "This list"),
    ("Super+T / E / B", "Terminal / files / browser"),
    ("Super+R, Alt+F2", "Run a program"),
    ("Super+M / I", "System monitor / settings"),
    ("Super+V", "Clipboard history"),
    ("Super+N", "Notifications"),
    ("Super+L", "Lock the screen"),
    ("Super+Space", "Switch keyboard layout"),
    ("PrintScreen", "Screenshot"),
    ("Windows", ""),
    ("Alt+Tab", "Next window"),
    ("Alt+Space", "Window menu: roll up, send to back, move"),
    ("Super+arrows", "Maximize, minimize, half screen"),
    ("Alt+F4 / Alt+F10", "Close / maximize"),
    ("Super+D", "Show the desktop, then arrows and Enter"),
    ("Super+1…4", "Switch workspace"),
    ("Super+Ctrl+1…4", "Move the window to a workspace"),
    ("Ctrl+Alt+←/→", "Previous / next workspace"),
    ("Menus and taskbar", ""),
    ("Menu key, Shift+F10", "Right-click menu"),
    ("Super+P", "Use the taskbar and tray with the keys"),
    ("Esc", "Close a menu, dialog or warning"),
    ("In graphical programs", ""),
    ("Super+Esc", "Back to the desktop"),
    ("Super+L / V", "Lock / clipboard history"),
    ("Files", ""),
    ("Space / Ctrl+A", "Mark one / all"),
    ("Ctrl+C / X / V", "Copy / cut / paste"),
    ("F2 / Delete / F5", "Rename / trash / reload"),
    ("Backspace", "Parent folder"),
    ("Ctrl+L / Ctrl+F", "Type a path / search"),
    ("Ctrl+H", "Show hidden files"),
    ("Terminal", ""),
    ("Ctrl+Shift+C / V", "Copy / paste"),
];

pub enum Page {
    Shortcuts,
    Notices,
}

pub struct Info {
    page: Page,
    top: usize,
}

impl Info {
    pub fn new(page: Page) -> Info {
        Info { page, top: 0 }
    }
}

impl App for Info {
    fn title(&self) -> String {
        match self.page {
            Page::Shortcuts => "Keyboard Shortcuts".into(),
            Page::Notices => "Notifications".into(),
        }
    }
    fn name(&self) -> String {
        match self.page {
            Page::Shortcuts => "Shortcuts".into(),
            Page::Notices => "Notifications".into(),
        }
    }
    fn icon(&self) -> Icon {
        match self.page {
            Page::Shortcuts => Icon::Keyboard,
            Page::Notices => Icon::Bell,
        }
    }
    fn size(&self) -> (u16, u16) {
        (70, 24)
    }
    fn min_size(&self) -> (u16, u16) {
        (36, 10)
    }

    fn render(&mut self, area: Rect, buf: &mut Buffer, cx: &mut Cx) {
        let t = cx.theme;
        let width = area.width.saturating_sub(3) as usize;
        let mut lines = Vec::new();
        match self.page {
            Page::Shortcuts => {
                for (keys, what) in SHORTCUTS {
                    if what.is_empty() {
                        lines.push((keys.to_string(), t.title()));
                    } else {
                        lines.push((format!("  {keys:<25}{what}"), t.base()));
                    }
                }
            }
            Page::Notices => {
                notices::mark_read();
                for n in notices::entries() {
                    let at = util::local_time(n.at as _);
                    lines.push((format!("{:02}:{:02}", at.tm_hour, at.tm_min), t.dimmed()));
                    for l in wrap_text(&n.text, width.saturating_sub(2)) {
                        lines.push((format!("  {l}"), t.base()));
                    }
                }
                if lines.is_empty() {
                    lines.push(("No notifications".into(), t.dimmed()));
                }
            }
        }
        let rows = area.height.saturating_sub(2) as usize;
        self.top = self.top.min(lines.len().saturating_sub(rows));
        for (i, (line, style)) in lines.iter().skip(self.top).take(rows).enumerate() {
            ui::text(buf, area.x + 1, area.y + i as u16, &ui::clip(line, width), width as u16, *style);
        }
        ui::scrollbar(buf, area.right() - 1, area.y, rows as u16, self.top, lines.len(), t);
        let foot = area.bottom() - 1;
        ui::hline(buf, area.x, foot - 1, area.width, t.border());
        let hint = match self.page {
            Page::Shortcuts => "↑↓ scroll   Esc close",
            Page::Notices => "↑↓ scroll   Del clear all   Esc close",
        };
        ui::text(buf, area.x + 1, foot, hint, area.width.saturating_sub(2), t.dimmed());
    }

    fn key(&mut self, k: &KeyEv, cx: &mut Cx) {
        match k.key {
            Key::Up => self.top = self.top.saturating_sub(1),
            Key::Down => self.top += 1,
            Key::PageUp => self.top = self.top.saturating_sub(10),
            Key::PageDown => self.top += 10,
            Key::Home => self.top = 0,
            Key::End => self.top = usize::MAX,
            Key::Delete if matches!(self.page, Page::Notices) => notices::clear(),
            Key::Esc => cx.send(Action::CloseWindow),
            _ => {}
        }
    }

    fn mouse(&mut self, m: &MouseEv, _area: Rect, _cx: &mut Cx) {
        if let MouseKind::Wheel(n) = m.kind {
            self.top = self.top.saturating_add_signed(n as isize * 3);
        }
    }
}
