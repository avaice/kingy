// CPU のコア。番号は、gdt::init がコアごとに分けて読み込ませた TSS で見分ける
use crate::gdt;

pub const MAX: usize = 16; // 扱うコアの数の上限。0 は起動したコア

// 今のコアの番号。割り込みを止めた状態で呼ぶ（途中で別のコアに移らないように）
pub fn index() -> usize {
    let selector: u16;
    unsafe { core::arch::asm!("str {0:x}", out(reg) selector, options(nomem, nostack, preserves_flags)) };
    gdt::core_of(selector)
}
