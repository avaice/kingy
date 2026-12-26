pub use driver::io::{inb, inl, inw, outb, outl, outw};

// 割り込みを受け付けているか
#[inline]
pub fn interrupts_enabled() -> bool {
    let flags: usize;
    unsafe {
        #[cfg(target_arch = "x86")]
        core::arch::asm!("pushfd", "pop {}", out(reg) flags);
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!("pushfq", "pop {}", out(reg) flags);
    }
    flags & INTERRUPT_FLAG != 0
}

pub const INTERRUPT_FLAG: usize = 1 << 9;
