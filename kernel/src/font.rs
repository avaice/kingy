use crate::{fontdata, glyph::glyph, graphics};

// 文字は UTF-8。FAT32 の system/fonts/font16.bin / font24.bin が読み込めていれば、そのフォントで描く。
// 倍率が 100% でなければ、それを掛けた大きさのもの（150% なら font24.bin と、font18.bin の2倍）を使う。
// なければ、ASCII だけの 5x7 のドット絵で描く（日本語は ? になる）
const BIG: usize = 24;   // 大きい文字の高さ
const SMALL: usize = 16; // 小さい文字の高さ
pub const LINE: usize = 30; // 大きい文字の行の高さ

// 5x7 のドット絵の大きさ
const SCALE: usize = 3;
const SMALL_SCALE: usize = 2;
const SPACE: usize = 1;

// 5x7 のドット絵で描く
fn draw_dots(x: usize, y: usize, c: u8, color: u8, scale: usize) {
    let rows = glyph(c);
    for (dy, row) in rows.iter().enumerate() {
        for dx in 0..5 {
            if row & (1 << (4 - dx)) != 0 {
                graphics::rect(x + dx * scale, y + dy * scale, scale, scale, color);
            }
        }
    }
}

// UTF-8 として読めないところは、まとめて1文字（�）として扱う
fn chars(text: &[u8]) -> impl Iterator<Item = (char, usize)> + '_ {
    text.utf8_chunks().flat_map(|chunk| {
        chunk
            .valid()
            .chars()
            .map(|c| (c, c.len_utf8()))
            .chain(chunk.invalid().first().map(|_| ('\u{FFFD}', chunk.invalid().len())))
    })
}

// 高さ size の c の字（画素数は倍率を掛けたもの）
fn baked(size: usize, c: char) -> Option<fontdata::Glyph> {
    let size = size * graphics::scale() / 100;
    fontdata::glyph(size, c).or_else(|| fontdata::glyph(size, '?'))
}

// c を描いて、次の字を描く位置までの幅を返す
fn draw_char(x: usize, y: usize, c: char, color: u8, size: usize, scale: usize) -> usize {
    if let Some(g) = baked(size, c) {
        graphics::draw_bits(x, y, g.width, g.height, g.bits, g.zoom, color);
        return g.width * g.zoom * 100 / graphics::scale();
    }
    draw_dots(x, y, if c.is_ascii() { c as u8 } else { b'?' }, color, scale);
    5 * scale + SPACE
}

fn char_width(c: char, size: usize, scale: usize) -> usize {
    match baked(size, c) {
        Some(g) => g.width * g.zoom * 100 / graphics::scale(),
        None => 5 * scale + SPACE,
    }
}

fn draw(x: usize, y: usize, text: &[u8], color: u8, size: usize, scale: usize) {
    let mut x = x;
    for (c, _) in chars(text) {
        x += draw_char(x, y, c, color, size, scale);
    }
}

pub fn draw_text(x: usize, y: usize, text: &[u8], color: u8) {
    draw(x, y, text, color, BIG, SCALE);
}

pub fn draw_small_text(x: usize, y: usize, text: &[u8], color: u8) {
    draw(x, y, text, color, SMALL, SMALL_SCALE);
}

pub fn text_width(text: &[u8]) -> usize {
    chars(text).map(|(c, _)| char_width(c, BIG, SCALE)).sum()
}

pub fn fit(text: &[u8], byte_limit: usize, width: usize, small: bool) -> (usize, usize) {
    let (size, scale) = if small { (SMALL, SMALL_SCALE) } else { (BIG, SCALE) };
    let mut bytes = 0;
    let mut pixels = 0;
    for (c, len) in chars(text) {
        let advance = char_width(c, size, scale);
        if bytes + len > byte_limit || pixels + advance > width {
            break;
        }
        bytes += len;
        pixels += advance;
    }
    (bytes, pixels)
}

// 数字を16進数で描く（16桁）
pub fn draw_hex(x: usize, y: usize, value: u64, color: u8) {
    let mut text = [0u8; 16];
    for i in 0..16 {
        let digit = ((value >> ((15 - i) * 4)) & 0xF) as u8; // 上の桁から4bitずつ取り出す
        text[i] = if digit < 10 { b'0' + digit } else { b'A' + (digit - 10) };
    }
    draw_text(x, y, &text, color);
}

// 数字を10進数で描く
pub fn draw_number(x: usize, y: usize, mut value: u64, color: u8) {
    let mut text = [0u8; 20];
    let mut i = text.len();
    loop {
        i -= 1;
        text[i] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    draw_text(x, y, &text[i..], color);
}
