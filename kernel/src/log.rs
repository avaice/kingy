// カーネルのログ。2本ある
//   イベント: 輪っか状のバッファに「[秒.ミリ秒] 文」の行をためる（remote-debug ブランチの remote.rs が Mac に送る）
//   システムコール: 呼び出しを1件ずつ決まった大きさで残す。描画・入力のように何度も呼ばれるものは、続けて届いたらまとめて回数にする
use crate::{memory, timer};

const SIZE: usize = 16384;

// .bss に置くと BIOS の領域（EBDA）に届くため、init で 1MB より上から借りる。それまでの行は捨てる
static mut BUFFER: usize = 0;
static mut WRITTEN: usize = 0; // 起動してから書いた量（BUFFER の位置は SIZE で割った余り）

// f の間だけ割り込みを止める（別のタスクや割り込みが途中の書き込みに割り込まないように）
fn locked<T>(f: impl FnOnce() -> T) -> T {
    let flags = crate::io::save_and_disable_interrupts();
    let result = f();
    if flags & (1 << 9) != 0 {
        unsafe { core::arch::asm!("sti") };
    }
    result
}

fn at(index: usize) -> *mut u8 {
    unsafe { (BUFFER as *mut u8).add(index % SIZE) }
}

fn push(bytes: &[u8]) {
    unsafe {
        if BUFFER == 0 {
            return;
        }
        for &byte in bytes {
            *at(WRITTEN) = byte;
            WRITTEN += 1;
        }
    }
}

fn push_number(mut n: u64, width: usize) {
    let mut digits = [b'0'; 20];
    let mut at = digits.len();
    while n > 0 || digits.len() - at < width.max(1) {
        at -= 1;
        digits[at] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    push(&digits[at..]);
}

// parts をつなげて1行書く。数字は Part::Number で渡す
pub enum Part<'a> {
    Text(&'a [u8]),
    Number(u64),
    Hex(u64),
}

pub fn line(parts: &[Part]) {
    locked(|| {
        let from = unsafe { WRITTEN };
        let ms = timer::ticks();
        push(b"[");
        push_number(ms / 1000, 1);
        push(b".");
        push_number(ms % 1000, 3);
        push(b"] ");
        for part in parts {
            match part {
                Part::Text(text) => push(text),
                Part::Number(n) => push_number(*n, 1),
                Part::Hex(n) => {
                    push(b"0x");
                    for shift in (0..16).rev().map(|i| i * 4).skip_while(|&shift| shift > 0 && n >> shift == 0) {
                        push(&[b"0123456789ABCDEF"[(n >> shift & 0xF) as usize]]);
                    }
                }
            }
        }
        push(b"\n");
        if crate::qemu::serial_enabled() {
            for at in from..unsafe { WRITTEN } {
                crate::qemu::serial_write(unsafe { *self::at(at) });
            }
        }
    });
}

pub fn text(text: &[u8]) {
    line(&[Part::Text(text)]);
}

// cursor（これまでに読んだ量）から先を buf に写して、新しい cursor を返す。上書きされた分は飛ばす
pub fn read(cursor: usize, buf: &mut [u8]) -> (usize, usize) {
    let written = unsafe { WRITTEN };
    let start = cursor.max(written.saturating_sub(SIZE));
    let len = (written - start).min(buf.len());
    for (i, byte) in buf[..len].iter_mut().enumerate() {
        *byte = unsafe { *self::at(start + i) };
    }
    (start + len, len)
}

// 起動してから書いた量。増えていれば、新しい行がある
pub fn written() -> usize {
    unsafe { WRITTEN }
}

// 残っている行を古い方から1行ずつ f に渡す（先頭の途切れた行は飛ばす。長い行は max 文字で切る）
pub fn each_line(max: usize, mut f: impl FnMut(&[u8])) {
    let written = unsafe { WRITTEN };
    let mut at = written.saturating_sub(SIZE);
    let mut line = [0u8; 256];
    let max = max.min(line.len());
    let mut len = 0;
    if at > 0 {
        while at < written && unsafe { *self::at(at) } != b'\n' {
            at += 1;
        }
        at += 1; // 改行の次から
    }
    while at < written {
        let byte = unsafe { *self::at(at) };
        at += 1;
        if byte == b'\n' {
            f(&line[..len]);
            len = 0;
        } else if len < max {
            line[len] = byte;
            len += 1;
        }
    }
}

// システムコール1件の記録
#[derive(Clone, Copy)]
pub struct Call {
    pub ret: u64,
    pub args: [u64; 3],
    pub first: u32, // 最初に届いた時刻（ms）
    pub last: u32,  // 最後に届いた時刻（ms）
    pub count: u32, // まとめた回数
    pub number: u8,
    pub task: u8,
    pub app: u8,
    pub error: bool,
    pub noisy: bool, // 描画・入力のように、何度も呼ばれるもの（引数と戻り値は最後のものだけ）
}

const CALLS: usize = 2048;
const CALL_PAGES: usize = (CALLS * core::mem::size_of::<Call>()).div_ceil(memory::PAGE_SIZE);
const RUN: usize = 32; // noisy なものを探しにいく、直近の件数

static mut CALL_BUFFER: usize = 0; // 0 = まだ確保していない
static mut CALL_TOTAL: usize = 0;  // 起動してから残した件数
static mut RUN_START: usize = 0;   // ここから後ろは noisy だけが続いている
static mut CALL_EPOCH: usize = 0;  // 記録を足すか、まとめるたびに増える

// ページングが使えるようになってから呼ぶ。確保できなければ、システムコールは残さない
pub fn init() {
    unsafe { BUFFER = memory::alloc_contiguous(SIZE / memory::PAGE_SIZE).unwrap_or(0) };
    unsafe { CALL_BUFFER = memory::alloc_contiguous(CALL_PAGES).unwrap_or(0) };
}

fn slot(index: usize) -> *mut Call {
    unsafe { (CALL_BUFFER as *mut Call).add(index % CALLS) }
}

// 残した件数（増えていれば、新しい記録がある）
pub fn call_total() -> usize {
    unsafe { CALL_TOTAL }
}

// 記録が変わるたびに増える（まとめた回数だけが増えたときも）
pub fn call_epoch() -> usize {
    unsafe { CALL_EPOCH }
}

// 残っている件数
pub fn call_count() -> usize {
    if unsafe { CALL_BUFFER } == 0 { 0 } else { call_total().min(CALLS) }
}

// 残っている記録の古い方から数えて index 番目
pub fn call_at(index: usize) -> Option<Call> {
    if index >= call_count() {
        return None;
    }
    let first = call_total() - call_count();
    Some(unsafe { *slot(first + index) })
}

// 新しい1件として残したら true。前のものにまとめたら false
pub fn call(new: Call) -> bool {
    if unsafe { CALL_BUFFER } == 0 {
        return false;
    }
    locked(|| unsafe {
        CALL_EPOCH += 1;
        let total = CALL_TOTAL;
        let oldest = total.saturating_sub(CALLS);
        if new.noisy {
            for index in (RUN_START.max(total.saturating_sub(RUN)).max(oldest)..total).rev() {
                let old = &mut *slot(index);
                if old.noisy && old.task == new.task && old.number == new.number && old.error == new.error {
                    old.count += 1;
                    old.last = new.first;
                    old.args = new.args;
                    old.ret = new.ret;
                    return false;
                }
            }
        } else if total > oldest {
            let old = &mut *slot(total - 1);
            if !old.noisy && old.task == new.task && old.number == new.number && old.args == new.args && old.ret == new.ret {
                old.count += 1;
                old.last = new.first;
                return false;
            }
        }
        *slot(total) = new;
        CALL_TOTAL = total + 1;
        if !new.noisy {
            RUN_START = CALL_TOTAL;
        }
        true
    })
}
