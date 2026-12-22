// スクリーンショット。キーが押されたときの画面の絵を控えておき、シェルが SCREENSHOT で受け取る。
// 控えの形（u32 はリトルエンディアン）: 種類、幅、高さ、窓の数、窓の x・y・幅・高さ（手前から）、RGBA の画素
use crate::{desktop, graphics, log, memory, process};

pub enum Kind {
    Screen, // 全画面
    Select, // 窓か範囲をユーザーが選ぶ
}

const HEADER: usize = 4; // 窓の並びの前の u32 の数
const MAX_WINDOWS: usize = 64;

struct Shot {
    addr: usize,
    pages: usize,
    len: usize,
}

static mut SHOT: Option<Shot> = None;

fn shot() -> &'static mut Option<Shot> {
    unsafe { &mut *(&raw mut SHOT) }
}

// 割り込みを止めた状態で呼ぶ
pub fn take(kind: Kind) {
    if process::at_home() {
        return;
    }
    clear();
    let Some(pixels) = graphics::composed() else { return };
    let count = desktop::window_areas().take(MAX_WINDOWS).count();
    let words = HEADER + 4 * count + pixels.len();
    let pages = (words * 4).div_ceil(memory::PAGE_SIZE);
    let Some(addr) = memory::alloc_contiguous(pages) else {
        return log::line(&[log::Part::Text(b"screenshot: out of memory")]);
    };
    let out = unsafe { core::slice::from_raw_parts_mut(addr as *mut u32, words) };
    out[..HEADER].copy_from_slice(&[kind as u32, graphics::pixel_width() as u32, graphics::pixel_height() as u32, count as u32]);
    let (areas, rgba) = out[HEADER..].split_at_mut(4 * count);
    for (slot, area) in areas.chunks_exact_mut(4).zip(desktop::window_areas()) {
        slot.copy_from_slice(&[area.x as u32, area.y as u32, area.w as u32, area.h as u32]);
    }
    for (to, &from) in rgba.iter_mut().zip(pixels) {
        *to = u32::from_le_bytes([(from >> 16) as u8, (from >> 8) as u8, from as u8, 255]);
    }
    *shot() = Some(Shot { addr, pages, len: words * 4 });
}

// 控えを buf に写して、大きさを返す。控えがなければ 0。buf に入りきれば、控えは消える
pub fn read(buf: &mut [u8]) -> usize {
    let Some(Shot { addr, len, .. }) = *shot() else { return 0 };
    if buf.len() >= len {
        buf[..len].copy_from_slice(unsafe { core::slice::from_raw_parts(addr as *const u8, len) });
        clear();
    }
    len
}

fn clear() {
    if let Some(Shot { addr, pages, .. }) = shot().take() {
        process::free_pages(addr, pages);
    }
}
