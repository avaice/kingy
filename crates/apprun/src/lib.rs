pub mod host;
pub mod script;
mod services;
mod window;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

// 小さいものの確保している量を数える
// BIG 以上は Kingy と同じく番地だけ予約して、さわったページだけを数える（apps/kingy/src/heap.rs）
struct Counting;
pub static CUR: AtomicUsize = AtomicUsize::new(0);

const BIG: usize = 256 << 10;
const PAGE: usize = 4096;
const MAP_FIXED: i32 = 0x10;

// MAP_PRIVATE | MAP_ANON。値は OS ごとに違う
#[cfg(target_os = "macos")]
const PRIVATE_ANON: i32 = 0x1002;
#[cfg(not(target_os = "macos"))]
const PRIVATE_ANON: i32 = 0x22;

unsafe extern "C" {
    fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut u8;
    fn munmap(addr: *mut u8, len: usize) -> i32;
    fn mprotect(addr: *mut u8, len: usize, prot: i32) -> i32;
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn getpid() -> i32;
    fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut u64) -> i32;
}

fn big(l: &Layout) -> bool {
    l.size() >= BIG && l.align() <= PAGE
}

fn map(addr: *mut u8, len: usize, flags: i32) -> *mut u8 {
    // PROT_READ | PROT_WRITE
    let p = unsafe { mmap(addr, len, 3, PRIVATE_ANON | flags, -1, 0) };
    if p as isize == -1 { std::ptr::null_mut() } else { p }
}

/// いま実際に使っているメモリ（byte）
#[cfg(target_os = "macos")]
pub fn resident() -> usize {
    // rusage_info_v0 の ri_phys_footprint は、16 byte の uuid のあとの 7 番目
    let mut info = [0u64; 16];
    unsafe { proc_pid_rusage(getpid(), 0, info.as_mut_ptr()) };
    info[9] as usize
}

/// いま実際に使っているメモリ（byte）。Linux では RSS なので、Mac の値とは比べられない
#[cfg(not(target_os = "macos"))]
pub fn resident() -> usize {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    statm.split_whitespace().nth(1).and_then(|n| n.parse::<usize>().ok()).unwrap_or(0) * PAGE
}

/// 0 で埋まった領域を予約して、先頭を返す
pub fn reserve(len: usize) -> Option<usize> {
    let p = map(std::ptr::null_mut(), len, 0);
    (!p.is_null()).then_some(p as usize)
}

pub fn release(addr: usize, len: usize) -> bool {
    unsafe { munmap(addr as *mut u8, len) == 0 }
}

/// 実行だけ（on）か、読み書きだけに切り替える
pub fn executable(addr: usize, len: usize, on: bool) -> bool {
    // PROT_READ | PROT_EXEC、PROT_READ | PROT_WRITE
    unsafe { mprotect(addr as *mut u8, len, if on { 5 } else { 3 }) == 0 }
}

/// ページの中身を捨てる。次にさわると 0。OS のページ（Apple シリコンの Mac は 16KB）に満たない端は 0 で埋める
pub fn discard(addr: usize, len: usize) -> bool {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    const OS_PAGE: usize = 16 << 10;
    #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
    const OS_PAGE: usize = PAGE;
    let end = addr + len;
    let (from, to) = (addr.next_multiple_of(OS_PAGE), end & !(OS_PAGE - 1));
    let zero = |a: usize, b: usize| unsafe { std::ptr::write_bytes(a as *mut u8, 0, b - a) };
    if from >= to {
        zero(addr, end);
        return true;
    }
    zero(addr, from);
    zero(to, end);
    !map(from as *mut u8, to - from, MAP_FIXED).is_null()
}

fn count(size: usize) {
    CUR.fetch_add(size, Relaxed);
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if big(&l) {
            return map(std::ptr::null_mut(), l.size(), 0);
        }
        count(l.size());
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if big(&l) {
            return map(std::ptr::null_mut(), l.size(), 0);
        }
        count(l.size());
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if big(&l) {
            unsafe { munmap(p, l.size()) };
            return;
        }
        CUR.fetch_sub(l.size(), Relaxed);
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let to = unsafe { Layout::from_size_align_unchecked(new, l.align()) };
        if !big(&l) && !big(&to) {
            count(new);
            CUR.fetch_sub(l.size(), Relaxed);
            return unsafe { System.realloc(p, l, new) };
        }
        unsafe {
            let q = self.alloc(to);
            if !q.is_null() {
                std::ptr::copy_nonoverlapping(p, q, l.size().min(new));
                self.dealloc(p, l);
            }
            q
        }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;
