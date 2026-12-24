//! System monitor.
use super::{Action, App, Cx, Dialog};
use crate::{
    icons::Icon,
    input::{Button, Key, KeyEv, MouseEv, MouseKind},
    ui, util,
};
use ratatui::{buffer::Buffer, layout::Rect};

#[derive(Default)]
pub struct Monitor {
    /// Selection follows the process as the list is re-sorted.
    selected: Option<u32>,
    top: usize,
    list: Rect,
}

impl Monitor {
    fn step(&mut self, d: isize, cx: &Cx) {
        let p = &cx.stats.processes;
        let mut i = p.iter().position(|p| Some(p.pid) == self.selected).unwrap_or(0);
        if self.selected.is_some() {
            ui::step(&mut i, d, p.len());
        }
        self.selected = p.get(i).map(|p| p.pid);
        ui::scroll_to(&mut self.top, i, self.list.height as usize);
    }
}

/// Line graph of percentages using braille dots, newest value on the right.
fn graph(buf: &mut Buffer, r: Rect, values: &std::collections::VecDeque<f32>, style: ratatui::style::Style) {
    const DOTS: [[u32; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];
    let (w, h) = (r.width as usize * 2, r.height as usize * 4);
    if w == 0 || h == 0 {
        return;
    }
    let mut cells = vec![0u32; r.width as usize * r.height as usize];
    let y_of = |v: f32| ((1.0 - v.clamp(0.0, 100.0) / 100.0) * (h - 1) as f32).round() as usize;
    let mut prev = None;
    for x in 0..w {
        let back = w - 1 - x;
        let y = values.len().checked_sub(back + 1).map_or(h - 1, |i| y_of(values[i]));
        let from = prev.unwrap_or(y);
        for y in y.min(from)..=y.max(from) {
            cells[y / 4 * r.width as usize + x / 2] |= DOTS[x % 2][y % 4];
        }
        prev = Some(y);
    }
    for (i, bits) in cells.into_iter().enumerate().filter(|(_, b)| *b != 0) {
        let c = char::from_u32(0x2800 + bits).unwrap_or(' ').to_string();
        ui::text(buf, r.x + (i % r.width as usize) as u16, r.y + (i / r.width as usize) as u16, &c, 1, style);
    }
}

impl App for Monitor {
    fn title(&self) -> String {
        "System Monitor".into()
    }
    fn name(&self) -> String {
        "Monitor".into()
    }
    fn icon(&self) -> Icon {
        Icon::Monitor
    }
    fn size(&self) -> (u16, u16) {
        (42, 34)
    }
    fn min_size(&self) -> (u16, u16) {
        (34, 20)
    }
    fn wants_processes(&self) -> bool {
        true
    }

    fn render(&mut self, area: Rect, buf: &mut Buffer, cx: &mut Cx) {
        let (t, s) = (cx.theme, cx.stats);
        let ratio = |a: u64, b: u64| if b == 0 { 0.0 } else { a as f32 / b as f32 };
        let mb = |v: u64| v >> 20;
        let rows = [
            ("CPU Usage:", s.cpu / 100.0, format!("{:.0}%", s.cpu)),
            ("Memory Usage:", ratio(s.mem_used, s.mem_total), format!("{} / {} MB", mb(s.mem_used), mb(s.mem_total))),
            (
                "Disk Usage:",
                ratio(s.disk_used, s.disk_total),
                format!("{:.0}% of {}", ratio(s.disk_used, s.disk_total) * 100.0, util::human(s.disk_total)),
            ),
        ];
        let mut y = area.y;
        for (label, v, text) in rows {
            ui::text(buf, area.x + 1, y, label, area.width - 1, t.label());
            let w = text.chars().count() as u16;
            ui::gauge(buf, area.x + 1, y + 1, area.width.saturating_sub(w + 4), v, t);
            ui::text(buf, area.right() - w - 1, y + 1, &text, w, t.base());
            y += 3;
        }
        ui::hline(buf, area.x, y - 1, area.width, t.border());
        ui::text(buf, area.x + 1, y, "Processes", 12, t.title());
        ui::text(buf, area.right() - 17, y, "CPU     Memory", 16, t.dimmed());
        ui::hline(buf, area.x, y + 1, area.width, t.border());
        y += 2;

        let graph_h = (area.height / 6).clamp(3, 6);
        let end = area.bottom() - graph_h - 1;
        self.list = Rect::new(area.x, y, area.width, end.saturating_sub(y));
        self.top = self.top.min(s.processes.len().saturating_sub(self.list.height as usize));
        for (row, p) in s.processes.iter().skip(self.top).take(self.list.height as usize).enumerate() {
            let y = self.list.y + row as u16;
            let on = self.selected == Some(p.pid);
            let style = if !on {
                t.base()
            } else if cx.focused {
                t.selected()
            } else {
                t.soft_selected()
            };
            let line = Rect::new(area.x, y, area.width - 1, 1);
            if on {
                ui::fill(buf, line, style);
            }
            let name = ui::clip(&p.name, area.width as usize - 24);
            ui::text(buf, area.x + 1, y, &format!("{:>3}. {name}", self.top + row + 1), area.width - 1, style);
            let s = format!("{:>5.1}% {:>9}", p.cpu, util::human(p.rss));
            ui::text(buf, area.right() - 18, y, &s, 17, style);
        }
        ui::scrollbar(buf, area.right() - 1, self.list.y, self.list.height, self.top, s.processes.len(), t);
        ui::hline(buf, area.x, end, area.width, t.border());
        graph(buf, Rect::new(area.x, end + 1, area.width, graph_h), &s.history, t.border());
    }

    fn key(&mut self, k: &KeyEv, cx: &mut Cx) {
        let page = self.list.height as isize;
        match k.key {
            Key::Up => self.step(-1, cx),
            Key::Down => self.step(1, cx),
            Key::PageUp => self.step(-page, cx),
            Key::PageDown => self.step(page, cx),
            Key::Delete | Key::Char('k') => {
                let Some(p) = cx.stats.processes.iter().find(|p| Some(p.pid) == self.selected) else { return };
                let ask = format!("Ask {} (process {}) to quit? Unsaved work in it may be lost.", p.name, p.pid);
                let action = Action::App("end".into(), p.pid.to_string());
                cx.send(Dialog::confirm("End Process", &ask, "End", action));
            }
            _ => {}
        }
    }

    fn mouse(&mut self, m: &MouseEv, _area: Rect, cx: &mut Cx) {
        match m.kind {
            MouseKind::Down(Button::Left) if ui::hit(self.list, m.x, m.y) => {
                self.selected = cx.stats.processes.get(self.top + (m.y - self.list.y) as usize).map(|p| p.pid);
            }
            MouseKind::Wheel(n) => self.top = self.top.saturating_add_signed(n as isize * 3),
            _ => {}
        }
    }

    fn command(&mut self, cmd: &str, value: &str, cx: &mut Cx) {
        if let ("end", Ok(pid)) = (cmd, value.parse::<i32>()) {
            // SAFETY: plain system call without pointers.
            if unsafe { libc::kill(pid, libc::SIGTERM) } != 0 {
                cx.notify(format!("Not ended: {}", std::io::Error::last_os_error()));
            }
        }
    }
}
