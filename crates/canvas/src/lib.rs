//! メモリの上に描く画面。色の表と字の読み方は、カーネルと同じもの（shared/gfx.rs）を使う。
//! 座標は倍率 100% の画素。フォントは font16.bin（小）と font24.bin（大）。
#![cfg_attr(not(test), no_std)]

extern crate alloc;

#[path = "../../../shared/gfx.rs"]
mod gfx;
mod png;

pub use png::encode_png;

use alloc::vec;
use alloc::vec::Vec;

pub const SMALL: usize = 16; // 小さい文字の高さ
pub const BIG: usize = 24; // 大きい文字の高さ

/// フォントのファイル 1 つ
pub struct Face {
    data: Vec<u8>,
    pages: usize,
    size: usize,
}

impl Face {
    /// ファイル（font<size>.bin）の中身から作る。読めなければ None
    pub fn new(data: Vec<u8>, size: usize) -> Option<Face> {
        let pages = gfx::font_pages(&data, size)?;
        Some(Face { data, pages, size })
    }

    fn glyph(&self, c: char) -> Option<(&[u8], usize)> {
        gfx::font_glyph(&self.data, self.pages, self.size, c).or_else(|| gfx::font_glyph(&self.data, self.pages, self.size, '?'))
    }
}

#[derive(Default)]
pub struct Fonts {
    pub big: Option<Face>,
    pub small: Option<Face>,
}

pub struct Canvas {
    pub width: usize,
    pub height: usize,
    pixels: Vec<u32>,
    fonts: Fonts,
}

impl Canvas {
    pub fn new(width: usize, height: usize, fonts: Fonts) -> Self {
        Self { width, height, pixels: vec![0; width * height], fonts }
    }

    /// 1 画素 = 0x00RRGGBB。上の行から並ぶ
    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    /// 全体を覆う塗りつぶしか
    pub fn covers(&self, x: usize, y: usize, w: usize, h: usize) -> bool {
        x == 0 && y == 0 && w >= self.width && h >= self.height
    }

    pub fn rect(&mut self, x: usize, y: usize, w: usize, h: usize, color: u8) {
        let rgb = gfx::PALETTE[color as usize % gfx::PALETTE.len()];
        let right = x.saturating_add(w).min(self.width);
        let bottom = y.saturating_add(h).min(self.height);
        for py in y..bottom {
            if x < right {
                self.pixels[py * self.width + x..py * self.width + right].fill(rgb);
            }
        }
    }

    // 1 画素 1bit の絵を color で描く
    fn draw_bits(&mut self, x: usize, y: usize, w: usize, h: usize, bits: &[u8], color: u8) {
        if bits.len() < w.div_ceil(8) * h {
            return;
        }
        let fg = gfx::PALETTE[color as usize % gfx::PALETTE.len()];
        let right = x.saturating_add(w).min(self.width);
        let bottom = y.saturating_add(h).min(self.height);
        for py in y..bottom {
            for px in x..right {
                if gfx::font_bit(bits, w, px - x, py - y) {
                    self.pixels[py * self.width + px] = fg;
                }
            }
        }
    }

    /// 文字を描いて、描き終わった右端の x を返す
    pub fn text(&mut self, x: usize, y: usize, text: &str, color: u8, small: bool) -> usize {
        let mut x = x;
        for c in text.chars() {
            x += self.draw_char(x, y, c, color, small);
        }
        x
    }

    /// width に入る分のバイト数と幅（カーネルの fit_text と同じ。UTF-8 として読めないところは 1 文字として数える）
    pub fn fit(&self, text: &[u8], width: usize, small: bool) -> (usize, usize) {
        let (mut bytes, mut pixels) = (0, 0);
        for chunk in text.utf8_chunks() {
            let invalid = chunk.invalid().first().map(|_| ('\u{FFFD}', chunk.invalid().len()));
            for (c, len) in chunk.valid().chars().map(|c| (c, c.len_utf8())).chain(invalid) {
                let advance = self.char_width(c, small);
                if bytes + len > 256 || pixels + advance > width {
                    return (bytes, pixels);
                }
                bytes += len;
                pixels += advance;
            }
        }
        (bytes, pixels)
    }

    pub fn text_width(&self, text: &str, small: bool) -> usize {
        text.chars().map(|c| self.char_width(c, small)).sum()
    }

    fn face(&self, small: bool) -> Option<&Face> {
        if small { self.fonts.small.as_ref() } else { self.fonts.big.as_ref() }
    }

    fn char_width(&self, c: char, small: bool) -> usize {
        match self.face(small).and_then(|face| face.glyph(c)) {
            Some((_, width)) => width,
            None => fallback_width(c, small),
        }
    }

    fn draw_char(&mut self, x: usize, y: usize, c: char, color: u8, small: bool) -> usize {
        let size = if small { SMALL } else { BIG };
        let Some((bits, width)) = self.face(small).and_then(|face| face.glyph(c)).map(|(bits, width)| (bits.to_vec(), width)) else {
            return fallback_width(c, small);
        };
        self.draw_bits(x, y, width, size, &bits, color);
        width
    }
}

// フォントがないときは、字の幅だけ進める（絵は描かない）
fn fallback_width(c: char, small: bool) -> usize {
    let size = if small { SMALL } else { BIG };
    if c.is_ascii() { size / 2 } else { size }
}
