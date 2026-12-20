// どこで時間を使っているかを調べる。タイマー割り込み（1ms ごと）のたびに、対象のタスクが実行していた番地を記録する
//   割り込みを止めている間（システムコールの中など）は記録されない
use crate::memory;

const MAX: usize = 65536; // 記録できる数（約65秒ぶん）
const PAGES: usize = MAX * 8 / memory::PAGE_SIZE;

static mut TASK: usize = 0;   // 記録しているタスク（0 = なし）
static mut BUFFER: usize = 0; // 番地（8byte）を並べる場所
static mut COUNT: usize = 0;

// ここから下は、割り込みを止めた状態で呼ぶ

// task の記録を始める。他のタスクが記録中なら false
pub fn start(task: usize) -> bool {
    unsafe {
        if task == 0 || TASK != 0 || BUFFER != 0 {
            return false;
        }
        let Some(buffer) = memory::alloc_contiguous(PAGES) else {
            return false;
        };
        BUFFER = buffer;
        COUNT = 0;
        TASK = task;
    }
    true
}

// タイマー割り込みから呼ばれる。task = 割り込まれたタスク、rip = 実行していた番地
pub fn sample(task: usize, rip: u64) {
    unsafe {
        if TASK != 0 && task == TASK && COUNT < MAX {
            *((BUFFER + COUNT * 8) as *mut u64) = rip;
            COUNT += 1;
        }
    }
}

// task の記録を止めて、記録した番地を返す。使い終わったら free を呼ぶ
pub fn stop(task: usize) -> Option<&'static [u8]> {
    unsafe {
        if TASK == 0 || task != TASK {
            return None;
        }
        TASK = 0;
        Some(core::slice::from_raw_parts(BUFFER as *const u8, COUNT * 8))
    }
}

pub fn free() {
    unsafe {
        for page in 0..PAGES {
            memory::free(BUFFER + page * memory::PAGE_SIZE);
        }
        BUFFER = 0;
    }
}

// 止めずに終わったアプリの記録を捨てる
pub fn release(task: usize) {
    if stop(task).is_some() {
        free();
    }
}
