pub use driver::io::{inb, inl, inw, outb, outl, outw};

// f の間だけ割り込みを止める
pub fn without_interrupts<T>(f: impl FnOnce() -> T) -> T {
    let flags = save_and_disable_interrupts();
    let result = f();
    if flags & (1 << 9) != 0 {
        unsafe { core::arch::asm!("sti") };
    }
    result
}

#[inline]
pub fn save_and_disable_interrupts() -> usize {
    let flags: usize;
    unsafe {
        #[cfg(target_arch = "x86")]
        core::arch::asm!("pushfd", "pop {}", "cli", out(reg) flags);
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags);
    }
    flags
}
