//! 物理メモリの割り当てと、プロセスごとのページ表
use abi::{PAGE, USER_END, USER_START};
use core::ptr::addr_of_mut;

/// 物理メモリはカーネルの番地にそのまま見える。256MB まで使う
const LIMIT: u32 = 256 << 20;
const FRAMES: usize = (LIMIT / PAGE) as usize;

const PRESENT: u32 = 1;
const WRITE: u32 = 2;
const USER: u32 = 4;
const LARGE: u32 = 0x80;
const GLOBAL: u32 = 0x100;
/// そのプロセスだけのページ（終わるときに空ける）
const OWNED: u32 = 0x200;

static mut USED: [u32; FRAMES / 32] = [!0; FRAMES / 32];
static mut HINT: usize = 0;

fn used() -> &'static mut [u32; FRAMES / 32] {
    unsafe { &mut *addr_of_mut!(USED) }
}

pub fn init(start: u32, end: u32) {
    for frame in start.div_ceil(PAGE)..end.min(LIMIT) / PAGE {
        used()[frame as usize / 32] &= !(1 << (frame % 32));
    }
}

/// 続いたページを 0 で埋めて返す
pub fn alloc(pages: u32) -> Option<u32> {
    let free = |f: usize| used()[f / 32] & 1 << (f % 32) == 0;
    let search = |from: usize, to: usize| {
        let mut run = 0;
        for f in from..to {
            run = if free(f) { run + 1 } else { 0 };
            if run == pages as usize {
                return Some(f + 1 - run);
            }
        }
        None
    };
    if pages == 0 || pages as usize > FRAMES {
        return None;
    }
    let hint = unsafe { HINT };
    let first = search(hint, FRAMES).or_else(|| search(0, FRAMES))?;
    for f in first..first + pages as usize {
        used()[f / 32] |= 1 << (f % 32);
    }
    unsafe { HINT = first + pages as usize };
    let address = first as u32 * PAGE;
    unsafe { core::ptr::write_bytes(address as *mut u8, 0, (pages * PAGE) as usize) };
    Some(address)
}

pub fn free(address: u32, pages: u32) {
    for f in address / PAGE..address / PAGE + pages {
        used()[f as usize / 32] &= !(1 << (f % 32));
    }
}

pub fn free_pages() -> u32 {
    used().iter().map(|w| w.count_zeros()).sum()
}

fn table(address: u32) -> &'static mut [u32; 1024] {
    unsafe { &mut *(address as *mut [u32; 1024]) }
}

/// ページディレクトリの番地
#[derive(Clone, Copy, PartialEq)]
pub struct Space(pub u32);

impl Space {
    pub fn new() -> Option<Space> {
        let directory = alloc(1)?;
        for i in 0..(LIMIT >> 22) {
            table(directory)[i as usize] = i << 22 | GLOBAL | LARGE | WRITE | PRESENT;
        }
        Some(Space(directory))
    }

    fn entry(self, address: u32, create: bool) -> Option<&'static mut u32> {
        let slot = &mut table(self.0)[address as usize >> 22];
        if *slot & PRESENT == 0 {
            if !create {
                return None;
            }
            *slot = alloc(1)? | USER | WRITE | PRESENT;
        }
        Some(&mut table(*slot & !0xFFF)[address as usize >> 12 & 1023])
    }

    /// 空いている番地だけに割り当てる
    pub fn map(self, address: u32, physical: u32, pages: u32, write: bool, owned: bool) -> bool {
        let Some(end) = pages.checked_mul(PAGE).and_then(|n| address.checked_add(n)) else { return false };
        if address % PAGE != 0 || address < USER_START || end > USER_END || pages == 0 {
            return false;
        }
        for i in 0..pages {
            match self.entry(address + i * PAGE, true) {
                Some(entry) if *entry & PRESENT == 0 => {
                    let flags = if write { WRITE } else { 0 } | if owned { OWNED } else { 0 };
                    *entry = physical + i * PAGE | flags | USER | PRESENT;
                }
                _ => {
                    self.unmap(address, i);
                    return false;
                }
            }
        }
        true
    }

    pub fn unmap(self, address: u32, pages: u32) {
        for i in 0..pages {
            if let Some(entry) = self.entry(address + i * PAGE, false) {
                *entry = 0;
            }
        }
    }

    pub fn destroy(self) {
        for slot in &table(self.0)[USER_START as usize >> 22..USER_END as usize >> 22] {
            if slot & PRESENT != 0 {
                for entry in table(slot & !0xFFF).iter().filter(|e| *e & (OWNED | PRESENT) == OWNED | PRESENT) {
                    free(entry & !0xFFF, 1);
                }
                free(slot & !0xFFF, 1);
            }
        }
        free(self.0, 1);
    }

    /// ELF を読み込み、入口の番地を返す。書けて実行できる部分は断る
    pub fn load(self, elf: &[u8]) -> Option<u32> {
        let half = |at: usize| Some(u16::from_le_bytes(elf.get(at..at + 2)?.try_into().ok()?) as usize);
        let word = |at: usize| Some(u32::from_le_bytes(elf.get(at..at + 4)?.try_into().ok()?));
        if elf.get(..5)? != b"\x7fELF\x01" {
            return None;
        }
        let headers = word(28)? as usize;
        for i in 0..half(44)? {
            let at = headers + i * half(42)?;
            if word(at)? != 1 || word(at + 20)? == 0 {
                continue;
            }
            let (offset, address, size, total, flags) =
                (word(at + 4)?, word(at + 8)?, word(at + 16)?, word(at + 20)?, word(at + 24)?);
            if flags & 3 == 3 || size > total {
                return None;
            }
            let data = elf.get(offset as usize..offset.checked_add(size)? as usize)?;
            let first = address & !(PAGE - 1);
            // 書けない部分は、カーネルにある 1 つを全部のプロセスで共有する
            let physical = data.as_ptr() as u32 - (address - first);
            if flags & 2 == 0 && size == total && physical % PAGE == 0 {
                if !self.map(first, physical, (address - first + total).div_ceil(PAGE), false, false) {
                    return None;
                }
                continue;
            }
            for page in 0..(address - first).checked_add(total)?.div_ceil(PAGE) {
                let frame = alloc(1)?;
                if !self.map(first.checked_add(page * PAGE)?, frame, 1, flags & 2 != 0, true) {
                    free(frame, 1);
                    return None;
                }
                let target = unsafe { core::slice::from_raw_parts_mut(frame as *mut u8, PAGE as usize) };
                let skip = (address - first) as usize;
                let from = (page * PAGE) as usize;
                for (n, byte) in target.iter_mut().enumerate() {
                    if let Some(b) = (from + n).checked_sub(skip).and_then(|n| data.get(n)) {
                        *byte = *b;
                    }
                }
            }
        }
        word(24)
    }
}
