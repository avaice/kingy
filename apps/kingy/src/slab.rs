// 小さいメモリの貸し出し。大きさごとに分けた区画（スラブ）から、数えずにすぐ出す
//   スラブは SLAB byte で、番地も SLAB の倍数。先頭に Head を置き、残りを同じ大きさの枠に切る
//   枠がすべて返ったスラブは、大もとに返す（大きさごとに 1 つは残す）
use core::alloc::Layout;
use core::ptr::null_mut;

pub const SLAB: usize = 32 * 1024;
pub const MAX: usize = 1024; // これより大きいものは扱わない
const ALIGN: usize = 16;
const CLASSES: usize = 24;
const SIZES: [u16; CLASSES] = [16, 32, 48, 64, 80, 96, 112, 128, 144, 160, 176, 192, 208, 224, 240, 256, 320, 384, 448, 512, 640, 768, 896, 1024];

// スラブをもらう先・返す先
pub trait Backing {
    fn alloc(&mut self, layout: Layout) -> *mut u8;
    fn dealloc(&mut self, ptr: *mut u8, layout: Layout);
}

#[repr(C, align(16))]
struct Head {
    next: *mut Head,
    prev: *mut Head,
    free: *mut u8, // 返ってきた枠（先頭の 8 byte で次をつなぐ）
    bump: u32,     // まだ一度も貸していない所（スラブの先頭から）
    used: u16,
    class: u8,
    listed: bool, // 空きのあるスラブの列に入っている
}

const HEAD: usize = core::mem::size_of::<Head>();

pub struct Slabs {
    partial: [*mut Head; CLASSES], // 空きのあるスラブ
    idle: usize,                   // スラブの中で、貸していない量
}

// 何番の大きさか。扱わないなら None
pub fn class_of(layout: &Layout) -> Option<usize> {
    let size = layout.size();
    if size > MAX || layout.align() > ALIGN {
        return None;
    }
    if size <= 256 {
        return Some(size.max(1).div_ceil(16) - 1);
    }
    let n = size - 1;
    let bits = (usize::BITS - n.leading_zeros()) as usize; // 9 か 10
    Some(16 + (bits - 9) * 4 + (n >> (bits - 3)) - 4)
}

fn slab_layout() -> Layout {
    unsafe { Layout::from_size_align_unchecked(SLAB, SLAB) }
}

impl Slabs {
    pub const fn new() -> Slabs {
        Slabs { partial: [null_mut(); CLASSES], idle: 0 }
    }

    // スラブの中で貸していない量
    pub fn idle(&self) -> usize {
        self.idle
    }

    unsafe fn link(&mut self, s: *mut Head) {
        unsafe {
            let class = (*s).class as usize;
            let first = self.partial[class];
            (*s).prev = null_mut();
            (*s).next = first;
            if !first.is_null() {
                (*first).prev = s;
            }
            self.partial[class] = s;
            (*s).listed = true;
        }
    }

    unsafe fn unlink(&mut self, s: *mut Head) {
        unsafe {
            let (prev, next) = ((*s).prev, (*s).next);
            if prev.is_null() {
                self.partial[(*s).class as usize] = next;
            } else {
                (*prev).next = next;
            }
            if !next.is_null() {
                (*next).prev = prev;
            }
            (*s).listed = false;
        }
    }

    pub unsafe fn alloc(&mut self, class: usize, backing: &mut impl Backing) -> *mut u8 {
        unsafe {
            let size = SIZES[class] as usize;
            let mut s = self.partial[class];
            if s.is_null() {
                s = backing.alloc(slab_layout()) as *mut Head;
                if s.is_null() {
                    return null_mut();
                }
                s.write(Head { next: null_mut(), prev: null_mut(), free: null_mut(), bump: HEAD as u32, used: 0, class: class as u8, listed: false });
                self.idle += SLAB;
                self.link(s);
            }
            let ptr = if (*s).free.is_null() {
                let ptr = (s as *mut u8).add((*s).bump as usize);
                (*s).bump += size as u32;
                ptr
            } else {
                let ptr = (*s).free;
                (*s).free = *(ptr as *mut *mut u8);
                ptr
            };
            (*s).used += 1;
            self.idle -= size;
            if (*s).free.is_null() && (*s).bump as usize + size > SLAB {
                self.unlink(s); // 満杯
            }
            ptr
        }
    }

    pub unsafe fn dealloc(&mut self, ptr: *mut u8, class: usize, backing: &mut impl Backing) {
        unsafe {
            let size = SIZES[class] as usize;
            let s = (ptr as usize & !(SLAB - 1)) as *mut Head;
            *(ptr as *mut *mut u8) = (*s).free;
            (*s).free = ptr;
            (*s).used -= 1;
            self.idle += size;
            if !(*s).listed {
                self.link(s);
            }
            // 全部返ったスラブは大もとに返す。ほかに空きのあるスラブがなければ残す
            if (*s).used == 0 && !((*s).prev.is_null() && (*s).next.is_null()) {
                self.unlink(s);
                self.idle -= SLAB;
                backing.dealloc(s as *mut u8, slab_layout());
            }
        }
    }
}
