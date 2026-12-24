//! Generated wallpapers: a small height-field renderer dithered to the theme's palette.
use crate::theme::{Rgb, Scene, Theme};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};

pub fn render(w: usize, h: usize, theme: &Theme, choice: &str) -> Vec<u32> {
    let scene = match choice {
        "theme" | "" => theme.scene,
        "peak" => Scene::Peak,
        "sunset" => Scene::Sunset,
        "grid" => Scene::Grid,
        "none" => Scene::None,
        path => match load_image(path, w, h) {
            Ok(px) => return px,
            Err(e) => {
                eprintln!("nexus7: wallpaper {path}: {e}");
                theme.scene
            }
        },
    };
    let mut cv = Canvas::new(w, h, if scene == Scene::Sunset { (h / 360).max(1) } else { (h / 540).max(1) }, theme);
    match scene {
        Scene::Peak => cv.peak(),
        Scene::Sunset => cv.sunset(),
        Scene::Grid => cv.grid_scene(),
        Scene::None => {}
    }
    let mut out = cv.upscale(w, h);
    if matches!(scene, Scene::Peak | Scene::Grid) {
        draw_logo(&mut out, w, h, theme, scene == Scene::Peak);
    }
    out
}

fn load_image(path: &str, w: usize, h: usize) -> anyhow::Result<Vec<u32>> {
    let img = image::open(path)?.resize_to_fill(w as u32, h as u32, image::imageops::FilterType::Triangle).to_rgb8();
    Ok(img.pixels().map(|p| (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32).collect())
}

fn hash(x: i32, y: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9e37_79b1) ^ (y as u32).wrapping_mul(0x85eb_ca77);
    h = (h ^ h >> 15).wrapping_mul(0x2c1b_3c6d);
    h = (h ^ h >> 12).wrapping_mul(0x297a_2d39);
    (h ^ h >> 15) as f32 / u32::MAX as f32
}

fn noise(x: f32, y: f32) -> f32 {
    let (xi, yi) = (x.floor(), y.floor());
    let (fx, fy) = (x - xi, y - yi);
    let (sx, sy) = (fx * fx * (3.0 - 2.0 * fx), fy * fy * (3.0 - 2.0 * fy));
    let (xi, yi) = (xi as i32, yi as i32);
    let top = hash(xi, yi) + (hash(xi + 1, yi) - hash(xi, yi)) * sx;
    let bot = hash(xi, yi + 1) + (hash(xi + 1, yi + 1) - hash(xi, yi + 1)) * sx;
    top + (bot - top) * sy
}

/// Fractal noise with sharp crests, 0..1.
fn ridged(mut x: f32, mut y: f32, octaves: u32) -> f32 {
    let (mut sum, mut amp, mut prev) = (0.0, 0.5, 1.0);
    for _ in 0..octaves {
        let n = 1.0 - (noise(x, y) * 2.0 - 1.0).abs();
        let n = n * n;
        sum += n * amp * prev;
        prev = n;
        (x, y) = (x * 1.6 + y * 1.2 + 7.3, y * 1.6 - x * 1.2 + 3.1);
        amp *= 0.5;
    }
    sum
}

const BAYER: [[f32; 4]; 4] = [[0.0, 8.0, 2.0, 10.0], [12.0, 4.0, 14.0, 6.0], [3.0, 11.0, 1.0, 9.0], [15.0, 7.0, 13.0, 5.0]];

struct Peak {
    x: f32,
    z: f32,
    height: f32,
    radius: f32,
}

struct Canvas<'a> {
    w: usize,
    h: usize,
    zoom: usize,
    theme: &'a Theme,
    px: Vec<Rgb>,
}

impl<'a> Canvas<'a> {
    fn new(w: usize, h: usize, zoom: usize, theme: &'a Theme) -> Self {
        let (cw, ch) = (w.div_ceil(zoom), h.div_ceil(zoom));
        Canvas { w: cw, h: ch, zoom, theme, px: vec![theme.background; cw * ch] }
    }

    fn upscale(&self, w: usize, h: usize) -> Vec<u32> {
        (0..h)
            .flat_map(|y| (0..w).map(move |x| self.px[y / self.zoom * self.w + x / self.zoom].0))
            .collect()
    }

    /// Picks a tone between `stops` for `v` in 0..1 using ordered dithering.
    fn dither(&self, x: usize, y: usize, v: f32, stops: &[Rgb], steps: usize) -> Rgb {
        let q = ((v.clamp(0.0, 1.0) * steps as f32 + (BAYER[y % 4][x % 4] + 0.5) / 16.0 - 0.5).round() / steps as f32)
            .clamp(0.0, 1.0);
        let p = q * (stops.len() - 1) as f32;
        let i = (p as usize).min(stops.len() - 2);
        stops[i].mix(stops[i + 1], p - i as f32)
    }

    fn sky(&mut self, horizon: usize, tint: Rgb, amount: f32, stars: bool) {
        let bg = self.theme.background;
        for y in 0..horizon.min(self.h) {
            let t = (y as f32 / horizon as f32).powi(3) * amount;
            for x in 0..self.w {
                self.px[y * self.w + x] = self.dither(x, y, t, &[bg, tint], 24);
                if stars && hash(x as i32, y as i32 + 9000) > 0.9988 {
                    self.px[y * self.w + x] = bg.mix(self.theme.text, 0.25 + 0.5 * hash(y as i32, x as i32));
                }
            }
        }
    }

    /// Draws a height field front to back; `line` is the row the plain meets the mountains.
    fn mountains(&mut self, line: usize, peaks: &[Peak], rough: f32, stops: &[Rgb], contrast: f32) {
        let aspect = self.w as f32 / self.h as f32;
        let height = |x: f32, z: f32| {
            let mut base: f32 = 0.0;
            for p in peaks {
                let d = ((x - p.x).powi(2) + ((z - p.z) * 0.8).powi(2)).sqrt() / p.radius;
                // A concave flank gives the steep summit and spread-out foot.
                base = base.max(p.height * (1.0 - d).max(0.0).powf(1.25));
            }
            let foothills = 0.075 * ((z - 2.2) * 0.8).clamp(0.0, 1.0);
            let n = ridged(x * 3.4 + 11.0, z * 2.6 + 4.0, 7);
            base * (0.62 + 0.62 * n) + (foothills + rough * base.min(0.5)) * n
        };
        let scale = self.h as f32 * 1.0;
        for col in 0..self.w {
            let sx = (col as f32 / self.w as f32 - 0.5) * aspect;
            let mut top = line as f32;
            let mut z = 2.2f32;
            while z < 7.5 && top > 0.0 {
                let k = z / 4.0;
                let x = sx * k;
                let e = 0.012 * k;
                let ht = height(x, z);
                let y = line as f32 - ht / k * scale;
                if y < top {
                    let dx = (height(x + e, z) - height(x - e, z)) / (2.0 * e);
                    let dz = (height(x, z + e) - height(x, z - e)) / (2.0 * e);
                    let n = (dx * dx + dz * dz + 1.0).sqrt();
                    let lit = (dx * 0.75 - dz * 0.35 + 0.55) / n;
                    let haze = ((z - 3.0) / 6.0).clamp(0.0, 0.55);
                    // Fading the foot keeps the plain from glaring brighter than the summit.
                    let foot = (ht / 0.11).clamp(0.12, 1.0);
                    let v = (0.07 + lit.max(0.0).powf(1.7) * contrast) * (1.0 - haze) * foot;
                    let crest = if top - y > 1.5 { 0.16 } else { 0.0 };
                    let y0 = y.max(0.0) as usize;
                    for yy in y0..(top.ceil() as usize).min(self.h) {
                        let edge = if yy == y0 { crest } else { 0.0 };
                        self.px[yy * self.w + col] = self.dither(col, yy, v + edge, stops, 7);
                    }
                    top = y;
                }
                z += 0.012;
            }
        }
    }

    fn floor_grid(&mut self, line: usize, color: Rgb, vanish: f32) {
        let bg = self.theme.background;
        let depth = (self.h - line) as f32;
        let mut prev = i32::MAX;
        for y in line..self.h {
            let t = (y - line) as f32 / depth + 0.004;
            let z = 1.0 / t;
            let ring = (z * 2.4).floor() as i32;
            let across = ring != prev && t < 1.0;
            prev = ring;
            // Lines merge into a solid band at the horizon unless they fade out first.
            let glow = (0.22 + 0.75 * t).min(0.8) * (t * 9.0).min(1.0);
            let wx = |x: usize| (x as f32 - self.w as f32 * vanish) / self.h as f32 * z * 3.2;
            for x in 0..self.w {
                let along = wx(x).floor() != wx(x + 1).floor() && z < 26.0;
                let base = bg.mix(color, 0.04);
                self.px[y * self.w + x] = if across || along { bg.mix(color, glow * 0.75) } else { base };
            }
        }
    }

    fn peak(&mut self) {
        let t = self.theme;
        let line = self.h * 66 / 100;
        self.sky(line, t.second, 0.34, true);
        let bg = t.background;
        let stops = [bg.mix(t.second, 0.05), bg.mix(t.second, 0.5), t.accent.mix(bg, 0.25), t.text.mix(t.accent, 0.4)];
        self.mountains(
            line,
            &[
                Peak { x: 0.24, z: 4.4, height: 0.34, radius: 0.80 },
                Peak { x: -0.95, z: 5.4, height: 0.24, radius: 0.8 },
                Peak { x: 0.98, z: 5.2, height: 0.27, radius: 0.8 },
                Peak { x: -0.5, z: 6.2, height: 0.24, radius: 0.7 },
                Peak { x: 0.55, z: 6.4, height: 0.25, radius: 0.7 },
            ],
            0.10,
            &stops,
            0.95,
        );
        self.floor_grid(line, t.accent, 0.5);
    }

    fn sunset(&mut self) {
        let t = self.theme;
        let bg = t.background;
        let line = self.h * 60 / 100;
        self.sky(line, t.second, 0.42, true);
        let (cx, cy, r) = (self.w as f32 * 0.46, self.h as f32 * 0.335, self.h as f32 * 0.19);
        let hot = t.accent.mix(t.ansi[10], 0.7);
        for y in 0..line {
            for x in 0..self.w {
                let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
                let i = y * self.w + x;
                if d > r {
                    let halo = (1.0 - (d - r) / (r * 0.8)).max(0.0).powi(2) * 0.35;
                    if halo > 0.01 {
                        self.px[i] = self.px[i].mix(self.dither(x, y, halo, &[bg, t.accent], 12), 0.7);
                    }
                    continue;
                }
                let v = (y as f32 - (cy - r)) / (2.0 * r);
                // Gaps start at the equator and widen towards the bottom.
                let band = (v - 0.42) * 11.0;
                if band > 0.0 && band.fract() < 0.16 + band * 0.075 {
                    self.px[i] = bg.mix(t.second, 0.4);
                    continue;
                }
                self.px[i] = self.dither(x, y, v, &[hot, hot.mix(t.accent, 0.4), t.accent.mix(t.second, 0.45)], 9);
            }
        }
        let stops = [bg.mix(t.second, 0.08), bg.mix(t.second, 0.45), t.accent.mix(bg, 0.35), hot];
        self.mountains(
            line,
            &[
                Peak { x: 0.32, z: 4.0, height: 0.33, radius: 0.62 },
                Peak { x: 0.78, z: 4.6, height: 0.27, radius: 0.7 },
                Peak { x: -0.52, z: 4.3, height: 0.25, radius: 0.55 },
                Peak { x: -0.98, z: 5.0, height: 0.22, radius: 0.7 },
                Peak { x: -0.12, z: 4.2, height: 0.12, radius: 0.5 },
            ],
            0.14,
            &stops,
            0.95,
        );
        for y in line..self.h {
            let k = (y - line) as f32 / (self.h - line) as f32;
            let mirror = line - ((y - line) * 3 / 2).min(line - 1) - 1;
            for x in 0..self.w {
                let wob = ((noise(x as f32 * 0.03, y as f32 * 0.6) - 0.5) * (4.0 + 26.0 * k)) as isize;
                let sx = (x as isize + wob).clamp(0, self.w as isize - 1) as usize;
                let seen = self.px[mirror * self.w + sx];
                let ripple = noise(x as f32 * 0.045 + 40.0, y as f32 * 0.9);
                let v = (1.0 - k).powi(2) * if ripple > 0.42 { 0.42 } else { 0.10 };
                let c = bg.mix(seen, v);
                self.px[y * self.w + x] = if y == line { bg.mix(t.accent, 0.6) } else { c };
            }
        }
    }

    fn grid_scene(&mut self) {
        let t = self.theme;
        let line = self.h * 58 / 100;
        self.sky(line, t.surface.mix(t.second, 0.4), 0.9, true);
        self.floor_grid(line, t.accent, 0.5);
        for x in 0..self.w {
            self.px[line * self.w + x] = t.accent;
        }
    }
}

/// The ringed "N7" mark, centred above the scene.
fn draw_logo(out: &mut [u32], w: usize, h: usize, theme: &Theme, faded: bool) {
    let r = h as f32 * 0.095;
    let (cx, cy) = (w as f32 * if faded { 0.43 } else { 0.5 }, h as f32 * if faded { 0.16 } else { 0.30 });
    let Some(mut pm) = Pixmap::new(w as u32, h as u32) else { return };
    let paint = |c: Rgb, a: f32| {
        let [r, g, b] = c.parts();
        let mut p = Paint { anti_alias: true, ..Paint::default() };
        p.set_color(Color::from_rgba(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a).unwrap_or(Color::BLACK));
        p
    };
    if let Some(ring) = PathBuilder::from_circle(cx, cy, r) {
        for (width, a) in [(r * 0.26, 0.10), (r * 0.09, 0.85)] {
            let s = Stroke { width, ..Stroke::default() };
            pm.stroke_path(&ring, &paint(theme.accent, a), &s, Transform::identity(), None);
        }
    }
    // Letter outlines in units of the ring radius.
    let shapes: [&[(f32, f32)]; 2] = [
        &[
            (-0.52, 0.34), (-0.52, -0.34), (-0.31, -0.34), (-0.10, 0.02), (-0.10, -0.34), (0.08, -0.34), (0.08, 0.34),
            (-0.12, 0.34), (-0.34, -0.03), (-0.34, 0.34),
        ],
        &[(0.14, -0.34), (0.58, -0.34), (0.58, -0.16), (0.36, 0.34), (0.15, 0.34), (0.37, -0.16), (0.14, -0.16)],
    ];
    for pts in shapes {
        let mut pb = PathBuilder::new();
        for (i, (x, y)) in pts.iter().enumerate() {
            let (x, y) = (cx + x * r, cy + y * r);
            if i == 0 { pb.move_to(x, y) } else { pb.line_to(x, y) }
        }
        pb.close();
        if let Some(p) = pb.finish() {
            pm.fill_path(&p, &paint(theme.accent, 0.8), FillRule::Winding, Transform::identity(), None);
        }
    }
    for (dst, p) in out.iter_mut().zip(pm.pixels()) {
        if p.alpha() > 0 {
            let k = 255 - p.alpha() as u32;
            let ch = |s: u32, c: u8| (((*dst >> s & 255) * k + 127) / 255 + c as u32).min(255) << s;
            *dst = ch(16, p.red()) | ch(8, p.green()) | ch(0, p.blue());
        }
    }
}
