//! Image viewer.
use super::{Action, App, Cx, MenuItem};
use crate::{
    config::Config,
    icons::Icon,
    input::{Button, Key, KeyEv, MouseEv, MouseKind},
    theme::Rgb,
    tiles::{self, TiledImage},
    ui,
};
use anyhow::{Context, Result};
use image::{RgbaImage, imageops::FilterType};
use ratatui::{buffer::Buffer, layout::Rect};
use std::path::{Path, PathBuf};

pub struct Picture {
    path: PathBuf,
    image: RgbaImage,
    /// Relative to the size that fits the window.
    zoom: f32,
    /// Image point at the centre of the view, as fractions.
    centre: (f32, f32),
    drawn: Option<(Rect, (usize, usize), Rgb, TiledImage)>,
    scale: f32,
    drag: Option<(u16, u16)>,
}

fn load(p: &Path) -> Result<RgbaImage> {
    let reader = image::ImageReader::open(p)
        .and_then(|r| r.with_guessed_format())
        .with_context(|| format!("opening {}", p.display()))?;
    Ok(reader.decode().with_context(|| format!("{} is not a readable image", p.display()))?.to_rgba8())
}

/// Smallest and largest zoom.
const ZOOM: (f32, f32) = (1.0, 16.0);

impl Picture {
    pub fn new(path: PathBuf) -> Result<Picture> {
        let image = load(&path)?;
        Ok(Picture { path, image, zoom: 1.0, centre: (0.5, 0.5), drawn: None, scale: 1.0, drag: None })
    }

    fn redraw(&mut self) {
        self.drawn = None;
    }

    fn set_zoom(&mut self, z: f32) {
        self.zoom = z.clamp(ZOOM.0, ZOOM.1);
        self.redraw();
    }

    fn pan(&mut self, dx: f32, dy: f32) {
        self.centre.0 = (self.centre.0 + dx / self.zoom).clamp(0.0, 1.0);
        self.centre.1 = (self.centre.1 + dy / self.zoom).clamp(0.0, 1.0);
        self.redraw();
    }

    fn browse(&mut self, d: isize, cx: &mut Cx) {
        let Some(dir) = self.path.parent() else { return };
        let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| super::files::icon_for(p) == Icon::ImageFile)
            .collect();
        v.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
        if v.is_empty() {
            return;
        }
        let i = v.iter().position(|p| *p == self.path).map_or(0, |i| (i as isize + d).rem_euclid(v.len() as isize) as usize);
        match Picture::new(v[i].clone()) {
            Ok(p) => *self = p,
            Err(e) => {
                self.path = v[i].clone();
                cx.notify(format!("{e:#}"));
            }
        }
    }

    fn wallpaper(&self, cx: &mut Cx) {
        let wallpaper = self.path.to_string_lossy().into_owned();
        cx.send(Action::SetConfig(Box::new(Config { wallpaper, ..cx.cfg.clone() })));
    }

    fn scaled(&mut self, area: Rect, bg: Rgb) -> TiledImage {
        let (cw, ch) = tiles::cell_size();
        let (vw, vh) = (area.width as usize * cw, area.height as usize * ch);
        let (iw, ih) = (self.image.width() as f32, self.image.height() as f32);
        // Small pictures are shown at their own size instead of blurred up.
        let fit = (vw as f32 / iw).min(vh as f32 / ih).min(1.0);
        self.scale = fit * self.zoom;
        let (sw, sh) = (vw as f32 / self.scale, vh as f32 / self.scale);
        let crop = |size: f32, seen: f32, centre: &mut f32| {
            if seen >= size {
                *centre = 0.5;
                return (0, size as u32);
            }
            let from = (*centre * size - seen / 2.0).clamp(0.0, size - seen);
            *centre = (from + seen / 2.0) / size;
            (from as u32, (seen.ceil() as u32).max(1))
        };
        let (x, w) = crop(iw, sw, &mut self.centre.0);
        let (y, h) = crop(ih, sh, &mut self.centre.1);
        let view = image::imageops::crop_imm(&self.image, x, y, w, h).to_image();
        let out_w = ((w as f32 * self.scale).round() as u32).clamp(1, vw as u32);
        let out_h = ((h as f32 * self.scale).round() as u32).clamp(1, vh as u32);
        let filter = if self.scale > 2.0 { FilterType::Nearest } else { FilterType::Triangle };
        let small = image::imageops::resize(&view, out_w, out_h, filter);
        let mut px = vec![bg.0; vw * vh];
        let (ox, oy) = ((vw - out_w as usize) / 2, (vh - out_h as usize) / 2);
        for (x, y, p) in small.enumerate_pixels() {
            let c = Rgb((p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32);
            px[(oy + y as usize) * vw + ox + x as usize] = bg.mix(c, p[3] as f32 / 255.0).0;
        }
        TiledImage::new(&px, area.width, area.height)
    }
}

impl Picture {
    fn menu_at(&self, x: u16, y: u16, cx: &mut Cx) {
        let items = vec![
            MenuItem::cmd("Next", Icon::ArrowRight, "next"),
            MenuItem::cmd("Previous", Icon::ArrowLeft, "previous"),
            MenuItem::cmd("Use as Wallpaper", Icon::Picture, "wallpaper"),
        ];
        cx.send(Action::Popup { x, y, items });
    }
}

impl App for Picture {
    fn title(&self) -> String {
        format!("{} - Image Viewer", self.name())
    }
    fn name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
    fn icon(&self) -> Icon {
        Icon::Picture
    }
    fn size(&self) -> (u16, u16) {
        (84, 32)
    }
    fn min_size(&self) -> (u16, u16) {
        (36, 10)
    }

    fn render(&mut self, area: Rect, buf: &mut Buffer, cx: &mut Cx) {
        let t = cx.theme;
        let view = Rect { height: area.height - 2, ..area };
        let key = (view, tiles::cell_size(), t.surface);
        // Position does not matter, only the size.
        let same = |r: &Rect| r.width == view.width && r.height == view.height;
        if !self.drawn.as_ref().is_some_and(|d| same(&d.0) && d.1 == key.1 && d.2 == key.2) {
            let img = self.scaled(view, t.surface);
            self.drawn = Some((key.0, key.1, key.2, img));
        }
        if let Some((.., img)) = &self.drawn {
            img.draw(buf, view.x, view.y);
        }
        let y = area.bottom() - 1;
        ui::hline(buf, area.x, y - 1, area.width, t.border());
        ui::text(buf, area.x + 1, y, "◄► Browse  +/- Zoom  W Wallpaper", area.width - 2, t.dimmed());
        let s = format!("{}x{}  {:.0}%", self.image.width(), self.image.height(), self.scale * 100.0);
        if area.width as usize > s.len() + 38 {
            ui::text(buf, area.right() - s.len() as u16 - 1, y, &s, 30, t.base());
        }
    }

    fn key(&mut self, k: &KeyEv, cx: &mut Cx) {
        let zoomed = self.zoom > 1.0;
        match k.key {
            Key::Left if zoomed => self.pan(-0.1, 0.0),
            Key::Right if zoomed => self.pan(0.1, 0.0),
            Key::Up if zoomed => self.pan(0.0, -0.1),
            Key::Down if zoomed => self.pan(0.0, 0.1),
            Key::Left | Key::PageUp => self.browse(-1, cx),
            Key::Right | Key::PageDown | Key::Char(' ') => self.browse(1, cx),
            Key::Char('+' | '=') => self.set_zoom(self.zoom * 1.5),
            Key::Char('-') => self.set_zoom(self.zoom / 1.5),
            Key::Char('0') | Key::Esc => self.set_zoom(1.0),
            Key::Char('w' | 'W') => self.wallpaper(cx),
            _ => {}
        }
    }

    fn context_menu(&mut self, area: Rect, cx: &mut Cx) {
        self.menu_at(area.x + area.width / 2, area.y + area.height / 2, cx);
    }

    fn mouse(&mut self, m: &MouseEv, area: Rect, cx: &mut Cx) {
        match m.kind {
            MouseKind::Wheel(n) => self.set_zoom(self.zoom * 1.25f32.powi(-n)),
            MouseKind::Down(Button::Left) if m.double => self.set_zoom(if self.zoom > 1.0 { 1.0 } else { 2.0 }),
            MouseKind::Down(Button::Left) => self.drag = Some((m.x, m.y)),
            MouseKind::Drag(Button::Left) => {
                if let Some((x, y)) = self.drag.replace((m.x, m.y)) {
                    let d = |a: u16, b: u16, n: u16| (a as f32 - b as f32) / n.max(1) as f32;
                    self.pan(d(x, m.x, area.width), d(y, m.y, area.height));
                }
            }
            MouseKind::Up(_) => self.drag = None,
            MouseKind::Down(Button::Right) => self.menu_at(m.x, m.y, cx),
            _ => {}
        }
    }

    fn command(&mut self, cmd: &str, _value: &str, cx: &mut Cx) {
        match cmd {
            "next" => self.browse(1, cx),
            "previous" => self.browse(-1, cx),
            "wallpaper" => self.wallpaper(cx),
            _ => {}
        }
    }
}
