//! Desktop inside a window of an existing Wayland or X11 session (or under Cage).
use super::{Raw, Screen, Waker};
use crate::{
    input::{Button, Key, KeyEv, Mods},
    raster::PxRect,
};
use anyhow::{Context, Result};
use std::{num::NonZeroU32, rc::Rc, sync::Arc, time::Duration};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{Key as WKey, NamedKey},
    platform::pump_events::{EventLoopExtPumpEvents, PumpStatus},
    window::{Window, WindowId},
};

type Surface = softbuffer::Surface<Rc<Window>, Rc<Window>>;

struct State {
    want: (u32, u32),
    window: Option<Rc<Window>>,
    surface: Option<Surface>,
    size: (usize, usize),
    mods: Mods,
    events: Vec<Raw>,
    scroll: f64,
    error: Option<anyhow::Error>,
}

pub struct WindowScreen {
    event_loop: EventLoop<()>,
    state: State,
}

impl WindowScreen {
    pub fn new(want: (u32, u32)) -> Result<WindowScreen> {
        let mut s = WindowScreen {
            event_loop: EventLoop::new().context("no Wayland or X11 session")?,
            state: State {
                want,
                window: None,
                surface: None,
                size: (want.0 as usize, want.1 as usize),
                mods: Mods::default(),
                events: vec![],
                scroll: 0.0,
                error: None,
            },
        };
        // The compositor announces the real size after the first round trips.
        for _ in 0..20 {
            s.pump(Duration::from_millis(20))?;
            if s.state.events.iter().any(|e| matches!(e, Raw::Resized)) {
                break;
            }
        }
        Ok(s)
    }

    fn pump(&mut self, timeout: Duration) -> Result<()> {
        if let PumpStatus::Exit(_) = self.event_loop.pump_app_events(Some(timeout), &mut self.state) {
            self.state.events.push(Raw::Quit);
        }
        self.state.error.take().map_or(Ok(()), Err)
    }
}

impl State {
    fn open(&mut self, el: &ActiveEventLoop) -> Result<()> {
        let attrs = Window::default_attributes()
            .with_title("Nexus-7")
            .with_inner_size(PhysicalSize::new(self.want.0, self.want.1));
        let window = Rc::new(el.create_window(attrs)?);
        window.set_cursor_visible(false);
        let err = |e: softbuffer::SoftBufferError| anyhow::anyhow!("{e}");
        let ctx = softbuffer::Context::new(window.clone()).map_err(err)?;
        self.surface = Some(softbuffer::Surface::new(&ctx, window.clone()).map_err(err)?);
        self.window = Some(window);
        Ok(())
    }
}

impl ApplicationHandler for State {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_none()
            && let Err(e) = self.open(el)
        {
            self.error = Some(e);
        }
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, ev: WindowEvent) {
        match ev {
            WindowEvent::CloseRequested => self.events.push(Raw::Quit),
            WindowEvent::Resized(s) => {
                self.size = (s.width.max(320) as usize, s.height.max(200) as usize);
                self.events.push(Raw::Resized);
            }
            WindowEvent::RedrawRequested => self.events.push(Raw::Exposed),
            WindowEvent::ModifiersChanged(m) => {
                let s = m.state();
                self.mods =
                    Mods { ctrl: s.control_key(), alt: s.alt_key(), shift: s.shift_key(), logo: s.super_key() };
                self.events.push(Raw::Mods(self.mods));
            }
            WindowEvent::CursorMoved { position: p, .. } => {
                self.events.push(Raw::MoveTo(p.x / self.size.0 as f64, p.y / self.size.1 as f64));
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let b = match button {
                    MouseButton::Left => Button::Left,
                    MouseButton::Right => Button::Right,
                    MouseButton::Middle => Button::Middle,
                    _ => return,
                };
                self.events.push(Raw::Button(b, state == ElementState::Pressed));
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.scroll += match delta {
                    MouseScrollDelta::LineDelta(_, y) => -y as f64,
                    MouseScrollDelta::PixelDelta(p) => -p.y / 20.0,
                };
                let whole = self.scroll.trunc();
                self.scroll -= whole;
                if whole != 0.0 {
                    self.events.push(Raw::Wheel(whole as i32));
                }
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                if let Some(key) = translate(&event.logical_key, self.mods) {
                    self.events.push(Raw::Key(KeyEv { key, mods: self.mods }));
                }
            }
            _ => {}
        }
    }
}

fn translate(k: &WKey, mods: Mods) -> Option<Key> {
    Some(match k {
        WKey::Character(s) => Key::Char(s.chars().next()?),
        WKey::Named(n) => match n {
            NamedKey::Space => Key::Char(' '),
            NamedKey::Enter => Key::Enter,
            NamedKey::Escape => Key::Esc,
            NamedKey::Backspace => Key::Backspace,
            NamedKey::Tab if mods.shift => Key::BackTab,
            NamedKey::Tab => Key::Tab,
            NamedKey::ArrowUp => Key::Up,
            NamedKey::ArrowDown => Key::Down,
            NamedKey::ArrowLeft => Key::Left,
            NamedKey::ArrowRight => Key::Right,
            NamedKey::Home => Key::Home,
            NamedKey::End => Key::End,
            NamedKey::PageUp => Key::PageUp,
            NamedKey::PageDown => Key::PageDown,
            NamedKey::Insert => Key::Insert,
            NamedKey::Delete => Key::Delete,
            NamedKey::PrintScreen => Key::PrintScreen,
            NamedKey::AudioVolumeUp => Key::VolumeUp,
            NamedKey::AudioVolumeDown => Key::VolumeDown,
            NamedKey::AudioVolumeMute => Key::Mute,
            NamedKey::F1 => Key::F(1),
            NamedKey::F2 => Key::F(2),
            NamedKey::F3 => Key::F(3),
            NamedKey::F4 => Key::F(4),
            NamedKey::F5 => Key::F(5),
            NamedKey::F6 => Key::F(6),
            NamedKey::F7 => Key::F(7),
            NamedKey::F8 => Key::F(8),
            NamedKey::F9 => Key::F(9),
            NamedKey::F10 => Key::F(10),
            NamedKey::F11 => Key::F(11),
            NamedKey::F12 => Key::F(12),
            _ => return None,
        },
        _ => return None,
    })
}

impl Screen for WindowScreen {
    fn waker(&self) -> Waker {
        let proxy = std::sync::Mutex::new(self.event_loop.create_proxy());
        Arc::new(move || {
            if let Ok(p) = proxy.lock() {
                let _ = p.send_event(());
            }
        })
    }

    fn size(&self) -> (usize, usize) {
        self.state.size
    }

    fn present(&mut self, frame: &[u32], w: usize, h: usize, _: &[PxRect]) -> Result<()> {
        let Some(surface) = &mut self.state.surface else { return Ok(()) };
        let err = |e: softbuffer::SoftBufferError| anyhow::anyhow!("{e}");
        let (Some(nw), Some(nh)) = (NonZeroU32::new(w as u32), NonZeroU32::new(h as u32)) else { return Ok(()) };
        surface.resize(nw, nh).map_err(err)?;
        let mut buf = surface.buffer_mut().map_err(err)?;
        buf.copy_from_slice(frame);
        buf.present().map_err(err)
    }

    fn poll(&mut self, timeout: Duration) -> Result<Vec<Raw>> {
        if self.state.events.is_empty() {
            self.pump(timeout)?;
        }
        Ok(std::mem::take(&mut self.state.events))
    }

    fn describe(&self) -> String {
        "window".into()
    }
}
