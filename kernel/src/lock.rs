// カーネルのロック。割り込みを止めることと組にして、カーネルの変数を触るのを、すべてのコアの中で1つだけにする
//   カーネルの中では「割り込みが止まっている」と「このコアがロックを持っている」が、いつも同じになる
use crate::{cores, io};
use core::sync::atomic::{AtomicUsize, Ordering};

const NOBODY: usize = usize::MAX;

// 並んだ順に渡す
static NEXT: AtomicUsize = AtomicUsize::new(1);
static SERVING: AtomicUsize = AtomicUsize::new(0);
static OWNER: AtomicUsize = AtomicUsize::new(0); // 起動したコアが持って始まる

// 割り込みを止めて、ロックを取る（もう持っていれば、何もしない）
pub fn enter() {
    unsafe { core::arch::asm!("cli") };
    let core = cores::index();
    if OWNER.load(Ordering::Relaxed) == core {
        return;
    }
    let ticket = NEXT.fetch_add(1, Ordering::Relaxed);
    while SERVING.load(Ordering::Acquire) != ticket {
        cores::answer_forget(core); // 割り込みを受け取れないので、ここで答える
        core::hint::spin_loop();
    }
    OWNER.store(core, Ordering::Relaxed);
}

// 割り込みを止めたまま、ロックだけを放す（iret で割り込みを許す所に戻る前に呼ぶ）
pub extern "C" fn release() {
    OWNER.store(NOBODY, Ordering::Relaxed);
    SERVING.store(SERVING.load(Ordering::Relaxed).wrapping_add(1), Ordering::Release);
}

// ロックを放して、割り込みを受け付ける
pub fn leave() {
    release();
    unsafe { core::arch::asm!("sti") };
}

// ロックを放して、次の割り込みまで CPU を止める。割り込みを受け付けた状態で戻る
//   sti の直後の hlt までは割り込まれないので、寝過ごさない
pub fn leave_and_halt() {
    release();
    unsafe { core::arch::asm!("sti", "hlt") };
}

// f の間だけロックを取る（割り込みの中からも、ロックを持っているときも呼べる）
pub fn with<T>(f: impl FnOnce() -> T) -> T {
    if !io::interrupts_enabled() {
        return f();
    }
    enter();
    let result = f();
    leave();
    result
}

// f の間だけロックを放す（ロックを持っているときに呼ぶ）
pub fn without<T>(f: impl FnOnce() -> T) -> T {
    leave();
    let result = f();
    enter();
    result
}
