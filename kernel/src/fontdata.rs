// FAT32 の font<サイズ>.bin（tools/bake_font.swift で作る）を読み込んで、字のビットマップを引く
use crate::{fat32::Fat32, memory};

// 焼いてある大きさ。倍率を掛けた大きさ（150% なら 24 と 36、200% なら 32 と 48）がなければ、半分の大きさの字を2倍にする。
// それもなければ、焼いてある中でそれより小さい一番大きいものを使う（125% の 20 と 30 は 18 と 24）
const SIZES: [usize; 3] = [16, 18, 24];
const FILES: [&[u8]; 3] = [b"system/fonts/font16.bin", b"system/fonts/font18.bin", b"system/fonts/font24.bin"];

#[path = "../../shared/gfx.rs"]
mod gfx;

#[derive(Clone, Copy)]
struct Face {
    data: &'static [u8],
    pages: usize,
}

static mut FACES: [Option<Face>; 3] = [None; 3];

pub struct Glyph {
    pub bits: &'static [u8], // 1画素1bit
    pub width: usize,        // bits の幅と高さ
    pub height: usize,
    pub zoom: usize, // 描くときの倍率（1 か 2）
}

// 高さ size の字に使う (FILES の番号, 倍率)
fn source(size: usize) -> Option<(usize, usize)> {
    let at = |size| SIZES.iter().position(|&s| s == size);
    at(size)
        .map(|i| (i, 1))
        .or_else(|| at(size / 2).filter(|_| size % 2 == 0).map(|i| (i, 2)))
        .or_else(|| SIZES.iter().rposition(|&s| s <= size).map(|i| (i, 1)))
}

// 倍率 scale（%）で使うフォントを、system/fonts/ からメモリに読み込む。なければそのサイズは使わない
pub fn load(fs: &Fat32, scale: usize) {
    let faces = unsafe { &mut *(&raw mut FACES) };
    for size in [16 * scale / 100, 24 * scale / 100] {
        if let Some((i, _)) = source(size)
            && faces[i].is_none()
        {
            faces[i] = load_one(fs, FILES[i], SIZES[i]);
        }
    }
}

fn load_one(fs: &Fat32, name: &[u8], size: usize) -> Option<Face> {
    let entry = fs.open(name).filter(|e| !e.dir)?;
    let len = entry.size as usize;
    if len < 8 {
        return None;
    }
    let pages = len.div_ceil(memory::PAGE_SIZE);
    let addr = memory::alloc_contiguous(pages)?;
    let buf = unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, pages * memory::PAGE_SIZE) };
    fs.read_file(&entry, buf)?;
    let data: &'static [u8] = unsafe { core::slice::from_raw_parts(addr as *const u8, len) };

    let page_count = gfx::font_pages(data, size)?;
    Some(Face { data, pages: page_count })
}

// 高さ size の c の字。そのサイズが読み込めていなかったり、字がなかったりしたら None
pub fn glyph(size: usize, c: char) -> Option<Glyph> {
    let (index, zoom) = source(size)?;
    let face = unsafe { (*(&raw const FACES))[index] }?;
    let (bits, width) = gfx::font_glyph(face.data, face.pages, SIZES[index], c)?;
    Some(Glyph { bits, width, height: SIZES[index], zoom })
}
