use crate::io::{inb, outb};

const MASTER_COMMAND: u16 = 0x20;
const MASTER_DATA: u16 = 0x21;
const SLAVE_COMMAND: u16 = 0xA0;
const SLAVE_DATA: u16 = 0xA1;

pub fn init() {
    unsafe {
        outb(MASTER_COMMAND, 0x11);
        outb(SLAVE_COMMAND, 0x11);
        // 32まではエラーで使っているので、配置を変える
        outb(MASTER_DATA, 32);
        outb(SLAVE_DATA, 40);
        // マスターとスレーブのつなぎ方（決まった値）
        outb(MASTER_DATA, 0x04);
        outb(SLAVE_DATA, 0x02);
        // 動作モード（決まった値）
        outb(MASTER_DATA, 0x01);
        outb(SLAVE_DATA, 0x01);
        // ミュートするビットを1に
        outb(MASTER_DATA, 0b1111_1100);
        outb(SLAVE_DATA, 0b1111_1111);
    }
}

pub fn end_of_interrupt() {
    unsafe { outb(MASTER_COMMAND, 0x20) };
}

pub fn mask_timer() {
    unsafe { outb(MASTER_DATA, inb(MASTER_DATA) | 1) };
}

pub fn enable_mouse() {
    unsafe {
        outb(MASTER_DATA, inb(MASTER_DATA) & !(1 << 2));
        outb(SLAVE_DATA, inb(SLAVE_DATA) & !(1 << 4));
    }
}

pub fn end_of_mouse_interrupt() {
    unsafe { outb(SLAVE_COMMAND, 0x20) };
    end_of_interrupt();
}

// マスクしている IRQ7 / IRQ15 にも、PIC が偽の割り込みを通知することがある。
// 偽の IRQ7 には EOI が不要。IRQ15 はマスター側の IRQ2 だけを EOI する。
#[unsafe(naked)]
pub extern "C" fn spurious_master() {
    #[cfg(target_arch = "x86")]
    core::arch::naked_asm!("iretd");
    #[cfg(target_arch = "x86_64")]
    core::arch::naked_asm!("iretq");
}

#[unsafe(naked)]
pub extern "C" fn spurious_slave() {
    #[cfg(target_arch = "x86")]
    core::arch::naked_asm!("push eax", "mov al, 0x62", "out 0x20, al", "pop eax", "iretd");
    #[cfg(target_arch = "x86_64")]
    core::arch::naked_asm!("push rax", "mov al, 0x62", "out 0x20, al", "pop rax", "iretq");
}
