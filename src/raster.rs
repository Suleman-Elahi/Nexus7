//! Ratatui backend that paints cells into a pixel frame and applies the CRT effect.
use crate::{
    font::Font,
    theme::Theme,
    tiles::{self, Tile},
    wallpaper,
};
use ratatui::{
    backend::{Backend, ClearType, WindowSize},
    buffer::Cell,
    layout::{Position, Size},
    style::{Color, Modifier},
};
use std::convert::Infallible;

/// Glow is computed on blocks of this many pixels.
const BLOCK: usize = 4;
/// Reach of the glow in blocks.
const REACH: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PxRect {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
}

impl PxRect {
    fn union(self, o: PxRect) -> PxRect {
        PxRect { x0: self.x0.min(o.x0), y0: self.y0.min(o.y0), x1: self.x1.max(o.x1), y1: self.y1.max(o.y1) }
    }
    fn area(self) -> usize {
        (self.x1 - self.x0) * (self.y1 - self.y0)
    }
}

#[derive(Clone, Copy, Default)]
struct Fx {
    glow: bool,
    scanlines: bool,
    vignette: bool,
}

pub struct Raster {
    pub w: usize,
    pub h: usize,
    pub font: Font,
    font_size: u16,
    theme: Theme,
    fx: Fx,
    wall_key: String,
    wall: Vec<u32>,
    /// Unfiltered picture.
    scene: Vec<u32>,
    /// Picture as sent to the screen.
    pub out: Vec<u32>,
    low: Vec<[u16; 3]>,
    glow: Vec<[u16; 3]>,
    vx: Vec<u32>,
    vy: Vec<u32>,
    inset: Vec<usize>,
    damage: Vec<PxRect>,
    cursor: Option<(usize, usize)>,
    drawn_cursor: Option<(usize, usize)>,
}

impl Raster {
    pub fn new(w: usize, h: usize, theme: &Theme, cfg: &crate::config::Config) -> Raster {
        let mut r = Raster {
            w: 0,
            h: 0,
            font: Font::load(cfg.font_size, h),
            font_size: cfg.font_size,
            theme: theme.clone(),
            fx: Fx::default(),
            wall_key: String::new(),
            wall: vec![],
            scene: vec![],
            out: vec![],
            low: vec![],
            glow: vec![],
            vx: vec![],
            vy: vec![],
            inset: vec![],
            damage: vec![],
            cursor: None,
            drawn_cursor: None,
        };
        r.configure(w, h, theme, cfg);
        r
    }

    /// Applies size, theme or effect changes. The caller must repaint every cell afterwards.
    pub fn configure(&mut self, w: usize, h: usize, theme: &Theme, cfg: &crate::config::Config) {
        if (w, h) != (self.w, self.h) || cfg.font_size != self.font_size {
            self.font = Font::load(cfg.font_size, h);
            self.font_size = cfg.font_size;
            (self.w, self.h) = (w, h);
            self.scene = vec![0; w * h];
            self.out = vec![0; w * h];
            let n = w.div_ceil(BLOCK) * h.div_ceil(BLOCK);
            self.low = vec![[0; 3]; n];
            self.glow = vec![[0; 3]; n];
        }
        self.theme = theme.clone();
        self.fx = Fx {
            glow: cfg.crt_effect && !cfg.pixel_perfect,
            scanlines: cfg.scanlines,
            vignette: cfg.crt_effect,
        };
        let falloff = |i: usize, n: usize| {
            let d = (i as f32 / n as f32 - 0.5).abs() * 2.0;
            ((1.0 - 0.28 * d.powi(4)) * 256.0) as u32
        };
        self.vx = (0..w).map(|x| if self.fx.vignette { falloff(x, w) } else { 256 }).collect();
        self.vy = (0..h).map(|y| if self.fx.vignette { falloff(y, h) } else { 256 }).collect();
        let radius = if self.fx.vignette { self.font.h as f32 * 0.8 } else { 0.0 };
        self.inset = (0..h)
            .map(|y| {
                let dy = radius - (y.min(h - 1 - y) as f32 + 0.5);
                if dy > 0.0 { (radius - (radius * radius - dy * dy).max(0.0).sqrt()) as usize } else { 0 }
            })
            .collect();
        tiles::configure((self.font.w, self.font.h), false);
        let key = format!("{w}x{h}:{}:{theme:?}", cfg.wallpaper);
        if key != self.wall_key {
            self.wall = wallpaper::render(w, h, theme, &cfg.wallpaper);
            self.wall_key = key;
        }
        self.scene.copy_from_slice(&self.wall);
        self.damage_all();
    }

    pub fn damage_all(&mut self) {
        self.damage = vec![PxRect { x0: 0, y0: 0, x1: self.w, y1: self.h }];
    }

    pub fn cols(&self) -> u16 {
        (self.w / self.font.w) as u16
    }
    pub fn rows(&self) -> u16 {
        (self.h / self.font.h) as u16
    }

    /// Pixel offset of the cell grid, which is centred when the screen is not a multiple of the cell.
    pub fn origin(&self) -> (usize, usize) {
        ((self.w % self.font.w) / 2, (self.h % self.font.h) / 2)
    }

    pub fn cell_at(&self, px: usize, py: usize) -> (u16, u16) {
        let (ox, oy) = self.origin();
        let c = (px.saturating_sub(ox) / self.font.w) as u16;
        let r = (py.saturating_sub(oy) / self.font.h) as u16;
        (c.min(self.cols().saturating_sub(1)), r.min(self.rows().saturating_sub(1)))
    }

    pub fn set_cursor_px(&mut self, pos: Option<(usize, usize)>) {
        self.cursor = pos;
    }

    fn resolve(&self, c: Color, fallback: u32) -> u32 {
        match c {
            Color::Rgb(r, g, b) => (r as u32) << 16 | (g as u32) << 8 | b as u32,
            _ => fallback,
        }
    }

    fn paint(&mut self, col: u16, row: u16, cell: &Cell) {
        let (cw, ch) = (self.font.w, self.font.h);
        let (ox, oy) = self.origin();
        let (px, py) = (ox + col as usize * cw, oy + row as usize * ch);
        if px + cw > self.w || py + ch > self.h {
            return;
        }
        let mut fg = self.resolve(cell.fg, self.theme.text.0);
        let mut bg = match cell.bg {
            Color::Reset => None,
            c => Some(self.resolve(c, self.theme.surface.0)),
        };
        if cell.modifier.contains(Modifier::REVERSED) {
            let old = bg.unwrap_or(self.theme.background.0);
            bg = Some(fg);
            fg = old;
        }
        for y in py..py + ch {
            let line = &mut self.scene[y * self.w + px..][..cw];
            match bg {
                Some(c) => line.fill(c),
                None => line.copy_from_slice(&self.wall[y * self.w + px..][..cw]),
            }
        }
        let c = cell.symbol().chars().next().unwrap_or(' ');
        match tiles::get(c) {
            Some(Tile::Color(t)) => {
                for y in 0..ch {
                    self.scene[(py + y) * self.w + px..][..cw].copy_from_slice(&t[y * cw..][..cw]);
                }
            }
            Some(Tile::Mask(t)) => {
                for y in 0..ch {
                    let line = &mut self.scene[(py + y) * self.w + px..][..cw];
                    for (p, &a) in line.iter_mut().zip(&t[y * cw..][..cw]) {
                        *p = blend(*p, fg, a as u32);
                    }
                }
            }
            None if c != ' ' && !tiles::is_tile(c) => {
                let bold = cell.modifier.contains(Modifier::BOLD);
                let w = self.w;
                for (y, &bits) in self.font.glyph(c, bold).iter().take(ch).enumerate() {
                    let mut bits = bits;
                    let line = (py + y) * w + px;
                    while bits != 0 {
                        let b = bits.trailing_zeros() as usize;
                        self.scene[line + cw - 1 - b] = fg;
                        bits &= bits - 1;
                    }
                }
            }
            None => {}
        }
        let mut rule = |y: usize| {
            let t = (ch / 16).max(1);
            for yy in y..(y + t).min(ch) {
                self.scene[(py + yy) * self.w + px..][..cw].fill(fg);
            }
        };
        if cell.modifier.contains(Modifier::UNDERLINED) {
            rule(ch - ch / 8);
        }
        if cell.modifier.contains(Modifier::CROSSED_OUT) {
            rule(ch / 2);
        }
        self.add_damage(PxRect { x0: px, y0: py, x1: px + cw, y1: py + ch });
    }

    fn add_damage(&mut self, r: PxRect) {
        if let Some(last) = self.damage.last_mut() {
            let u = last.union(r);
            // Neighbouring cells join the current span; distant ones start a new rectangle.
            if u.area() <= last.area() + r.area() + 4 * self.font.w * self.font.h {
                *last = u;
                return;
            }
        }
        self.damage.push(r);
    }

    /// Filters everything that changed into `out` and returns the changed rectangles.
    pub fn compose(&mut self) -> Vec<PxRect> {
        let mut rects = std::mem::take(&mut self.damage);
        if rects.len() > 24 {
            let all = rects.iter().copied().reduce(PxRect::union);
            rects = all.into_iter().collect();
        }
        let mut done: Vec<PxRect> = Vec::with_capacity(rects.len() + 2);
        for r in rects {
            done.push(if self.fx.glow { self.update_glow(r) } else { r });
        }
        if self.cursor != self.drawn_cursor || !done.is_empty() {
            for c in [self.drawn_cursor, self.cursor].into_iter().flatten() {
                let s = self.font.h;
                done.push(PxRect { x0: c.0, y0: c.1, x1: (c.0 + s).min(self.w), y1: (c.1 + s).min(self.h) });
            }
        }
        done.retain(|r| r.x0 < r.x1 && r.y0 < r.y1);
        for r in &done {
            self.filter(*r);
        }
        self.draw_cursor();
        self.drawn_cursor = self.cursor;
        done
    }

    fn update_glow(&mut self, r: PxRect) -> PxRect {
        let (w, h) = (self.w, self.h);
        let (bw, bh) = (w.div_ceil(BLOCK), h.div_ceil(BLOCK));
        let (bx0, by0, bx1, by1) = (r.x0 / BLOCK, r.y0 / BLOCK, r.x1.div_ceil(BLOCK), r.y1.div_ceil(BLOCK));
        for by in by0..by1 {
            for bx in bx0..bx1 {
                let (x1, y1) = (((bx + 1) * BLOCK).min(w), ((by + 1) * BLOCK).min(h));
                let mut sum = [0u32; 3];
                for y in by * BLOCK..y1 {
                    for &p in &self.scene[y * w + bx * BLOCK..y * w + x1] {
                        sum[0] += p >> 16 & 255;
                        sum[1] += p >> 8 & 255;
                        sum[2] += p & 255;
                    }
                }
                self.low[by * bw + bx] = sum.map(|v| v as u16);
            }
        }
        let gx0 = bx0.saturating_sub(REACH);
        let gy0 = by0.saturating_sub(REACH);
        let gx1 = (bx1 + REACH).min(bw);
        let gy1 = (by1 + REACH).min(bh);
        const K: [u32; 2 * REACH + 1] = [1, 2, 3, 4, 3, 2, 1];
        let ty0 = gy0.saturating_sub(REACH);
        let ty1 = (gy1 + REACH).min(bh);
        let gw = gx1 - gx0;
        let mut tmp = vec![[0u32; 3]; gw * (ty1 - ty0)];
        for y in ty0..ty1 {
            let line = &self.low[y * bw..(y + 1) * bw];
            for x in gx0..gx1 {
                let mut acc = [0u32; 3];
                for (i, k) in K.iter().enumerate() {
                    let v = line[(x + i).saturating_sub(REACH).min(bw - 1)];
                    for c in 0..3 {
                        acc[c] += v[c] as u32 * k;
                    }
                }
                tmp[(y - ty0) * gw + x - gx0] = acc;
            }
        }
        for y in gy0..gy1 {
            for x in 0..gw {
                let mut acc = [0u32; 3];
                for (i, k) in K.iter().enumerate() {
                    let yy = (y + i).saturating_sub(REACH).min(bh - 1);
                    let v = tmp[(yy - ty0) * gw + x];
                    for c in 0..3 {
                        acc[c] += v[c] * k;
                    }
                }
                // Kernel weight 16 x 16, block sum of 16 pixels: >>8 leaves 16x the mean.
                self.glow[y * bw + gx0 + x] = acc.map(|v| (v >> 8) as u16);
            }
        }
        // Interpolation reads the neighbouring block, so repaint half a block further out.
        PxRect {
            x0: (gx0 * BLOCK).saturating_sub(BLOCK),
            y0: (gy0 * BLOCK).saturating_sub(BLOCK),
            x1: (gx1 * BLOCK + BLOCK).min(w),
            y1: (gy1 * BLOCK + BLOCK).min(h),
        }
    }

    fn filter(&mut self, r: PxRect) {
        let w = self.w;
        let mut out = std::mem::take(&mut self.out);
        let rows = &mut out[r.y0 * w..r.y1 * w];
        let threads = if r.area() > 300_000 {
            std::thread::available_parallelism().map_or(1, |n| n.get().min(4))
        } else {
            1
        };
        if threads == 1 {
            self.filter_rows(r, r.y0, rows);
        } else {
            let per = (r.y1 - r.y0).div_ceil(threads);
            std::thread::scope(|s| {
                for (i, chunk) in rows.chunks_mut(per * w).enumerate() {
                    let this = &*self;
                    s.spawn(move || this.filter_rows(r, r.y0 + i * per, chunk));
                }
            });
        }
        self.out = out;
    }

    fn filter_rows(&self, r: PxRect, y0: usize, rows: &mut [u32]) {
        let w = self.w;
        let (bw, bh) = (w.div_ceil(BLOCK), self.h.div_ceil(BLOCK));
        let mut soft = vec![[0u32; 3]; bw + 1];
        let (b0, b1) = ((r.x0 / BLOCK).saturating_sub(1), (r.x1 / BLOCK + 1).min(bw));
        let line_h = (self.font.h / 16).max(1);
        for (i, line) in rows.chunks_exact_mut(w).enumerate() {
            let y = y0 + i;
            let src = &self.scene[y * w..(y + 1) * w];
            let mut gain = self.vy[y];
            if self.fx.scanlines && y / line_h % 3 == 2 {
                gain = gain * 176 / 256;
            }
            if self.fx.glow {
                let pos = (2 * y + 1) as isize - BLOCK as isize;
                let by = pos.div_euclid(2 * BLOCK as isize);
                let fy = pos.rem_euclid(2 * BLOCK as isize) as u32;
                let top = by.max(0) as usize * bw;
                let bot = ((by + 1) as usize).min(bh - 1) * bw;
                for x in b0..b1 {
                    let (a, b) = (self.glow[top + x], self.glow[bot + x]);
                    for c in 0..3 {
                        soft[x][c] = (a[c] as u32 * (8 - fy) + b[c] as u32 * fy) >> 3;
                    }
                }
                soft[b1] = soft[b1 - 1];
            }
            let inset = self.inset[y];
            for x in r.x0..r.x1 {
                if x < inset || x >= w - inset {
                    line[x] = 0;
                    continue;
                }
                let p = src[x];
                let (mut cr, mut cg, mut cb) = (p >> 16 & 255, p >> 8 & 255, p & 255);
                if self.fx.glow {
                    let pos = (2 * x + 1) as isize - BLOCK as isize;
                    let bx = pos.div_euclid(2 * BLOCK as isize);
                    let fx = pos.rem_euclid(2 * BLOCK as isize) as u32;
                    let (a, b) = (soft[bx.max(0) as usize], soft[(bx + 1) as usize]);
                    // Adds about 45% of the blurred light.
                    let g = |i: usize| (a[i] * (8 - fx) + b[i] * fx) * 58 >> 14;
                    cr += g(0);
                    cg += g(1);
                    cb += g(2);
                }
                let k = gain * self.vx[x];
                let f = |v: u32| (v * k >> 16).min(255);
                line[x] = f(cr) << 16 | f(cg) << 8 | f(cb);
            }
        }
    }

    fn draw_cursor(&mut self) {
        let Some((cx, cy)) = self.cursor else { return };
        const SHAPE: [&str; 16] = [
            "#", "##", "#.#", "#..#", "#...#", "#....#", "#.....#", "#......#", "#.......#", "#........#", "#.....####",
            "#..#..#", "#.# #..#", "##  #..#", "#    #..#", "      ##",
        ];
        let s = (self.font.h / 20).max(1);
        let (ink, edge) = (self.theme.text.mix(crate::theme::Rgb(0xffffff), 0.4).0, 0);
        for (y, row) in SHAPE.iter().enumerate() {
            for (x, c) in row.bytes().enumerate().filter(|c| c.1 != b' ') {
                for yy in cy + y * s..(cy + (y + 1) * s).min(self.h) {
                    for xx in cx + x * s..(cx + (x + 1) * s).min(self.w) {
                        self.out[yy * self.w + xx] = if c == b'#' { edge } else { ink };
                    }
                }
            }
        }
    }
}

fn blend(dst: u32, src: u32, a: u32) -> u32 {
    let a = a + (a >> 7);
    let rb = (dst & 0xff00ff) * (256 - a) + (src & 0xff00ff) * a;
    let g = (dst & 0x00ff00) * (256 - a) + (src & 0x00ff00) * a;
    (rb >> 8 & 0xff00ff) | (g >> 8 & 0x00ff00)
}

impl Backend for Raster {
    type Error = Infallible;

    fn draw<'a, I: Iterator<Item = (u16, u16, &'a Cell)>>(&mut self, content: I) -> Result<(), Infallible> {
        for (x, y, cell) in content {
            self.paint(x, y, cell);
        }
        Ok(())
    }
    fn hide_cursor(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
    fn show_cursor(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
    fn get_cursor_position(&mut self) -> Result<Position, Infallible> {
        Ok(Position::ORIGIN)
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, _: P) -> Result<(), Infallible> {
        Ok(())
    }
    fn clear(&mut self) -> Result<(), Infallible> {
        self.scene.copy_from_slice(&self.wall);
        self.damage_all();
        Ok(())
    }
    fn clear_region(&mut self, _: ClearType) -> Result<(), Infallible> {
        self.clear()
    }
    fn size(&self) -> Result<Size, Infallible> {
        Ok(Size::new(self.cols(), self.rows()))
    }
    fn window_size(&mut self) -> Result<WindowSize, Infallible> {
        Ok(WindowSize { columns_rows: self.size()?, pixels: Size::new(self.w as u16, self.h as u16) })
    }
    fn flush(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

