//! Snake.
use super::{App, Cx};
use crate::{
    icons::Icon,
    input::{Key, KeyEv},
    ui,
};
use ratatui::{buffer::Buffer, layout::Rect};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const W: i16 = 28;
const H: i16 = 20;

#[derive(Clone, Copy, PartialEq)]
enum State {
    Ready,
    Playing,
    Over,
}

pub struct Snake {
    body: VecDeque<(i16, i16)>,
    dir: (i16, i16),
    /// Turns typed faster than the snake moves.
    turns: VecDeque<(i16, i16)>,
    food: (i16, i16),
    state: State,
    best: usize,
    last: Instant,
    seed: u32,
    focused: bool,
}

impl Default for Snake {
    fn default() -> Self {
        let mut s = Snake {
            body: VecDeque::new(),
            dir: (1, 0),
            turns: VecDeque::new(),
            food: (0, 0),
            state: State::Ready,
            best: 0,
            last: Instant::now(),
            seed: crate::util::now() as u32 | 1,
            focused: true,
        };
        s.reset();
        s
    }
}

impl Snake {
    fn reset(&mut self) {
        self.body = (0..4).map(|i| (W / 2 - i, H / 2)).collect();
        self.dir = (1, 0);
        self.turns.clear();
        self.place_food();
    }

    fn random(&mut self, n: i16) -> i16 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        (self.seed % n as u32) as i16
    }

    fn place_food(&mut self) {
        loop {
            self.food = (self.random(W), self.random(H));
            if !self.body.contains(&self.food) || self.body.len() >= (W * H) as usize {
                return;
            }
        }
    }

    fn score(&self) -> usize {
        self.body.len() - 4
    }

    fn pace(&self) -> Duration {
        Duration::from_millis(140u64.saturating_sub(self.score() as u64 * 2).max(60))
    }

    fn advance(&mut self) {
        if let Some(d) = self.turns.pop_front() {
            self.dir = d;
        }
        let head = (self.body[0].0 + self.dir.0, self.body[0].1 + self.dir.1);
        let grows = head == self.food;
        // The tail cell is free by the time the head arrives.
        let body = self.body.len() - usize::from(!grows);
        let hit = self.body.iter().take(body).any(|p| *p == head);
        if hit || !(0..W).contains(&head.0) || !(0..H).contains(&head.1) {
            self.state = State::Over;
            self.best = self.best.max(self.score());
            return;
        }
        self.body.push_front(head);
        if grows {
            self.place_food();
        } else {
            self.body.pop_back();
        }
    }

    fn turn(&mut self, d: (i16, i16)) {
        let now = self.turns.back().copied().unwrap_or(self.dir);
        if d != now && d != (-now.0, -now.1) && self.turns.len() < 3 {
            self.turns.push_back(d);
        }
    }
}

impl App for Snake {
    fn title(&self) -> String {
        "Snake".into()
    }
    fn name(&self) -> String {
        "Snake".into()
    }
    fn icon(&self) -> Icon {
        Icon::Game
    }
    fn size(&self) -> (u16, u16) {
        (W as u16 * 2 + 4, H as u16 + 8)
    }
    fn min_size(&self) -> (u16, u16) {
        self.size()
    }

    fn render(&mut self, area: Rect, buf: &mut Buffer, cx: &mut Cx) {
        let t = cx.theme;
        self.focused = cx.focused;
        ui::text(buf, area.x + 1, area.y, &format!("Score {}", self.score()), 20, t.title());
        let best = format!("Best {}", self.best.max(self.score()));
        ui::text(buf, area.right() - best.len() as u16 - 1, area.y, &best, 20, t.base());
        let f = Rect::new(area.x + (area.width - W as u16 * 2 - 2) / 2, area.y + 1, W as u16 * 2 + 2, H as u16 + 2);
        ui::frame(buf, f, t.border());
        let at = |p: (i16, i16)| (f.x + 1 + p.0 as u16 * 2, f.y + 1 + p.1 as u16);
        for (i, p) in self.body.iter().enumerate() {
            let (x, y) = at(*p);
            ui::text(buf, x, y, if i == 0 { "██" } else { "▓▓" }, 2, if i == 0 { t.base() } else { t.border() });
        }
        let (x, y) = at(self.food);
        ui::text(buf, x, y, "◄►", 2, t.title());
        let msg = match self.state {
            State::Ready => " Arrow keys to start ",
            State::Over => " Game over - press Enter ",
            State::Playing if !cx.focused => " Paused ",
            State::Playing => return,
        };
        ui::centered(buf, f, f.y + f.height / 3, msg, t.selected());
    }

    fn key(&mut self, k: &KeyEv, _cx: &mut Cx) {
        let d = match k.key {
            Key::Up | Key::Char('w') => (0, -1),
            Key::Down | Key::Char('s') => (0, 1),
            Key::Left | Key::Char('a') => (-1, 0),
            Key::Right | Key::Char('d') => (1, 0),
            Key::Enter | Key::Char(' ') if self.state != State::Playing => {
                if self.state == State::Over {
                    self.reset();
                }
                self.state = State::Playing;
                return;
            }
            _ => return,
        };
        if self.state == State::Ready {
            self.state = State::Playing;
        }
        self.turn(d);
    }

    fn tick(&mut self, _cx: &mut Cx) {
        if self.state == State::Playing && self.focused && self.last.elapsed() >= self.pace() {
            self.last = Instant::now();
            self.advance();
        }
    }

    fn wants_tick(&self) -> Option<Duration> {
        (self.state == State::Playing && self.focused).then(|| self.pace().saturating_sub(self.last.elapsed()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grows_turns_and_dies_at_the_wall() {
        let mut s = Snake::default();
        s.food = (W / 2 + 1, H / 2);
        s.advance();
        assert_eq!(s.score(), 1);
        s.food = (0, 0);
        s.turn((-1, 0));
        assert!(s.turns.is_empty(), "cannot reverse");
        s.turn((0, -1));
        (0..H).for_each(|_| s.advance());
        assert!(s.state == State::Over);
    }
}
