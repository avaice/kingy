//! CPU の設定と、機械語でしか書けない操作
use core::arch::asm;
use core::ptr::addr_of_mut;

pub const TIMER: u32 = 32;
/// sysenter で入ったフレームの vector
pub const SYSCALL: u32 = 0x100;
/// I/O ポートの権利が届く範囲。PCI の設定（0xCF8〜0xCFF）まで
pub const PORTS: usize = 0xD00;
pub const PORT_BYTES: usize = PORTS / 8;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Frame {
    pub edi: u32,
    pub esi: u32,
    pub ebp: u32,
    pub esp0: u32,
    pub ebx: u32,
    pub edx: u32,
    pub ecx: u32,
    pub eax: u32,
    pub vector: u32,
    pub error: u32,
    pub eip: u32,
    pub cs: u32,
    pub eflags: u32,
    pub esp: u32,
    pub ss: u32,
}

impl Frame {
    pub const ZERO: Frame = Frame {
        edi: 0, esi: 0, ebp: 0, esp0: 0, ebx: 0, edx: 0, ecx: 0, eax: 0,
        vector: 0, error: 0, eip: 0, cs: 0x1b, eflags: 0x202, esp: 0, ss: 0x23,
    };
}

/// sysenter の直後のデバッグ例外は、esp0 の手前（spare と link）に積まれる
#[repr(C, align(256))]
struct Tss {
    spare: [u32; 7],
    link: u32,
    esp0: u32,
    ss0: u32,
    rest: [u32; 22],
    trap: u16,
    io_base: u16,
    io: [u8; PORT_BYTES],
    end: u8,
}

const TSS_LIMIT: u32 = 104 + PORT_BYTES as u32;
const IO_BASE: u16 = 104;
const NO_IO: u16 = 0xFFFF;

static mut TSS: Tss = Tss {
    spare: [0; 7], link: 0, esp0: 0, ss0: 0x10, rest: [0; 22], trap: 0,
    io_base: NO_IO, io: [0xFF; PORT_BYTES], end: 0xFF,
};
static mut GDT: [u64; 6] = [
    0,
    0x00CF_9A00_0000_FFFF,
    0x00CF_9200_0000_FFFF,
    0x00CF_FA00_0000_FFFF,
    0x00CF_F200_0000_FFFF,
    0,
];
static mut IDT: [u64; 48] = [0; 48];

unsafe extern "C" {
    static vectors: u8;
    fn sysenter_entry();
    pub fn wait_interrupt();
}

#[repr(C, packed)]
struct Pointer(u16, u32);

pub fn outb(port: u16, value: u8) {
    unsafe { asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack)) }
}

pub fn inb(port: u16) -> u8 {
    let value;
    unsafe { asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack)) }
    value
}

fn wrmsr(register: u32, value: u32) {
    unsafe { asm!("wrmsr", in("ecx") register, in("eax") value, in("edx") 0, options(nostack)) }
}

pub fn fault_address() -> u32 {
    let value;
    unsafe { asm!("mov {}, cr2", out(reg) value, options(nomem, nostack)) }
    value
}

pub fn load_space(directory: u32) {
    unsafe { asm!("mov cr3, {}", in(reg) directory, options(nostack)) }
}

/// 小数の計算に使うレジスタ（fxsave の形）
#[repr(C, align(16))]
#[derive(Clone, Copy)]
pub struct Fpu([u32; 128]);

impl Fpu {
    pub const CLEAN: Fpu = {
        let mut words = [0; 128];
        words[0] = 0x37F;
        words[6] = 0x1F80;
        Fpu(words)
    };

    pub fn save(&mut self) {
        unsafe { asm!("fxsave [{}]", in(reg) self, options(nostack)) }
    }

    pub fn load(&self) {
        unsafe { asm!("fxrstor [{}]", in(reg) self, options(nostack)) }
    }
}

/// 許していない間に使うと、例外 7 になる
pub fn allow_fpu(allow: bool) {
    unsafe {
        if allow {
            asm!("clts", options(nostack));
        } else {
            asm!("mov {t}, cr0", "or {t}, 8", "mov cr0, {t}", t = out(reg) _, options(nostack));
        }
    }
}

pub fn enable_paging(directory: u32) {
    unsafe {
        asm!(
            "mov {t}, cr4", "or {t}, 0x690", "mov cr4, {t}", // 4MB ページ、切り替えで消えない TLB、fxsave と SSE
            "mov cr3, {d}",
            "mov {t}, cr0", "and {t}, ~4", "or {t}, 0x8001002A", "mov cr0, {t}", // PG、WP、NE、TS、MP
            t = out(reg) _, d = in(reg) directory,
        )
    }
}

/// 次に戻るプロセスのフレームと、使える I/O ポート
pub fn set_process(frame_end: u32, io: Option<&[u8; PORT_BYTES]>) {
    unsafe {
        let tss = &mut *addr_of_mut!(TSS);
        tss.esp0 = frame_end;
        match io {
            Some(io) => {
                tss.io = *io;
                tss.io_base = IO_BASE;
            }
            None => tss.io_base = NO_IO,
        }
    }
}

pub fn init() {
    unsafe {
        let tss = addr_of_mut!((*addr_of_mut!(TSS)).link) as u32;
        let gdt = &mut *addr_of_mut!(GDT);
        gdt[5] = (TSS_LIMIT as u64 & 0xFFFF) | (tss as u64 & 0xFF_FFFF) << 16 | 0x89 << 40 | (tss as u64 >> 24) << 56;
        let idt = &mut *addr_of_mut!(IDT);
        for (i, gate) in idt.iter_mut().enumerate() {
            let entry = &raw const vectors as u32 as u64 + 16 * i as u64;
            *gate = (entry & 0xFFFF) | 0x08 << 16 | 0x8E00 << 32 | (entry >> 16) << 48;
        }
        let gdtr = Pointer(size_of_val(gdt) as u16 - 1, gdt.as_ptr() as u32);
        let idtr = Pointer(size_of_val(idt) as u16 - 1, idt.as_ptr() as u32);
        asm!(
            "lgdt [{gdtr}]", "lidt [{idtr}]",
            "push 8", "lea {t}, [2f]", "push {t}", "retf", "2:",
            "mov {t:x}, 0x10", "mov ss, {t:x}",
            "mov {t:x}, 0x23", "mov ds, {t:x}", "mov es, {t:x}",
            "xor {t}, {t}", "mov fs, {t:x}", "mov gs, {t:x}", "lldt {t:x}",
            "mov {t:x}, 0x28", "ltr {t:x}",
            gdtr = in(reg) &gdtr, idtr = in(reg) &idtr, t = out(reg) _,
        );
        wrmsr(0x174, 0x08);
        wrmsr(0x175, tss + 4);
        wrmsr(0x176, sysenter_entry as *const () as u32);
    }
    // 割り込みコントローラー: 32〜47 番に移し、タイマーだけ受ける
    for (port, value) in [(0x20, 0x11), (0xA0, 0x11), (0x21, 32), (0xA1, 40), (0x21, 4), (0xA1, 2), (0x21, 1), (0xA1, 1)] {
        outb(port, value);
    }
    outb(0x21, 0xFF & !1 & !4);
    outb(0xA1, 0xFF);
    // 100Hz
    outb(0x43, 0x34);
    outb(0x40, (11932 & 0xFF) as u8);
    outb(0x40, (11932 >> 8) as u8);
}

pub fn mask_irq(irq: u32, mask: bool) {
    let port = if irq < 8 { 0x21 } else { 0xA1 };
    let bit = 1 << (irq & 7);
    let now = inb(port);
    outb(port, if mask { now | bit } else { now & !bit });
}

pub fn end_irq(irq: u32) {
    if irq >= 8 {
        outb(0xA0, 0x20);
    }
    outb(0x20, 0x20);
}

/// カーネルの記録。QEMU の debugcon（0xE9）に出す
pub struct Log;

impl core::fmt::Write for Log {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        s.bytes().for_each(|b| outb(0xE9, b));
        Ok(())
    }
}

#[macro_export]
macro_rules! log {
    ($($t:tt)*) => {{ use core::fmt::Write; let _ = writeln!($crate::cpu::Log, $($t)*); }};
}
