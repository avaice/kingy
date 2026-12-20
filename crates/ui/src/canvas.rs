//! 画素のバッファに、部品で使う形と字を描く
use font::{Fonts, Target, UNIT};

use alloc::vec::Vec;

use crate::{Look, Point, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// 向き（矢印）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Up,
    Down,
    Right,
}

/// 絵。画素は 0xAARRGGBB で、左上から横に並ぶ
pub struct Icon {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}

/// 描く先。画素は 0x00RRGGBB で、左上から横に並び、1行が stride 個（new なら width 個）
pub struct Canvas<'a> {
    pixels: &'a mut [u32],
    width: i32,
    height: i32,
    stride: i32,
    clip: Rect,
    pub fonts: &'a mut Fonts,
    pub look: Look,
    /// キーボードで操作している間だけ、フォーカスの枠を描く
    pub keyboard: bool,
    pub(crate) hover: Option<u32>,
    pub(crate) accent: u32,
    pub(crate) flat: bool,
}

impl<'a> Canvas<'a> {
    pub fn new(pixels: &'a mut [u32], width: usize, height: usize, fonts: &'a mut Fonts, look: Look) -> Canvas<'a> {
        Canvas::with_stride(pixels, width, height, width, fonts, look)
    }

    /// 1行が stride 個（width 以上）で、左上の width × height だけを描く先にする
    pub fn with_stride(pixels: &'a mut [u32], width: usize, height: usize, stride: usize, fonts: &'a mut Fonts, look: Look) -> Canvas<'a> {
        let stride = stride.max(width);
        let rows = if pixels.len() < width { 0 } else { (pixels.len() - width) / stride.max(1) + 1 };
        let height = height.min(rows);
        let (width, height, stride) = (width as i32, height as i32, stride as i32);
        Canvas {
            pixels,
            width,
            height,
            stride,
            clip: Rect::new(0, 0, width, height),
            fonts,
            look,
            keyboard: false,
            hover: None,
            accent: crate::skin::ACCENT,
            flat: false,
        }
    }

    pub(crate) fn selection(&self) -> u32 {
        if self.accent == crate::skin::ACCENT { crate::skin::SELECT } else { crate::skin::mix(0xffffff, self.accent, 52) }
    }

    pub(crate) fn hot(&self, over: bool, rest: u32, hot: u32) -> u32 {
        crate::skin::mix(rest, hot, self.hover.unwrap_or(if over { 256 } else { 0 }))
    }

    // A one-pixel highlight and a shallow bevel, shared by push buttons,
    // drop-downs and slider thumbs. Leave the rounded outline untouched.
    pub(crate) fn bevel(&mut self, rect: Rect, face: u32) {
        if self.flat {
            return;
        }
        let line = self.look.line();
        let r = rect.inset(line);
        if r.w < 4 || r.h < 4 {
            return;
        }
        let mid = r.h / 2;
        for y in 1..r.h - 1 {
            let v = if y < mid {
                crate::skin::mix(face, 0xffffff, (180 - 110 * y / mid) as u32)
            } else {
                crate::skin::mix(face, 0, (10 * (r.h - y) / r.h) as u32)
            };
            self.fill(Rect::new(r.x + line, r.y + y, r.w - 2 * line, 1), v);
        }
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }

    /// この外には描かないようにする。前の範囲を返す
    /// 描く先の画素（1行が幅ぶん）
    pub fn pixels(&mut self) -> &mut [u32] {
        self.pixels
    }

    pub fn set_clip(&mut self, clip: Rect) -> Rect {
        core::mem::replace(&mut self.clip, clip.intersect(Rect::new(0, 0, self.width, self.height)))
    }

    /// 描く範囲を、今の範囲のうち rect の中だけに狭める。前の範囲を返す（set_clip で戻す）
    pub fn clip(&mut self, rect: Rect) -> Rect {
        let clip = rect.intersect(self.clip);
        core::mem::replace(&mut self.clip, clip)
    }

    pub fn fill(&mut self, rect: Rect, color: u32) {
        let rect = rect.intersect(self.clip);
        for y in rect.y..rect.bottom() {
            let row = (y * self.stride) as usize;
            self.pixels[row + rect.x as usize..row + rect.right() as usize].fill(color);
        }
    }

    // 濃さ cover（0〜256）で1画素を塗る
    fn put(&mut self, x: i32, y: i32, color: u32, cover: u32) {
        if cover == 0 || !self.clip.contains(Point { x, y }) {
            return;
        }
        let pixel = &mut self.pixels[(y * self.stride + x) as usize];
        let mix = |shift: u32| {
            let (from, to) = (*pixel >> shift & 0xff, color >> shift & 0xff);
            ((from * (256 - cover) + to * cover + 128) / 256) << shift
        };
        *pixel = mix(16) | mix(8) | mix(0);
    }

    /// 角を丸めた矩形を塗る。radius が辺の半分なら円になる
    pub fn round(&mut self, rect: Rect, radius: i32, color: u32) {
        let r = radius.min(rect.w / 2).min(rect.h / 2).max(0);
        for row in 0..rect.h {
            let y = rect.y + row;
            let j = row.min(rect.h - 1 - row);
            if j >= r {
                self.fill(Rect::new(rect.x, y, rect.w, 1), color);
                continue;
            }
            for i in 0..r {
                let cover = corner(r, i, j) * 16;
                self.put(rect.x + i, y, color, cover);
                self.put(rect.right() - 1 - i, y, color, cover);
            }
            self.fill(Rect::new(rect.x + r, y, rect.w - 2 * r, 1), color);
        }
    }

    /// 枠（太さ width）と面。面の上端には top の色の線が1本入る
    pub fn frame(&mut self, rect: Rect, radius: i32, width: i32, line: u32, face: u32, top: u32) {
        self.round(rect, radius, line);
        let inner = rect.inset(width);
        let radius = (radius - width).max(0);
        if top != face {
            self.round(inner, radius, top);
        }
        let edge = if top == face { 0 } else { self.look.line() };
        self.round(Rect::new(inner.x, inner.y + edge, inner.w, (inner.h - edge).max(0)), radius, face);
    }

    /// 点線の枠（フォーカス）
    pub fn dotted(&mut self, rect: Rect, color: u32) {
        let dot = self.look.line();
        let on = |at: i32| at / dot % 2 == 0;
        for x in (0..rect.w).step_by(dot as usize).filter(|&x| on(x)) {
            self.fill(Rect::new(rect.x + x, rect.y, dot, dot), color);
            self.fill(Rect::new(rect.x + x, rect.bottom() - dot, dot, dot), color);
        }
        for y in (0..rect.h).step_by(dot as usize).filter(|&y| on(y)) {
            self.fill(Rect::new(rect.x, rect.y + y, dot, dot), color);
            self.fill(Rect::new(rect.right() - dot, rect.y + y, dot, dot), color);
        }
    }

    /// 折れ線。点は origin からの距離で、等倍での 1/2 px。width は等倍での px
    pub fn stroke(&mut self, origin: Point, points: &[(i32, i32)], width: i32, color: u32) {
        // 画素の 1/8 を単位にして、1画素を 4×4 の点で調べる
        let scale = self.look.scale;
        let unit = |v: i32| v * 4 * scale / 100;
        let reach = (unit(width) as i64).pow(2); // 太さの半分の2乗
        let (mut x1, mut y1) = (0, 0);
        for &(x, y) in points {
            (x1, y1) = (x1.max(unit(x) / 8 + 2), y1.max(unit(y) / 8 + 2));
        }
        for py in 0..y1 {
            for px in 0..x1 {
                let mut cover = 0;
                for sample in 0..16 {
                    let p = ((px * 8 + sample % 4 * 2 + 1) as i64, (py * 8 + sample / 4 * 2 + 1) as i64);
                    let near = points.windows(2).any(|line| {
                        let a = (unit(line[0].0) as i64, unit(line[0].1) as i64);
                        let b = (unit(line[1].0) as i64, unit(line[1].1) as i64);
                        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                        let square = (dx * dx + dy * dy).max(1); // 線の長さの2乗
                        let along = ((p.0 - a.0) * dx + (p.1 - a.1) * dy).clamp(0, square);
                        // 線の上のいちばん近い点からのずれ（square 倍）
                        let (ox, oy) = ((p.0 - a.0) * square - dx * along, (p.1 - a.1) * square - dy * along);
                        ox * ox + oy * oy <= reach * square * square
                    });
                    cover += near as u32;
                }
                self.put(origin.x + px, origin.y + py, color, cover * 16);
            }
        }
    }

    /// チェックの印（等倍で 10×10）。origin は左上
    pub fn check(&mut self, origin: Point, color: u32) {
        self.stroke(origin, &[(3, 10), (8, 15), (17, 5)], 2, color);
    }

    /// 三角の矢印（等倍で 8×4。右向きは 4×8）を rect の中央に描く
    pub fn arrow(&mut self, rect: Rect, way: Way, color: u32) {
        let height = self.look.px(4).max(1);
        if way == Way::Right {
            // 下向きを左へ 90 度回した形（4×8）
            let (x, y) = (rect.x + (rect.w - height) / 2, rect.y + rect.h / 2);
            for column in 0..height {
                let half = height - column;
                self.fill(Rect::new(x + column, y - half, 1, 2 * half), color);
            }
            return;
        }
        let (x, y) = (rect.x + rect.w / 2, rect.y + (rect.h - height) / 2);
        for row in 0..height {
            let half = if way == Way::Down { height - row } else { row + 1 };
            self.fill(Rect::new(x - half, y + row, 2 * half, 1), color);
        }
    }

    /// 絵を倍率に合わせて（画素をそのまま大きくして）描く。opacity は 0〜256
    pub fn icon(&mut self, at: Point, icon: &Icon, opacity: u32) {
        let (width, height) = (self.look.px(icon.width as i32), self.look.px(icon.height as i32));
        for y in 0..height {
            for x in 0..width {
                let source = (y as usize * icon.height / height as usize) * icon.width
                    + x as usize * icon.width / width as usize;
                let Some(&pixel) = icon.pixels.get(source) else { return };
                let alpha = pixel >> 24;
                self.put(at.x + x, at.y + y, pixel, (alpha + (alpha >> 7)) * opacity / 256);
            }
        }
    }

    /// draw が描いても、角丸の四隅（半径 radius）は元のまま残す。枠の内側を、角からはみ出さずに塗るときに使う
    pub fn keep_corners(&mut self, rect: Rect, radius: i32, draw: impl FnOnce(&mut Canvas)) {
        const MAX: i32 = 8;
        let r = radius.clamp(0, MAX);
        let corners = [
            (rect.x, rect.y),
            (rect.right() - r, rect.y),
            (rect.x, rect.bottom() - r),
            (rect.right() - r, rect.bottom() - r),
        ];
        let inside = Rect::new(0, 0, self.width, self.height);
        let mut saved = [0u32; (4 * MAX * MAX) as usize];
        let mut each = |canvas: &mut Canvas, f: &mut dyn FnMut(&mut u32, &mut u32)| {
            let mut slots = saved.iter_mut();
            for (x, y) in corners {
                for point in (0..r * r).map(|i| Point { x: x + i % r, y: y + i / r }) {
                    let slot = slots.next().unwrap();
                    if inside.contains(point) {
                        f(slot, &mut canvas.pixels[(point.y * canvas.stride + point.x) as usize]);
                    }
                }
            }
        };
        each(self, &mut |slot, pixel| *slot = *pixel);
        draw(self);
        each(self, &mut |slot, pixel| *pixel = *slot);
    }

    /// 字の幅（画素）
    pub fn text_width(&self, text: &str) -> i32 {
        text_width(self.fonts, self.look, text)
    }

    /// rect の中に、縦は中央にそろえて字を描く。はみ出た分は描かない
    pub fn text(&mut self, rect: Rect, align: Align, color: u32, text: &str) {
        let x = match align {
            Align::Left => rect.x,
            Align::Center => rect.x + (rect.w - self.text_width(text)) / 2,
            Align::Right => rect.right() - self.text_width(text),
        };
        self.draw(x * UNIT, rect, rect.intersect(self.clip), color, text);
    }

    /// x から右へ、縦は band の中央にそろえて字を描く。タブは空白4つ分あける。横は今の描く範囲まで描く
    pub fn run(&mut self, x: i32, band: Rect, color: u32, text: &str) {
        let mut x = x * UNIT;
        for (index, part) in text.split('\t').enumerate() {
            if index > 0 {
                x += 4 * self.fonts.advance(self.look.font, ' ');
            }
            x = self.draw(x, band, self.clip, color, part);
        }
    }

    // x（1/64 px）から字を描き、次の字の x を返す。縦は band の中央
    fn draw(&mut self, x: i32, band: Rect, clip: Rect, color: u32, text: &str) -> i32 {
        let metrics = self.fonts.metrics(self.look.font);
        let height = (metrics.ascent + metrics.descent + UNIT - 1) / UNIT;
        let baseline = band.y + (band.h - height) / 2 + (metrics.ascent + UNIT / 2) / UNIT;
        let mut target = Target {
            pixels: self.pixels,
            width: self.width as usize,
            height: self.height as usize,
            stride: self.stride as usize,
            clip: font::Rect { x0: clip.x, y0: clip.y, x1: clip.right(), y1: clip.bottom() },
        };
        self.fonts.draw(&mut target, self.look.font, x, baseline, color, text)
    }
}

pub(crate) fn text_width(fonts: &Fonts, look: Look, text: &str) -> i32 {
    (fonts.width(look.font, text) + UNIT - 1) / UNIT
}

// 半径 r の角で、角から横に i・縦に j 進んだ画素が円の内側に入る割合（0〜16）
fn corner(r: i32, i: i32, j: i32) -> u32 {
    let mut cover = 0;
    for sample in 0..16 {
        let (x, y) = (8 * (r - i) - (sample % 4 * 2 + 1), 8 * (r - j) - (sample / 4 * 2 + 1));
        cover += (x * x + y * y <= 64 * r * r) as u32;
    }
    cover
}
