// カーネルの画面への描画と、ic の headless 実行（メモリの上への描画）で、同じ描き方をするためのもの。
// 色の表と、フォントのファイル（KFB1）の読み方

// 色番号 → 0x00RRGGBB（VGAの最初の16色と同じ）
pub const PALETTE: [u32; 16] = [
    0x000000, 0x0000AA, 0x00AA00, 0x00AAAA, 0xAA0000, 0xAA00AA, 0xAA5500, 0xAAAAAA,
    0x555555, 0x5555FF, 0x55FF55, 0x55FFFF, 0xFF5555, 0xFF55FF, 0xFFFF55, 0xFFFFFF,
];

// フォントのファイル font<サイズ>.bin（tools/bake_font.swift で作る）
//   0: "KFB1"  4: サイズ(2byte)  6: ページの数(2byte)
//   8: 上位8bitごとのページの番号（256 × 2byte。なければ 0xFFFF）
//   520: ページ（1つ 256 字 × 4byte。0 なら字なし。bit31 が立っていれば全角。残りは字の絵の位置）
//   字の絵は 1画素1bit。1行は (幅 + 7) / 8 バイトで、左の画素が上位
const HEADER: usize = 8;
const ROOT: usize = 256 * 2;
const PAGE: usize = 256 * 4;
const NO_PAGE: u16 = 0xFFFF;
const FULL: u32 = 0x8000_0000;

fn u16_at(bytes: &[u8], at: usize) -> usize {
    u16::from_le_bytes([bytes[at], bytes[at + 1]]) as usize
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

// フォントのファイルとして読めるなら、ページの数。size は、このファイルのはずの字の高さ
pub fn font_pages(data: &[u8], size: usize) -> Option<usize> {
    if data.len() < HEADER + ROOT {
        return None;
    }
    let pages = u16_at(data, 6);
    if &data[..4] != b"KFB1" || u16_at(data, 4) != size || data.len() < HEADER + ROOT + pages * PAGE {
        return None;
    }
    Some(pages)
}

// 高さ size の c の字の絵（1画素1bit）と、幅。字がなければ None
pub fn font_glyph(data: &[u8], pages: usize, size: usize, c: char) -> Option<(&[u8], usize)> {
    let cp = c as usize;
    if cp > 0xFFFF {
        return None;
    }
    let page = u16_at(data, HEADER + (cp >> 8) * 2) as u16;
    if page == NO_PAGE || page as usize >= pages {
        return None;
    }
    let entry = u32_at(data, HEADER + ROOT + page as usize * PAGE + (cp & 0xFF) * 4);
    if entry == 0 {
        return None;
    }
    let width = if entry & FULL != 0 { size } else { size / 2 };
    let start = (entry & !FULL) as usize;
    let bits = data.get(start..start + width.div_ceil(8) * size)?; // 壊れたファイルでも範囲の外は読まない
    Some((bits, width))
}

// 字の絵 bits（幅 width）の画素 (x, y) に色を置くか
pub fn font_bit(bits: &[u8], width: usize, x: usize, y: usize) -> bool {
    bits[y * width.div_ceil(8) + x / 8] & (0x80 >> (x % 8)) != 0
}
