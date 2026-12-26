use crate::{cores, font, graphics, io, lock};

#[derive(Clone, Copy, PartialEq)]
pub struct Fault {
    pub vector: u64,
    pub code: u64,
    pub rip: u64,
}

#[repr(C)]
struct Frame {
    code: usize,
    rip: usize,
    cs: usize,
    flags: usize,
}

pub extern "C" fn double_fault() -> ! { show_error(b"DOUBLE FAULT", None) } // ダブルフォルト（エラー処理自体が失敗）

// エラーコードがないエラー
#[unsafe(naked)]
pub extern "C" fn divide_error() {
    core::arch::naked_asm!("push 0", "mov esi, 0", "jmp {entry}", entry = sym fault_entry)
}
#[unsafe(naked)]
pub extern "C" fn invalid_opcode() {
    core::arch::naked_asm!("push 0", "mov esi, 6", "jmp {entry}", entry = sym fault_entry)
}

#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub extern "C" fn nmi() {
    core::arch::naked_asm!("push 0", "mov esi, 2", "jmp {entry}", entry = sym fault_entry)
}

// エラーコードがあるエラー
#[unsafe(naked)]
pub extern "C" fn general_protection() {
    core::arch::naked_asm!("mov esi, 13", "jmp {entry}", entry = sym fault_entry)
}
// ページフォルトは、予約したメモリ（reserve.rs）にページを渡せれば、止まった命令からやり直す。
// 戻るので、壊れるレジスタ（呼ぶ側が保存する 9 個）を退避してから handler を呼ぶ
#[unsafe(naked)]
pub extern "C" fn page_fault() {
    #[cfg(target_arch = "x86")]
    irq32!(page_fault_handler, 4);
    #[cfg(target_arch = "x86_64")]
    core::arch::naked_asm!(
        "push rax", "push rcx", "push rdx", "push rsi", "push rdi",
        "push r8", "push r9", "push r10", "push r11",
        "push rbp",
        "mov rbp, rsp",
        "lea rdi, [rsp + 80]", // 退避した 10 個の上にある、エラーコードの場所
        "cld",
        "and rsp, -16",
        "call {handler}",
        "mov rsp, rbp",
        "pop rbp",
        "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rax",
        "add rsp, 8", // エラーコード
        "iretq",
        handler = sym page_fault_handler,
    )
}

extern "C" fn page_fault_handler(frame: &Frame) {
    lock::enter();
    // エラーコードの bit0 が 0 なら、ページがなかった（保護の違反ではない）。システムコールの中で、アプリの番地にさわったときも同じ
    if frame.code & 1 == 0 {
        let addr: usize;
        unsafe { core::arch::asm!("mov {}, cr2", out(reg) addr, options(nomem, nostack, preserves_flags)) };
        match crate::process::demand_page(addr, frame.cs & 3 != 3) {
            Some(true) => {
                // 割り込みを止めたカーネルの処理に戻るときは、ロックを持ったまま続ける
                if frame.flags & io::INTERRUPT_FLAG != 0 {
                    lock::release();
                }
                return;
            }
            Some(false) => crate::process::exit(crate::user::KILLED, Some(Fault { vector: 14, rip: frame.rip as u64, code: frame.code as u64 })),
            None => {}
        }
    }
    fault(frame, 14)
}

#[unsafe(naked)]
extern "C" fn fault_entry() -> ! {
    #[cfg(target_arch = "x86")]
    core::arch::naked_asm!(
        "mov ax, 0x10", "mov ds, ax", "mov es, ax", "cld", "mov eax, esp",
        "and esp, -16", "sub esp, 4", "push 0", "push esi", "push eax",
        "call {handler}", handler = sym fault,
    );
    #[cfg(target_arch = "x86_64")]
    core::arch::naked_asm!("mov rdi, rsp", "cld", "and rsp, -16", "call {handler}", handler = sym fault)
}

extern "C" fn fault(frame: &Frame, vector: u64) -> ! {
    let details = Fault { vector, rip: frame.rip as u64, code: frame.code as u64 };
    if vector == 2 {
        show_error(b"NMI", Some(details)); // 機器の故障。ロックを待っている途中にも届くので、ロックは取らない
    }
    lock::enter();
    // CS の下2bitが 3 なら、Ring3 のアプリが起こしたエラー
    if frame.cs & 3 == 3 {
        crate::process::exit(crate::user::KILLED, Some(details));
    }
    let message: &[u8] = match vector {
        0 => b"DIVIDE ERROR",
        6 => b"INVALID OPCODE",
        13 => b"GENERAL PROTECTION",
        _ => b"PAGE FAULT",
    };
    show_error(message, Some(details))
}

pub fn draw_details(x: usize, y: usize, fault: Fault) {
    const WHITE: u8 = graphics::color::WHITE;
    font::draw_text(x, y, b"Vector", WHITE);
    font::draw_number(x + 100, y, fault.vector, WHITE);
    font::draw_text(x, y + font::LINE, b"Code", WHITE);
    font::draw_hex(x + 100, y + font::LINE, fault.code, WHITE);
    font::draw_text(x, y + 2 * font::LINE, b"RIP", WHITE);
    font::draw_hex(x + 100, y + 2 * font::LINE, fault.rip, WHITE);
}

fn show_error(message: &[u8], fault: Option<Fault>) -> ! {
    cores::stop_others();
    #[cfg(feature = "lab")]
    {
        use crate::log::Part;
        let (rip, code) = fault.as_ref().map_or((0, 0), |f| (f.rip, f.code));
        crate::lab::died(&[Part::Text(message), Part::Text(b" rip "), Part::Hex(rip), Part::Text(b" code "), Part::Hex(code)]);
    }
    graphics::reset_target();
    graphics::clear(0);
    
    let left = (graphics::width() - 320) / 2;
    graphics::rect(left, 160, 320, font::LINE + 20, 4);
    font::draw_text(left + 20, 170, b"Kingy has halted.", 15);

    let width = font::text_width(message);
    font::draw_text((graphics::width() - width) / 2, 240, message, 15);
    if let Some(fault) = fault {
        draw_details(left, 240 + font::LINE, fault);
    }
    
    loop {
        unsafe { core::arch::asm!("cli", "hlt") }
    }
}
