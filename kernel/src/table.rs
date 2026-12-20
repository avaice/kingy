// タスクの番号で引く表。物理ページに置き、足りなくなったら倍の大きさで借り直して写す。
// 伸ばすと前の場所は返すので、表の中への参照を持ったまま伸ばさない
use crate::memory;

pub struct Table<T: Copy + 'static> {
    addr: usize,
    len: usize,
    empty: &'static T, // 新しく足した所に入れるもの
}

impl<T: Copy> Table<T> {
    pub const fn new(empty: &'static T) -> Self {
        Self { addr: 0, len: 0, empty }
    }

    // index 番目まで使えるようにする。メモリが足りなければ false
    pub fn reach(&mut self, index: usize) -> bool {
        index < self.len || grow(&mut self.addr, &mut self.len, core::mem::size_of::<T>(), self.empty as *const T as *const u8, index)
    }
}

// 型ごとに作られないよう、バイトの並びとして伸ばす
#[inline(never)]
fn grow(addr: &mut usize, len: &mut usize, size: usize, empty: *const u8, index: usize) -> bool {
    let new_len = (index + 1).next_power_of_two().max(8);
    let pages = |len: usize| (len * size).div_ceil(memory::PAGE_SIZE);
    let Some(new) = memory::alloc_contiguous(pages(new_len)) else {
        return false;
    };
    unsafe {
        core::ptr::copy_nonoverlapping(*addr as *const u8, new as *mut u8, *len * size);
        for i in *len..new_len {
            core::ptr::copy_nonoverlapping(empty, (new + i * size) as *mut u8, size);
        }
    }
    if *addr != 0 {
        for page in 0..pages(*len) {
            memory::free(*addr + page * memory::PAGE_SIZE);
        }
    }
    (*addr, *len) = (new, new_len);
    true
}

impl<T: Copy> core::ops::Deref for Table<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        if self.addr == 0 {
            return &[];
        }
        unsafe { core::slice::from_raw_parts(self.addr as *const T, self.len) } // カーネルからは物理番地がそのまま見える
    }
}

impl<T: Copy> core::ops::DerefMut for Table<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        if self.addr == 0 {
            return &mut [];
        }
        unsafe { core::slice::from_raw_parts_mut(self.addr as *mut T, self.len) }
    }
}
