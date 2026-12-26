//! 許されていないことを 1 つ試す。防がれずに続いたら終了コード 0 で終わる
//!
//! ハンドル: 1 = 通知だけ送れるエンドポイント、2 = 読めるだけの共有メモリ
#![no_std]
#![no_main]

use core::arch::asm;
use user::*;

const AREA: u32 = 0x5000_0000;
const KERNEL: u32 = 0x10_0000;

fn denied<T>(result: Result<T, u32>) {
    if result.is_ok() {
        exit(0);
    }
}

#[unsafe(no_mangle)]
extern "C" fn main(arg: u32) -> ! {
    unsafe {
        match arg {
            0 => {
                (KERNEL as *const u32).read_volatile();
            }
            1 => (KERNEL as *mut u32).write_volatile(0),
            2 => asm!("jmp {}", in(reg) KERNEL),
            3 => outb(0x3F8, b'!'),
            4 => outb(0x64, 0xFE),
            5 => asm!("cli"),
            6 => asm!("mov cr3, {}", in(reg) 0),
            7 => (main as *const () as *mut u32).write_volatile(0),
            8 => {
                attach(2, AREA, 0).unwrap();
                (AREA as *mut u32).write_volatile(0);
            }
            9 => {
                // 持っていないハンドルを全部試す
                for handle in (0..256).filter(|h| !matches!(h, 1 | 2)) {
                    denied(call(handle, [0; 3], 0));
                    denied(notify(handle, !0));
                    denied(derive(handle, right::READ, 0, 1));
                    denied(revoke(handle));
                    denied(attach(handle, AREA, 0));
                    denied(create(handle, REGION, 1));
                    denied(spawn(handle, 0, 0, [0; 4], 0, 0));
                }
                exit(1);
            }
            10 => {
                // 持っている権利を増やす
                denied(call(1, [0; 3], 0));
                denied(recv(1));
                denied(derive(1, right::ALL, 0, 0));
                denied(derive(1, right::NOTIFY, 5, 0));
                denied(derive(2, right::READ | right::WRITE, 0, 1));
                denied(derive(2, right::READ, 0, 2));
                denied(derive(2, right::READ, 1, u32::MAX));
                denied(attach(2, KERNEL, 0));
                denied(attach(2, USER_END - PAGE / 2, 0));
                denied(attach(2, USER_END, 0));
                denied(attach(2, main as *const () as u32 & !(PAGE - 1), 0));
                exit(1);
            }
            11 => {
                // NT、TF を立ててカーネルに入る。TF はカーネルの最初の命令で例外になる
                asm!("pushfd", "or dword ptr [esp], 0x4000", "popfd");
                denied(call(0, [0; 3], 0));
                asm!(
                    "push ebx", "push esi", "push edi", "push ebp", "mov ecx, esp", "lea edx, [2f]",
                    "pushfd", "or dword ptr [esp], 0x100", "popfd", "sysenter",
                    "2:", "pop ebp", "pop edi", "pop esi", "pop ebx",
                    inout("eax") op::CALL => _, out("ecx") _, out("edx") _,
                );
                exit(1);
            }
            12 => {
                // init が xmm0 に入れた値が残っていれば、ほかのプロセスの計算が見える
                let mut seen = [0u32; 4];
                asm!("movups [{}], xmm0", in(reg) &mut seen);
                if seen != [0; 4] {
                    exit(0);
                }
                asm!("movups xmm0, [{}]", in(reg) &[1u32; 4]);
                exit(1);
            }
            13 => asm!("mov esp, 0", "push 0"),
            // init が終わらせるまで CPU を離さない
            _ => loop {
                asm!("nop");
            },
        }
    }
    exit(0)
}
