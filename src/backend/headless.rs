//! Off-screen display driven by a script, for tests and documentation screenshots.
//!
//! Script lines: `key ctrl+alt+t`, `type some text`, `click X Y`, `double X Y`,
//! `right X Y`, `move X Y`, `drag X Y X Y`, `wheel N`, `wait MS`, `shot FILE.png`, `size W H`.
use super::{Raw, Screen, Waker};
use crate::{
    input::{Button, Key, KeyEv, Mods},
    raster::PxRect,
};
use anyhow::{Context, Result, bail};
use std::{
    collections::VecDeque,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

pub struct Headless {
    size: (usize, usize),
    cell: (usize, usize),
    script: VecDeque<String>,
    hold: Option<Instant>,
    frame: Vec<u32>,
    wake: (mpsc::SyncSender<()>, mpsc::Receiver<()>),
}

impl Headless {
    pub fn new(size: (usize, usize), script: &str) -> Headless {
        Headless {
            size,
            cell: (10, 20),
            script: script
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(String::from)
                .collect(),
            hold: None,
            frame: vec![],
            wake: mpsc::sync_channel(1),
        }
    }

    fn at(&self, x: &str, y: &str) -> Result<Raw> {
        let px = |v: &str, cell: usize, n: usize| -> Result<f64> {
            Ok(((n % cell) as f64 / 2.0 + (v.parse::<f64>()? + 0.5) * cell as f64) / n as f64)
        };
        Ok(Raw::MoveTo(px(x, self.cell.0, self.size.0)?, px(y, self.cell.1, self.size.1)?))
    }

    fn step(&mut self, line: &str) -> Result<Vec<Raw>> {
        let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
        let args: Vec<&str> = rest.split_whitespace().collect();
        let press = |b| [Raw::Button(b, true), Raw::Button(b, false)];
        Ok(match (cmd, args.as_slice()) {
            ("key", [k]) => vec![Raw::Key(parse_key(k)?)],
            ("type", _) => rest.chars().map(|c| Raw::Key(KeyEv::plain(Key::Char(c)))).collect(),
            ("move", [x, y]) => vec![self.at(x, y)?],
            ("click", [x, y]) => std::iter::once(self.at(x, y)?).chain(press(Button::Left)).collect(),
            ("right", [x, y]) => std::iter::once(self.at(x, y)?).chain(press(Button::Right)).collect(),
            ("double", [x, y]) => {
                std::iter::once(self.at(x, y)?).chain(press(Button::Left)).chain(press(Button::Left)).collect()
            }
            ("drag", [x0, y0, x1, y1]) => {
                let (a, b) = (self.at(x0, y0)?, self.at(x1, y1)?);
                vec![a, Raw::Button(Button::Left, true), b, Raw::Button(Button::Left, false)]
            }
            ("wheel", [n]) => vec![Raw::Wheel(n.parse()?)],
            ("wait", [ms]) => {
                self.hold = Some(Instant::now() + Duration::from_millis(ms.parse()?));
                vec![]
            }
            ("size", [w, h]) => {
                self.size = (w.parse()?, h.parse()?);
                vec![Raw::Resized]
            }
            ("shot", [path]) => {
                let (w, h) = self.size;
                let bytes = self.frame.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
                image::RgbImage::from_raw(w as u32, h as u32, bytes).context("no frame yet")?.save(path)?;
                vec![]
            }
            _ => bail!("bad script line: {line}"),
        })
    }
}

pub fn parse_key(s: &str) -> Result<KeyEv> {
    let mut mods = Mods::default();
    let mut key = None;
    for part in s.split('+') {
        match part.to_lowercase().as_str() {
            "ctrl" => mods.ctrl = true,
            "alt" => mods.alt = true,
            "shift" => mods.shift = true,
            "logo" => mods.logo = true,
            "enter" => key = Some(Key::Enter),
            "esc" => key = Some(Key::Esc),
            "tab" => key = Some(Key::Tab),
            "backspace" => key = Some(Key::Backspace),
            "delete" => key = Some(Key::Delete),
            "space" => key = Some(Key::Char(' ')),
            "up" => key = Some(Key::Up),
            "down" => key = Some(Key::Down),
            "left" => key = Some(Key::Left),
            "right" => key = Some(Key::Right),
            "home" => key = Some(Key::Home),
            "end" => key = Some(Key::End),
            "pageup" => key = Some(Key::PageUp),
            "pagedown" => key = Some(Key::PageDown),
            "super" => key = Some(Key::Super),
            "print" => key = Some(Key::PrintScreen),
            p if p.len() > 1 && p.starts_with('f') => key = Some(Key::F(p[1..].parse()?)),
            _ => key = part.chars().next().map(Key::Char),
        }
    }
    Ok(KeyEv { key: key.context("no key in script line")?, mods })
}

impl Screen for Headless {
    fn waker(&self) -> Waker {
        let tx = self.wake.0.clone();
        Arc::new(move || {
            let _ = tx.try_send(());
        })
    }
    fn size(&self) -> (usize, usize) {
        self.size
    }
    fn present(&mut self, frame: &[u32], _: usize, _: usize, _: &[PxRect]) -> Result<()> {
        self.cell = crate::tiles::cell_size();
        self.frame.clear();
        self.frame.extend_from_slice(frame);
        Ok(())
    }
    fn poll(&mut self, timeout: Duration) -> Result<Vec<Raw>> {
        if let Some(until) = self.hold {
            let left = until.saturating_duration_since(Instant::now());
            if !left.is_zero() {
                let _ = self.wake.1.recv_timeout(left.min(timeout));
                return Ok(vec![]);
            }
            self.hold = None;
        }
        match self.script.pop_front() {
            Some(line) => self.step(&line),
            None => Ok(vec![Raw::Quit]),
        }
    }
    fn describe(&self) -> String {
        "headless".into()
    }
}
