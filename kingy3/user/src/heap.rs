//! 渡された共有メモリの中だけで Vec や Box をまかなう。空いた場所は 2 のべき乗の大きさごとにつなぐ
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;

struct State {
    next: usize,
    end: usize,
    free: [usize; 32],
}

pub struct Heap(UnsafeCell<State>);

// プロセスの中で同時に動くのは 1 つだけ
unsafe impl Sync for Heap {}

impl Heap {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Heap {
        Heap(UnsafeCell::new(State { next: 0, end: 0, free: [0; 32] }))
    }

    pub fn give(&self, start: usize, len: usize) {
        let state = unsafe { &mut *self.0.get() };
        (state.next, state.end) = (start, start + len);
    }
}

fn class(layout: &Layout) -> usize {
    layout.size().max(layout.align()).max(16).next_power_of_two().trailing_zeros() as usize
}

unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let state = unsafe { &mut *self.0.get() };
        let class = class(&layout);
        let first = state.free[class];
        if first != 0 {
            state.free[class] = unsafe { *(first as *const usize) };
            return first as *mut u8;
        }
        let at = state.next.next_multiple_of(layout.align().max(16));
        match at.checked_add(1 << class) {
            Some(end) if end <= state.end => state.next = end,
            _ => return core::ptr::null_mut(),
        }
        at as *mut u8
    }

    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        let state = unsafe { &mut *self.0.get() };
        let class = class(&layout);
        unsafe { *(at as *mut usize) = state.free[class] };
        state.free[class] = at as usize;
    }

    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let new = unsafe { Layout::from_size_align_unchecked(size, layout.align()) };
        if class(&new) == class(&layout) {
            return at;
        }
        let to = unsafe { self.alloc(new) };
        if !to.is_null() {
            unsafe { core::ptr::copy_nonoverlapping(at, to, size.min(layout.size())) };
            unsafe { self.dealloc(at, layout) };
        }
        to
    }
}
