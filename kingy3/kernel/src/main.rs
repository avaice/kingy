//! Kingy3 の試作カーネル（32bit）
#![no_std]
#![no_main]

mod caps;
mod cpu;
mod ipc;
mod kernel;
mod memory;

use core::arch::{asm, global_asm};

global_asm!(include_str!("entry.s"), options(att_syntax));

unsafe extern "C" {
    static kernel_end: u8;
}

#[unsafe(no_mangle)]
extern "C" fn main(info: *const u32) -> ! {
    cpu::init();
    let upper = unsafe { *info.add(2) } * 1024;
    memory::init(&raw const kernel_end as u32, (1 << 20) + upper);
    let frame = kernel::start();
    unsafe {
        asm!("mov esp, {}", "popad", "add esp, 8", "iretd", in(reg) frame, options(noreturn));
    }
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    log!("kernel panic: {info}");
    loop {
        unsafe { asm!("cli", "hlt") }
    }
}
