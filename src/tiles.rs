//! Cell-sized pixel tiles addressed through private-use characters.
//!
//! Icons and images are placed in the Ratatui buffer as ordinary cells, so window
//! stacking, clipping and damage tracking apply to them without special cases.
use crate::icons::Icon;
use ratatui::{buffer::Buffer, layout::Rect, style::Style};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

const FIRST: u32 = 0xF_0000;
const IMAGES: u32 = 0x10_0000;
const LAST: u32 = 0x10_FFF0;

#[derive(Clone)]
pub enum Tile {
    /// Coverage mask tinted with the cell foreground.
    Mask(Rc<[u8]>),
    /// Opaque `0xRRGGBB` pixels.
    Color(Rc<[u32]>),
}

struct Store {
    cell: (usize, usize),
    text_mode: bool,
    next_icon: u32,
    next_image: u32,
    icons: HashMap<(Icon, u16, u16), u32>,
    tiles: HashMap<u32, Tile>,
}

thread_local! {
    static STORE: RefCell<Store> = RefCell::new(Store {
        cell: (10, 20), text_mode: false, next_icon: FIRST, next_image: IMAGES,
        icons: HashMap::new(), tiles: HashMap::new(),
    });
}

/// Sets the pixel size of a cell and drops tiles made for another size.
pub fn configure(cell: (usize, usize), text_mode: bool) {
    STORE.with_borrow_mut(|s| {
        if s.cell != cell || s.text_mode != text_mode {
            s.cell = cell;
            s.text_mode = text_mode;
            s.icons.clear();
            s.tiles.clear();
        }
    });
}

pub fn cell_size() -> (usize, usize) {
    STORE.with_borrow(|s| s.cell)
}

pub fn get(ch: char) -> Option<Tile> {
    let id = ch as u32;
    (FIRST..=LAST).contains(&id).then(|| STORE.with_borrow(|s| s.tiles.get(&id).cloned())).flatten()
}

pub fn is_tile(ch: char) -> bool {
    (FIRST..=LAST).contains(&(ch as u32))
}

fn split<T: Copy + Default>(px: &[T], w: usize, cols: usize, rows: usize, cell: (usize, usize)) -> Vec<Rc<[T]>> {
    let (cw, ch) = cell;
    let mut out = Vec::with_capacity(cols * rows);
    for r in 0..rows {
        for c in 0..cols {
            let mut tile = Vec::with_capacity(cw * ch);
            for y in 0..ch {
                let start = (r * ch + y) * w + c * cw;
                tile.extend_from_slice(&px[start..start + cw]);
            }
            out.push(tile.into());
        }
    }
    out
}

/// Draws an icon scaled to `area`; one-row icons degrade to a text glyph in text mode.
pub fn draw_icon(buf: &mut Buffer, area: Rect, icon: Icon, style: Style) {
    let clip = area.intersection(buf.area);
    if clip.is_empty() {
        return;
    }
    let base = STORE.with_borrow_mut(|s| {
        if s.text_mode && area.height == 1 {
            return None;
        }
        let key = (icon, area.width, area.height);
        if let Some(&b) = s.icons.get(&key) {
            return Some(b);
        }
        let (cols, rows) = (area.width as usize, area.height as usize);
        let (w, h) = (cols * s.cell.0, rows * s.cell.1);
        let mask = crate::icons::rasterize(icon, w, h);
        let base = s.next_icon;
        for (i, t) in split(&mask, w, cols, rows, s.cell).into_iter().enumerate() {
            s.tiles.insert(base + i as u32, Tile::Mask(t));
        }
        s.next_icon += (cols * rows) as u32;
        s.icons.insert(key, base);
        Some(base)
    });
    let Some(base) = base else {
        buf.set_stringn(area.x, area.y, icon.text(), area.width as usize, style);
        return;
    };
    place(buf, area, clip, base, style);
}

fn place(buf: &mut Buffer, area: Rect, clip: Rect, base: u32, style: Style) {
    for y in clip.top()..clip.bottom() {
        for x in clip.left()..clip.right() {
            let id = base + (y - area.y) as u32 * area.width as u32 + (x - area.x) as u32;
            if let Some(c) = char::from_u32(id) {
                buf[(x, y)].set_char(c).set_style(style);
            }
        }
    }
}

/// An image cut into tiles for a fixed cell area.
pub struct TiledImage {
    base: u32,
    pub cols: u16,
    pub rows: u16,
}

impl TiledImage {
    /// `px` must hold `cols * cell_w` by `rows * cell_h` pixels.
    pub fn new(px: &[u32], cols: u16, rows: u16) -> TiledImage {
        STORE.with_borrow_mut(|s| {
            let n = cols as u32 * rows as u32;
            if s.next_image + n > LAST {
                s.next_image = IMAGES;
            }
            let base = s.next_image;
            // Fresh ids on every upload keep Ratatui's cell diff aware of new pixels.
            s.next_image += n;
            let w = cols as usize * s.cell.0;
            for (i, t) in split(px, w, cols as usize, rows as usize, s.cell).into_iter().enumerate() {
                s.tiles.insert(base + i as u32, Tile::Color(t));
            }
            TiledImage { base, cols, rows }
        })
    }

    pub fn draw(&self, buf: &mut Buffer, x: u16, y: u16) {
        let area = Rect::new(x, y, self.cols, self.rows);
        place(buf, area, area.intersection(buf.area), self.base, Style::new());
    }
}

impl Drop for TiledImage {
    fn drop(&mut self) {
        let (base, n) = (self.base, self.cols as u32 * self.rows as u32);
        let _ = STORE.try_with(|s| {
            if let Ok(mut s) = s.try_borrow_mut() {
                (base..base + n).for_each(|id| {
                    s.tiles.remove(&id);
                });
            }
        });
    }
}
