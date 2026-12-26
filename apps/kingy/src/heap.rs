// Vec や Box のためのメモリの貸し出し（ヒープ）
// 足りなくなったら、grow システムコールでカーネルにページを足してもらう
//   小さいもの（slab::MAX まで）は slab から、中くらいのものは空きの列（linked_list_allocator）から出す
//   BIG 以上は reserve システムコールで 1 つずつ予約して、返すときに release する（さわったページだけがメモリを使い、返せば戻る）
use crate::slab::{self, Backing, Slabs};
use crate::thread::{self, Lock};
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr::NonNull;
use linked_list_allocator::Heap;

const STEP: usize = 256 * 1024; // 一度に伸ばす量
const BIG: usize = 256 * 1024;  // これ以上（ページに切り上げて）は予約で出す
const PAGE: usize = 4096;

// 予約で出すか。番地が PAGE の倍数になるので、align が PAGE までのもの
fn is_big(layout: &Layout) -> bool {
    layout.size().next_multiple_of(PAGE) >= BIG && layout.align() <= PAGE
}

struct Large(Option<Heap>);

struct State {
    large: Large,
    slabs: Slabs,
}

struct Allocator {
    state: UnsafeCell<State>,
    lock: Lock,
}

unsafe impl Sync for Allocator {} // state は with の中でだけ触る

impl Allocator {
    // スレッドが1つの間は、ロックを取らない
    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let shared = thread::started();
        if shared {
            self.lock.enter();
        }
        let result = f(unsafe { &mut *self.state.get() });
        if shared {
            self.lock.leave();
        }
        result
    }
}

#[global_allocator]
static ALLOCATOR: Allocator = Allocator { state: UnsafeCell::new(State { large: Large(None), slabs: Slabs::new() }), lock: Lock::new() };

impl Large {
    // ヒープを size 以上伸ばす
    fn extend(&mut self, size: usize) -> bool {
        let size = size.max(STEP).next_multiple_of(4096);
        let Some(start) = crate::grow(size) else {
            return false;
        };
        match &mut self.0 {
            Some(heap) => unsafe { heap.extend(size) }, // 前回の終わりのすぐ後ろに伸びるので、続けて使える
            None => self.0 = Some(unsafe { Heap::new(start as *mut u8, size) }),
        }
        true
    }
}

impl Backing for Large {
    fn alloc(&mut self, layout: Layout) -> *mut u8 {
        loop {
            if let Some(heap) = &mut self.0 {
                if let Ok(ptr) = heap.allocate_first_fit(layout) {
                    return ptr.as_ptr();
                }
            }
            if !self.extend(layout.size() + layout.align()) {
                return core::ptr::null_mut();
            }
        }
    }

    fn dealloc(&mut self, ptr: *mut u8, layout: Layout) {
        if let (Some(heap), Some(ptr)) = (&mut self.0, NonNull::new(ptr)) {
            unsafe { heap.deallocate(ptr, layout) };
        }
    }
}

unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if is_big(&layout) {
            return crate::reserve(layout.size().next_multiple_of(PAGE)).map_or(core::ptr::null_mut(), |addr| addr as *mut u8);
        }
        self.with(|state| match slab::class_of(&layout) {
            Some(class) => unsafe { state.slabs.alloc(class, &mut state.large) },
            None => state.large.alloc(layout),
        })
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { self.alloc(layout) };
        // 予約したページは 0 で埋まっているので、書かない（書くとさわったことになり、全部がメモリを使う）
        if !ptr.is_null() && !is_big(&layout) {
            unsafe { core::ptr::write_bytes(ptr, 0, layout.size()) };
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if is_big(&layout) {
            crate::release(ptr as usize, layout.size().next_multiple_of(PAGE));
            return;
        }
        self.with(|state| match slab::class_of(&layout) {
            Some(class) => unsafe { state.slabs.dealloc(ptr, class, &mut state.large) },
            None => state.large.dealloc(ptr, layout),
        })
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
        if is_big(&layout) && is_big(&new) {
            let (old_end, new_end) = (layout.size().next_multiple_of(PAGE), new_size.next_multiple_of(PAGE));
            if new_end == old_end {
                return ptr;
            }
            if new_end < old_end {
                crate::release(ptr as usize + new_end, old_end - new_end); // 縮めるときは後ろのページを返す
                return ptr;
            }
        }
        let class = slab::class_of(&layout);
        if class.is_some() && class == slab::class_of(&new) {
            return ptr; // 同じ枠に収まる
        }
        let to = unsafe { self.alloc(new) };
        if !to.is_null() {
            unsafe {
                core::ptr::copy_nonoverlapping(ptr, to, layout.size().min(new_size));
                self.dealloc(ptr, layout);
            }
        }
        to
    }
}

// (使っている量, 持っている量)。伸ばした分はカーネルに返さない。予約したメモリは、さわったページだけを数える
pub fn usage() -> (usize, usize) {
    let (used, grown) = ALLOCATOR.with(|state| state.large.0.as_ref().map_or((0, 0), |heap| (heap.used() - state.slabs.idle(), heap.size())));
    let resident = crate::resident().max(grown);
    (used + resident - grown, resident)
}
