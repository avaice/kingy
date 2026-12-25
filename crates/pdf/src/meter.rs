//! 持っているメモリの量を数え、上限を超える分を断る
use alloc::rc::Rc;
use core::cell::Cell;
use core::ops::Deref;

#[derive(Clone)]
pub struct Meter(Rc<Count>);

struct Count {
    limit: usize,
    used: Cell<usize>,
    refused: Cell<bool>,
}

/// 使っている分。捨てると、使える量が戻る
pub struct Held {
    meter: Meter,
    size: Cell<usize>,
}

/// 中身と、それが使っている分
pub struct Metered<T> {
    value: T,
    held: Option<Held>,
}

impl Meter {
    pub fn new(limit: usize) -> Meter {
        Meter(Rc::new(Count { limit, used: Cell::new(0), refused: Cell::new(false) }))
    }

    /// あと使える量
    pub fn left(&self) -> usize {
        self.0.limit.saturating_sub(self.0.used.get())
    }

    /// size byte を使う。上限を超えるなら None
    pub fn take(&self, size: usize) -> Option<Held> {
        let held = Held { meter: self.clone(), size: Cell::new(0) };
        if held.add(size) {
            return Some(held);
        }
        self.refuse();
        None
    }

    pub fn refuse(&self) {
        self.0.refused.set(true);
    }

    /// 断ったものがあった
    pub fn refused(&self) -> bool {
        self.0.refused.get()
    }
}

impl Held {
    /// 後から増えた分。上限を超えるなら、足さずに false を返す
    pub fn add(&self, size: usize) -> bool {
        let fits = size <= self.meter.left();
        if fits {
            self.size.update(|v| v + size);
            self.meter.0.used.update(|v| v + size);
        }
        fits
    }

    pub fn size(&self) -> usize {
        self.size.get()
    }

    /// ほかのものも合わせて、あと使える量
    pub fn left(&self) -> usize {
        self.meter.left()
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.meter.0.used.update(|v| v - self.size.get());
    }
}

impl<T> Metered<T> {
    /// 小さいものと、すぐ捨てるものは、held を None にして数えない
    pub fn new(value: T, held: Option<Held>) -> Metered<T> {
        Metered { value, held }
    }

    pub fn is_counted(&self) -> bool {
        self.held.is_some()
    }
}

impl<T> Deref for Metered<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}
