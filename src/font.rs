//! Terminus bitmap fonts plus procedurally drawn line, block and braille glyphs.
use std::{collections::HashMap, io::Read};

const SOURCES: &[(u16, &[u8], &[u8])] = &[
    (14, include_bytes!("../assets/fonts/ter-u14n.bdf.gz"), include_bytes!("../assets/fonts/ter-u14b.bdf.gz")),
    (16, include_bytes!("../assets/fonts/ter-u16n.bdf.gz"), include_bytes!("../assets/fonts/ter-u16b.bdf.gz")),
    (18, include_bytes!("../assets/fonts/ter-u18n.bdf.gz"), include_bytes!("../assets/fonts/ter-u18b.bdf.gz")),
    (20, include_bytes!("../assets/fonts/ter-u20n.bdf.gz"), include_bytes!("../assets/fonts/ter-u20b.bdf.gz")),
    (22, include_bytes!("../assets/fonts/ter-u22n.bdf.gz"), include_bytes!("../assets/fonts/ter-u22b.bdf.gz")),
    (24, include_bytes!("../assets/fonts/ter-u24n.bdf.gz"), include_bytes!("../assets/fonts/ter-u24b.bdf.gz")),
    (28, include_bytes!("../assets/fonts/ter-u28n.bdf.gz"), include_bytes!("../assets/fonts/ter-u28b.bdf.gz")),
    (32, include_bytes!("../assets/fonts/ter-u32n.bdf.gz"), include_bytes!("../assets/fonts/ter-u32b.bdf.gz")),
];

pub const SIZES: &[u16] = &[14, 16, 18, 20, 22, 24, 28, 32];

type Glyphs = HashMap<char, Vec<u32>>;

pub struct Font {
    pub w: usize,
    pub h: usize,
    normal: Glyphs,
    bold: Glyphs,
    synth: HashMap<char, Vec<u32>>,
}

impl Font {
    /// `size` 0 picks a size giving roughly 50 text rows on the given screen.
    pub fn load(size: u16, screen_h: usize) -> Font {
        let (size, scale) = if size != 0 {
            (size, 1)
        } else {
            match screen_h {
                0..=699 => (14, 1),
                700..=899 => (16, 1),
                900..=1023 => (18, 1),
                1024..=1199 => (20, 1),
                1200..=1399 => (24, 1),
                1400..=1799 => (28, 1),
                1800..=2399 => (20, 2),
                _ => (28, 2),
            }
        };
        let (_, n, b) = SOURCES.iter().find(|s| s.0 == size).unwrap_or(&SOURCES[3]);
        let (w, h, normal) = parse(n, scale);
        let (_, _, bold) = parse(b, scale);
        Font { w, h, normal, bold, synth: HashMap::new() }
    }

    /// One bit mask per pixel row; bit `w - 1` is the leftmost pixel.
    pub fn glyph(&mut self, ch: char, bold: bool) -> &[u32] {
        if is_synth(ch) {
            let (w, h) = (self.w, self.h);
            return self.synth.entry(ch).or_insert_with(|| synth(ch, w, h));
        }
        let ch = substitute(ch);
        let set = if bold { &self.bold } else { &self.normal };
        set.get(&ch).or_else(|| self.normal.get(&ch)).or_else(|| set.get(&'\u{fffd}')).map_or(&[], |g| g)
    }
}

fn substitute(ch: char) -> char {
    match ch {
        '\u{a0}' | '\u{2009}' | '\u{202f}' => ' ',
        '⏺' | '⬤' => '●',
        '❯' | '➜' => '›',
        '✓' | '✔' => '√',
        '✗' | '✘' | '❌' => '×',
        c => c,
    }
}

fn parse(gz: &[u8], scale: usize) -> (usize, usize, Glyphs) {
    let mut text = String::new();
    flate2::read::GzDecoder::new(gz).read_to_string(&mut text).expect("embedded font is valid");
    let (mut w, mut h) = (0, 0);
    let mut glyphs = Glyphs::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        if let Some(rest) = line.strip_prefix("FONTBOUNDINGBOX ") {
            let mut it = rest.split(' ').filter_map(|v| v.parse::<usize>().ok());
            (w, h) = (it.next().unwrap_or(8), it.next().unwrap_or(16));
        } else if let Some(code) = line.strip_prefix("ENCODING ") {
            lines.next(); // BBX: Terminus glyphs always fill the whole cell.
            let pad = w.div_ceil(8) * 8 - w;
            let mut rows = Vec::with_capacity(h * scale);
            for _ in 0..h {
                let raw = lines.next().and_then(|l| u32::from_str_radix(l, 16).ok()).unwrap_or(0) >> pad;
                let bits = if scale == 1 {
                    raw
                } else {
                    (0..w).fold(0, |acc, i| if raw >> i & 1 == 1 { acc | 0b11 << (2 * i) } else { acc })
                };
                rows.extend(std::iter::repeat_n(bits, scale));
            }
            if let Some(ch) = code.parse().ok().and_then(char::from_u32) {
                glyphs.insert(ch, rows);
            }
        }
    }
    (w * scale, h * scale, glyphs)
}

fn is_synth(ch: char) -> bool {
    line_arms(ch).is_some() || matches!(ch, '\u{2580}'..='\u{259f}' | '\u{2800}'..='\u{28ff}')
}

/// Weight of the arms up, right, down, left for the line characters drawn here.
fn line_arms(ch: char) -> Option<[u8; 4]> {
    Some(match ch {
        '─' | '╌' | '┄' => [0, 1, 0, 1],
        '│' | '╎' | '┆' => [1, 0, 1, 0],
        '┌' | '╭' => [0, 1, 1, 0],
        '┐' | '╮' => [0, 0, 1, 1],
        '└' | '╰' => [1, 1, 0, 0],
        '┘' | '╯' => [1, 0, 0, 1],
        '├' => [1, 1, 1, 0],
        '┤' => [1, 0, 1, 1],
        '┬' => [0, 1, 1, 1],
        '┴' => [1, 1, 0, 1],
        '┼' => [1, 1, 1, 1],
        '━' => [0, 2, 0, 2],
        '┃' => [2, 0, 2, 0],
        '┏' => [0, 2, 2, 0],
        '┓' => [0, 0, 2, 2],
        '┗' => [2, 2, 0, 0],
        '┛' => [2, 0, 0, 2],
        _ => return None,
    })
}

fn synth(ch: char, w: usize, h: usize) -> Vec<u32> {
    let mut rows = vec![0u32; h];
    let mut fill = |x0: usize, x1: usize, y0: usize, y1: usize| {
        for row in rows.iter_mut().take(y1.min(h)).skip(y0) {
            for x in x0..x1.min(w) {
                *row |= 1 << (w - 1 - x);
            }
        }
    };
    if let Some([u, r, d, l]) = line_arms(ch) {
        let thin = if h >= 20 { h / 10 } else { 1 };
        let t = |k: u8| thin * if k == 2 { 2 } else { 1 };
        let widest = t(u.max(r).max(d).max(l));
        let (cx, cy) = ((w - widest) / 2, (h - widest) / 2);
        for (weight, x0, x1, y0, y1) in [
            (u, cx, cx + t(u), 0, cy + widest),
            (d, cx, cx + t(d), cy, h),
            (l, 0, cx + widest, cy, cy + t(l)),
            (r, cx, w, cy, cy + t(r)),
        ] {
            if weight > 0 {
                fill(x0, x1, y0, y1);
            }
        }
        return rows;
    }
    let code = ch as u32;
    match code {
        0x2580 => fill(0, w, 0, h / 2),
        0x2581..=0x2588 => fill(0, w, h - h * (code as usize - 0x2580) / 8, h),
        0x2589..=0x258f => fill(0, w * (0x2590 - code as usize) / 8, 0, h),
        0x2590 => fill(w / 2, w, 0, h),
        0x2591..=0x2593 => {
            for (y, row) in rows.iter_mut().enumerate() {
                for x in 0..w {
                    let on = match code {
                        0x2591 => x % 2 == 0 && y % 2 == 0 && (x / 2 + y / 2) % 2 == 0,
                        0x2592 => (x + y) % 2 == 0,
                        _ => x % 2 == 0 || y % 2 == 0,
                    };
                    *row |= u32::from(on) << (w - 1 - x);
                }
            }
        }
        0x2594 => fill(0, w, 0, h.div_ceil(8)),
        0x2595 => fill(w - w.div_ceil(8), w, 0, h),
        0x2596..=0x259f => {
            // Bits: upper-left, upper-right, lower-left, lower-right.
            let q = [2, 1, 8, 11, 9, 14, 13, 4, 6, 7][code as usize - 0x2596];
            for (bit, x, y) in [(8, 0, 0), (4, 1, 0), (2, 0, 1), (1, 1, 1)] {
                if q & bit != 0 {
                    fill(x * w / 2, if x == 1 { w } else { w / 2 }, y * h / 2, if y == 1 { h } else { h / 2 });
                }
            }
        }
        _ => {
            let bits = code - 0x2800;
            for (i, (cx, cy)) in
                [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2), (0, 3), (1, 3)].into_iter().enumerate()
            {
                if bits >> i & 1 == 1 {
                    let s = (w / 4).max(1);
                    let x = w / 4 + cx * w / 2 - s / 2;
                    let y = h / 8 + cy * h / 4 - s / 2;
                    fill(x, x + s, y, y + s);
                }
            }
        }
    }
    rows
}
