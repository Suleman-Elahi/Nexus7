//! Ways of putting the desktop on a screen.
use crate::{
    config::Config,
    input::{Button, Event, KeyEv, Mods, Pointer},
    raster::{PxRect, Raster},
    theme::Theme,
};
use anyhow::Result;
use ratatui::{Frame, Terminal};
use std::{path::Path, sync::Arc, time::Duration};

pub mod headless;
#[cfg(feature = "kms")]
pub mod keyboard;
#[cfg(feature = "kms")]
pub mod kms;
pub mod tui;
#[cfg(feature = "window")]
pub mod window;

/// Interrupts `Host::poll` from another thread.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

pub trait Host {
    fn waker(&self) -> Waker;
    fn configure(&mut self, theme: &Theme, cfg: &Config) -> Result<()>;
    fn draw(&mut self, render: &mut dyn FnMut(&mut Frame)) -> Result<()>;
    /// Waits up to `timeout` for input.
    fn poll(&mut self, timeout: Duration) -> Result<Vec<Event>>;
    /// Hands the display and input devices to another program.
    fn suspend(&mut self) -> Result<()>;
    fn resume(&mut self) -> Result<()>;
    fn screenshot(&mut self, path: &Path) -> Result<()>;
    /// Whether GUI programs need their own compositor to appear on this screen.
    fn owns_display(&self) -> bool;
    /// Whether this is the console in front.
    fn active(&self) -> bool {
        true
    }
    /// Turns the monitor off or back on.
    fn set_blank(&mut self, _off: bool) -> Result<()> {
        Ok(())
    }
    fn describe(&self) -> String;
}

pub enum Raw {
    Key(KeyEv),
    MoveBy(f64, f64),
    /// Absolute position as a fraction of the screen.
    MoveTo(f64, f64),
    Button(Button, bool),
    Wheel(i32),
    Mods(Mods),
    Resized,
    /// The screen lost its contents.
    Exposed,
    Quit,
}

/// A device that shows finished frames and reports raw input.
pub trait Screen {
    fn waker(&self) -> Waker;
    fn size(&self) -> (usize, usize);
    fn configure(&mut self, _cfg: &Config) -> Result<()> {
        Ok(())
    }
    fn present(&mut self, frame: &[u32], w: usize, h: usize, rects: &[PxRect]) -> Result<()>;
    fn poll(&mut self, timeout: Duration) -> Result<Vec<Raw>>;
    fn suspend(&mut self) -> Result<()> {
        Ok(())
    }
    fn resume(&mut self) -> Result<()> {
        Ok(())
    }
    fn owns_display(&self) -> bool {
        false
    }
    fn active(&self) -> bool {
        true
    }
    fn set_blank(&mut self, _off: bool) -> Result<()> {
        Ok(())
    }
    fn describe(&self) -> String;
}

pub struct PixelHost<S: Screen> {
    screen: S,
    term: Terminal<Raster>,
    pointer: Pointer,
    pos: (f64, f64),
    mods: Mods,
    theme: Theme,
    cfg: Config,
}

impl<S: Screen> PixelHost<S> {
    pub fn new(mut screen: S, theme: &Theme, cfg: &Config) -> Result<Self> {
        screen.configure(cfg)?;
        let (w, h) = screen.size();
        let term = Terminal::new(Raster::new(w, h, theme, cfg))?;
        Ok(PixelHost {
            screen,
            term,
            pointer: Pointer::default(),
            pos: (w as f64 / 2.0, h as f64 / 2.0),
            mods: Mods::default(),
            theme: theme.clone(),
            cfg: cfg.clone(),
        })
    }

    fn present(&mut self) -> Result<()> {
        let raster = self.term.backend_mut();
        let rects = raster.compose();
        if !rects.is_empty() {
            self.screen.present(&raster.out, raster.w, raster.h, &rects)?;
        }
        Ok(())
    }

    fn rebuild(&mut self) -> Result<()> {
        let (w, h) = self.screen.size();
        self.term.backend_mut().configure(w, h, &self.theme, &self.cfg);
        self.pos = (self.pos.0.min(w as f64 - 1.0), self.pos.1.min(h as f64 - 1.0));
        self.term.clear()?;
        Ok(())
    }

    fn moved(&mut self, events: &mut Vec<Event>) {
        let raster = self.term.backend_mut();
        self.pos.0 = self.pos.0.clamp(0.0, raster.w as f64 - 1.0);
        self.pos.1 = self.pos.1.clamp(0.0, raster.h as f64 - 1.0);
        let px = (self.pos.0 as usize, self.pos.1 as usize);
        raster.set_cursor_px(Some(px));
        let (cx, cy) = raster.cell_at(px.0, px.1);
        events.extend(self.pointer.motion(cx, cy, self.mods).map(Event::Mouse));
    }
}

impl<S: Screen> Host for PixelHost<S> {
    fn waker(&self) -> Waker {
        self.screen.waker()
    }

    fn configure(&mut self, theme: &Theme, cfg: &Config) -> Result<()> {
        self.theme = theme.clone();
        self.cfg = cfg.clone();
        self.screen.configure(cfg)?;
        self.rebuild()
    }

    fn draw(&mut self, render: &mut dyn FnMut(&mut Frame)) -> Result<()> {
        self.term.draw(|f| render(f))?;
        self.present()
    }

    fn poll(&mut self, timeout: Duration) -> Result<Vec<Event>> {
        let raw = self.screen.poll(timeout)?;
        let mut events = Vec::new();
        for ev in raw {
            match ev {
                Raw::Key(k) => events.push(Event::Key(k)),
                Raw::Mods(m) => self.mods = m,
                Raw::MoveBy(dx, dy) => {
                    self.pos.0 += dx;
                    self.pos.1 += dy;
                    self.moved(&mut events);
                }
                Raw::MoveTo(fx, fy) => {
                    let (w, h) = self.screen.size();
                    self.pos = (fx * w as f64, fy * h as f64);
                    self.moved(&mut events);
                }
                Raw::Button(b, down) => events.push(Event::Mouse(self.pointer.button(b, down, self.mods))),
                Raw::Wheel(d) => events.push(Event::Mouse(self.pointer.wheel(d, self.mods))),
                Raw::Resized => {
                    self.rebuild()?;
                    events.push(Event::Redraw);
                }
                Raw::Exposed => {
                    self.term.backend_mut().damage_all();
                    events.push(Event::Redraw);
                }
                Raw::Quit => events.push(Event::Quit),
            }
        }
        // Pointer movement only needs a recomposition, not a new layout.
        self.present()?;
        Ok(events)
    }

    fn suspend(&mut self) -> Result<()> {
        self.screen.suspend()
    }

    fn resume(&mut self) -> Result<()> {
        self.screen.resume()?;
        self.rebuild()
    }

    fn screenshot(&mut self, path: &Path) -> Result<()> {
        let r = self.term.backend();
        let bytes = r.out.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
        let img = image::RgbImage::from_raw(r.w as u32, r.h as u32, bytes)
            .ok_or_else(|| anyhow::anyhow!("frame size mismatch"))?;
        img.save(path)?;
        Ok(())
    }

    fn owns_display(&self) -> bool {
        self.screen.owns_display()
    }

    fn active(&self) -> bool {
        self.screen.active()
    }

    fn set_blank(&mut self, off: bool) -> Result<()> {
        self.screen.set_blank(off)
    }

    fn describe(&self) -> String {
        let r = self.term.backend();
        format!("{} {}x{} ({}x{} cells)", self.screen.describe(), r.w, r.h, r.cols(), r.rows())
    }
}
