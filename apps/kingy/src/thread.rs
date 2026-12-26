// アプリの中で同時に動く流れ（スレッド）。コアが空いていれば、別々のコアで動く
//   画面・入力・ファイル・通信などのシステムコールは、最初のスレッドだけが使える（docs/syscalls.html）
use alloc::{boxed::Box, sync::Arc};
use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

const SPAWN_THREAD: u64 = 123;
const EXIT_THREAD: u64 = 124;
const WAIT_ADDRESS: u64 = 125;
const WAKE_ADDRESS: u64 = 126;
const CORES: u64 = 127;
const WAKE: u64 = 128;

const STACK: usize = 0x10_0000; // 最初のスレッドと同じ
const PAGE: usize = 4096;
const FOREVER: u64 = u64::MAX;

static FIRST: AtomicUsize = AtomicUsize::new(0); // 最初のスレッドのスタックの中の番地。スレッドを作るまでは 0

// スレッドを作ったことがある
#[cfg(not(feature = "host"))]
pub(crate) fn started() -> bool {
    FIRST.load(Ordering::Relaxed) != 0
}

fn here() -> usize {
    let marker = 0u8;
    &raw const marker as usize
}

/// 最初のスレッドか
pub fn is_first() -> bool {
    let first = FIRST.load(Ordering::Relaxed);
    first == 0 || first.abs_diff(here()) < STACK // スタックどうしは、これより離れている
}

/// 同時に動けるスレッドの数（コアの数）
pub fn cores() -> usize {
    if crate::HOST { 1 } else { crate::syscall(CORES, [0; 6]) as usize }
}

/// 最初のスレッドの `wait` を終わらせます。待つ前に呼んでも、次の `wait` がすぐ戻ります。
pub fn wake() {
    if !crate::HOST {
        crate::syscall(WAKE, [0; 6]);
    }
}

struct Start {
    run: Option<Box<dyn FnOnce() + Send>>,
    ended: AtomicU32, // 終わると、カーネルが 1 にする
}

/// 動いているスレッド。捨てるときも、終わるまで待ちます。
pub struct JoinHandle<T> {
    start: *mut Start,
    stack: usize,
    result: Arc<Mutex<Option<T>>>,
}

unsafe impl<T: Send> Send for JoinHandle<T> {}

/// `run` を新しいスレッドで動かします。作れなければ None。スレッドのパニックは、アプリ全体を終わらせます。
pub fn spawn<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> Option<JoinHandle<T>> {
    if crate::HOST {
        return None;
    }
    let stack = crate::ok(crate::syscall(crate::RESERVE, [(PAGE + STACK) as u64, 1, 0, 0, 0, 0]))? as usize; // 下の1ページは、あふれたら止まるようにさわれない
    if FIRST.load(Ordering::Relaxed) == 0 {
        FIRST.store(here(), Ordering::Relaxed);
    }
    let result = Arc::new(Mutex::new(None));
    let to = result.clone();
    let start = Box::into_raw(Box::new(Start {
        run: Some(Box::new(move || {
            let value = run();
            *to.lock() = Some(value);
        })),
        ended: AtomicU32::new(0),
    }));
    let args = [enter as *const () as u64, (stack + PAGE + STACK) as u64, start as u64, 0, 0, 0];
    if crate::syscall(SPAWN_THREAD, args) == crate::ERROR {
        drop(unsafe { Box::from_raw(start) });
        crate::release(stack, PAGE + STACK);
        return None;
    }
    Some(JoinHandle { start, stack, result })
}

extern "C" fn enter(start: *mut Start) -> ! {
    if let Some(run) = unsafe { (*start).run.take() } {
        run();
    }
    crate::syscall(EXIT_THREAD, [unsafe { &raw const (*start).ended } as u64, 0, 0, 0, 0, 0]);
    unreachable!()
}

impl<T> JoinHandle<T> {
    /// 終わるまで待って、返した値を受け取ります。
    pub fn join(self) -> T {
        self.wait();
        self.result.lock().take().unwrap()
    }

    /// 終わったか
    pub fn is_finished(&self) -> bool {
        unsafe { &(*self.start).ended }.load(Ordering::Acquire) != 0
    }

    fn wait(&self) {
        let ended = unsafe { &(*self.start).ended };
        while ended.load(Ordering::Acquire) == 0 {
            wait_address(ended, 0, FOREVER);
        }
    }
}

impl<T> Drop for JoinHandle<T> {
    fn drop(&mut self) {
        self.wait();
        drop(unsafe { Box::from_raw(self.start) });
        crate::release(self.stack, PAGE + STACK);
    }
}

// word が value の間、最大 ms 眠る（用がなくても戻ることがある）
fn wait_address(word: &AtomicU32, value: u32, ms: u64) {
    crate::syscall(WAIT_ADDRESS, [word.as_ptr() as u64, value as u64, ms, 0, 0, 0]);
}

/// スレッドを起こす合図
pub struct Signal(AtomicU32);

impl Signal {
    pub const fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    /// `wait` を終わらせます。待つ前に呼んでも、次の `wait` がすぐ戻ります。
    pub fn notify(&self) {
        if self.0.swap(1, Ordering::Release) == 0 && !crate::HOST {
            crate::syscall(WAKE_ADDRESS, [self.0.as_ptr() as u64, 1, 0, 0, 0, 0]);
        }
    }

    /// `notify` まで、最大 `ms` 待ちます。None なら、いつまでも待ちます。先に戻ることもあります。
    pub fn wait(&self, ms: Option<u64>) {
        if self.0.swap(0, Ordering::Acquire) == 0 {
            wait_address(&self.0, 0, ms.unwrap_or(FOREVER));
            self.0.swap(0, Ordering::Acquire);
        }
    }
}

// 0: 空き、1: 使っている、2: 使っていて、待っているスレッドがいるかもしれない
pub(crate) struct Lock(AtomicU32);

impl Lock {
    pub(crate) const fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    pub(crate) fn enter(&self) {
        if self.0.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok() {
            return;
        }
        while self.0.swap(2, Ordering::Acquire) != 0 {
            wait_address(&self.0, 2, FOREVER);
        }
    }

    pub(crate) fn leave(&self) {
        if self.0.swap(0, Ordering::Release) == 2 {
            crate::syscall(WAKE_ADDRESS, [self.0.as_ptr() as u64, 1, 0, 0, 0, 0]);
        }
    }
}

/// 1つのスレッドだけが触れる値
pub struct Mutex<T> {
    lock: Lock,
    value: UnsafeCell<T>,
}

unsafe impl<T: Send> Send for Mutex<T> {}
unsafe impl<T: Send> Sync for Mutex<T> {}

impl<T> Mutex<T> {
    pub const fn new(value: T) -> Self {
        Self { lock: Lock::new(), value: UnsafeCell::new(value) }
    }

    /// ほかのスレッドが使い終わるまで待ちます。
    pub fn lock(&self) -> MutexGuard<'_, T> {
        self.lock.enter();
        MutexGuard(self)
    }
}

pub struct MutexGuard<'a, T>(&'a Mutex<T>);

unsafe impl<T: Sync> Sync for MutexGuard<'_, T> {}

impl<T> Deref for MutexGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        unsafe { &*self.0.value.get() }
    }
}

impl<T> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.0.value.get() }
    }
}

impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        self.0.lock.leave();
    }
}
