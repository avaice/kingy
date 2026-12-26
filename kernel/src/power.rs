use crate::{acpi, cores, io, lock, process, timer};

// 起動したコアだけにする（電源を切る手順は、ほかのコアから始めると効かない機種がある）
fn take_over() {
    lock::enter();
    process::move_to_first_core();
    cores::stop_others();
}

// 効く方法は機械ごとに違うので、ACPI の表に書かれた方法から順に試す
pub fn restart() -> ! {
    unsafe {
        take_over();
        acpi::reset();
        // キーボードコントローラ
        for _ in 0..10_000 {
            if io::inb(0x64) & 2 == 0 {
                break;
            }
        }
        io::outb(0x64, 0xFE);
        timer::delay_us(500_000);
        // チップセットのリセット（0→1 の変化でかかる）
        let cf9 = io::inb(0xCF9) & !0x0E;
        io::outb(0xCF9, cf9 | 0x02);
        timer::delay_us(50);
        io::outb(0xCF9, cf9 | 0x0E);
        timer::delay_us(500_000);
        // 割り込みの表を空にして例外を起こし、CPU をリセットさせる
        let empty_idt = [0u8; 10];
        core::arch::asm!("lidt [{}]", "int3", in(reg) empty_idt.as_ptr(), options(noreturn));
    }
}

pub fn shutdown() -> ! {
    take_over();
    acpi::shutdown();
    unsafe {
        // ACPI で切れなければ、QEMU（q35 / piix4）と Bochs の決まった番地に書く
        io::outw(0x604, 0x2000);
        io::outw(0xB004, 0x2000);
        loop {
            core::arch::asm!("cli", "hlt");
        }
    }
}
