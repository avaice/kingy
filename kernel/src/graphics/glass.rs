// Only the compositor calls these routines, with interrupts disabled.
// Never read VRAM: the backing store also excludes the software cursor.
use super::*;
use crate::memory::{self, PAGE_SIZE};

pub use super::filter::mix;
use super::filter::sweep;

// Each slot holds source and filtered pixels for one strip. Compare the actual
// background, including windows below, before reuse. No hash collisions and
// no dependency on a client reporting damage in the right coordinate system.
struct Cache {
    addr: usize,
    pages: usize,
    key: Option<(usize, usize, usize, usize)>,
}
impl Drop for Cache {
    fn drop(&mut self) {
        for page in 0..self.pages {
            memory::free(self.addr + page * PAGE_SIZE);
        }
    }
}
static mut TITLES: [Option<Cache>; 4] = [const { None }; 4];

pub fn discard_cache() {
    unsafe { *(&raw mut TITLES) = [const { None }; 4] }
}

fn rows(pixels: &mut [u32], width: usize, area: Rect) -> impl Iterator<Item = &mut [u32]> {
    pixels
        .chunks_exact_mut(width)
        .skip(area.y)
        .take(area.h)
        .map(move |row| &mut row[area.x..area.right()])
}
enum Lookup<'a> {
    Hit,
    Miss(&'a mut [u32]),
    Bypass,
}
fn cache<'a>(
    slot: &'a mut Option<Cache>,
    area: Rect,
    step: usize,
    radius: usize,
    pixels: &mut [u32],
    width: usize,
) -> Lookup<'a> {
    let len = area.w * area.h;
    if len > 65536 {
        return Lookup::Bypass;
    }
    let pages = (len * 8).div_ceil(PAGE_SIZE);
    if slot.as_ref().is_none_or(|entry| entry.pages < pages) {
        *slot = None;
        let Some(addr) = memory::alloc_contiguous(pages) else {
            return Lookup::Bypass;
        };
        *slot = Some(Cache {
            addr,
            pages,
            key: None,
        });
    }
    let Some(entry) = slot else {
        return Lookup::Bypass;
    };
    let key = (area.w, area.h, step, radius);
    let (input, output) =
        unsafe { core::slice::from_raw_parts_mut(entry.addr as *mut u32, 2 * len) }
            .split_at_mut(len);
    if entry.key == Some(key)
        && rows(pixels, width, area)
            .zip(input.chunks_exact(area.w))
            .all(|(a, b)| a == b)
    {
        for (dst, src) in rows(pixels, width, area).zip(output.chunks_exact(area.w)) {
            dst.copy_from_slice(src)
        }
        return Lookup::Hit;
    }
    for (src, dst) in rows(pixels, width, area).zip(input.chunks_exact_mut(area.w)) {
        dst.copy_from_slice(src)
    }
    entry.key = Some(key);
    Lookup::Miss(output)
}

// 上の角の半径 corner（画素）の丸の外は、ぼかさずに残す
pub fn blur(task: usize, title: Rect, full: bool, corner: usize) {
    let Some(area) = clip(title.x, title.y, title.right(), title.bottom()) else {
        return;
    };
    let base = unsafe { CANVAS };
    if base == 0 || unsafe { CANVAS_IS_APP } {
        return;
    }
    let w = pixel_width();
    let pixels = unsafe { core::slice::from_raw_parts_mut(base as *mut u32, w * pixel_height()) };
    let mut saved = [0u32; 512]; // 半径 32 画素までの、左右の角の丸の外
    let corners = corner_pixels(title, corner, area, w);
    for (slot, i) in saved.iter_mut().zip(corners.clone()) {
        *slot = pixels[i];
    }
    filter(task, area, full, pixels, w);
    for (slot, i) in saved.iter().zip(corners) {
        pixels[i] = *slot;
    }
}

// 上の左右の角で、丸の外にある画素の番地
fn corner_pixels(title: Rect, corner: usize, area: Rect, w: usize) -> impl Iterator<Item = usize> + Clone {
    let r = corner.min(32).min(title.w / 2).min(title.h);
    let shift = unsafe { SHIFT };
    (0..r * r)
        .map(move |k| (k % r, k / r))
        .filter(move |&(i, j)| outside_corner(i, j, r))
        .flat_map(move |(i, j)| [(title.x + i, title.y + j), (title.right() - 1 - i, title.y + j)])
        .filter_map(move |(x, y)| x.checked_sub(shift).map(|x| (x, y)))
        .filter(move |&(x, y)| area.contains(x, y))
        .map(move |(x, y)| y * w + x)
}

fn filter(task: usize, area: Rect, full: bool, pixels: &mut [u32], w: usize) {
    let step = if full { 1 } else { 2 };
    let radius = px(if full { 6 } else { 5 });
    let slots = unsafe { &mut *(&raw mut TITLES) };
    let lookup = cache(&mut slots[task % 4], area, step, radius, pixels, w);
    if matches!(lookup, Lookup::Hit) {
        return;
    }
    for y in (area.y..area.bottom()).step_by(step) {
        sweep(&mut pixels[y * w + area.x..], area.w, 1, radius, step);
    }
    for x in area.x..area.right() {
        sweep(&mut pixels[area.y * w + x..], area.h, w, radius, step);
    }
    if let Lookup::Miss(out) = lookup {
        for (src, dst) in rows(pixels, w, area).zip(out.chunks_exact_mut(area.w)) {
            dst.copy_from_slice(src)
        }
    }
}

// A snapshot owns its pages even when the application exits mid-transition.
// One scratch scanline lets us composite directly to the output while keeping
// the background intact for the next frame.
pub struct Snapshot {
    addr: usize,
    pages: usize,
    size: (usize, usize),
    area: Rect,
}
impl Drop for Snapshot {
    fn drop(&mut self) {
        for i in 0..self.pages {
            memory::free(self.addr + i * PAGE_SIZE);
        }
    }
}
impl Snapshot {
    pub fn capture(area: Rect) -> Option<Self> {
        let (base, pages) = unsafe { COMPOSITION }?;
        let size = (pixel_width(), pixel_height());
        let area = area.intersect(Rect::new(0, 0, size.0, size.1))?;
        if area.w * area.h > 2_621_440 || pages * PAGE_SIZE < screen_size() {
            return None;
        }
        let pages = ((area.w * area.h + size.0) * 4).div_ceil(PAGE_SIZE);
        let addr = memory::alloc_contiguous(pages)?;
        for y in 0..area.h {
            unsafe {
                core::ptr::copy_nonoverlapping(
                    (base + ((area.y + y) * size.0 + area.x) * 4) as *const u32,
                    (addr + y * area.w * 4) as *mut u32,
                    area.w,
                )
            }
        }
        Some(Self {
            addr,
            pages,
            size,
            area,
        })
    }
    pub fn render(&self, previous: Rect, dest: Rect, t: u32) -> bool {
        let Some((base, _)) = (unsafe { COMPOSITION }) else {
            return false;
        };
        if self.size != (pixel_width(), pixel_height()) || dest.w == 0 || dest.h == 0 {
            return false;
        }
        let w = self.size.0;
        let Some(area) = dest
            .union(previous)
            .intersect(Rect::new(0, 0, w, self.size.1))
        else {
            return false;
        };
        let line = self.addr + 4 * self.area.w * self.area.h;
        let row = unsafe { core::slice::from_raw_parts_mut(line as *mut u32, w) };
        let dx = (self.area.w << 16) / dest.w;
        for y in area.y..area.bottom() {
            let bg = base + y * w * 4;
            if y < dest.y || y >= dest.bottom() {
                put_row(bg, y, area.x, area.right());
                continue;
            }
            let sy = (y - dest.y) * self.area.h / dest.h;
            let src = unsafe {
                core::slice::from_raw_parts(
                    (self.addr as *const u32).add(sy * self.area.w),
                    self.area.w,
                )
            };
            let back = unsafe { core::slice::from_raw_parts(bg as *const u32, w) };
            let right = dest.right().min(w);
            if area.x < dest.x {
                put_row(bg, y, area.x, dest.x.min(w))
            }
            for x in dest.x..right {
                row[x] = mix(back[x], src[((x - dest.x) * dx) >> 16], t);
            }
            if dest.x < right {
                put_row(line, y, dest.x, right)
            }
            if right < area.right() {
                put_row(bg, y, right, area.right())
            }
        }
        true
    }
}
