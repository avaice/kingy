// CPU のコア。起動したコア（0 番）がほかのコアを起こす。機器の処理とホームは 0 番だけが受け持ち、ほかのコアはアプリを動かす
//   番号は、gdt::load がコアごとに分けて読み込ませた TSS で見分ける
use crate::gdt;

pub const MAX: usize = 16; // 扱うコアの数の上限

// 今のコアの番号。割り込みを止めた状態で呼ぶ（途中で別のコアに移らないように）
pub fn index() -> usize {
    let selector: u16;
    unsafe { core::arch::asm!("str {0:x}", out(reg) selector, options(nomem, nostack, preserves_flags)) };
    gdt::core_of(selector)
}

#[cfg(target_arch = "x86_64")]
mod start;
#[cfg(target_arch = "x86_64")]
pub use start::{answer_forget, count, end_of_interrupt, forget_pages, interrupt, nmi_entry, start, stop_others};

// 32bit 版は、起動したコアだけで動かす
#[cfg(target_arch = "x86")]
pub use single::*;
#[cfg(target_arch = "x86")]
mod single {
    pub fn count() -> usize {
        1
    }
    pub fn interrupt(_: usize) {}
    pub fn forget_pages(_: usize) {}
    pub fn answer_forget(_: usize) {}
    pub fn stop_others() {}
}
