//! 呼び出しの往復を測る。arg = 0 なら返事をする側（1 = 受け口）、1 なら測る側（1 = 記録、2 = 送り口）
#![no_std]
#![no_main]

use user::*;

const TIMES: u32 = 10000;

fn time(f: impl Fn()) -> u32 {
    let now = || unsafe { core::arch::x86::_rdtsc() } as u32;
    let start = now();
    (0..TIMES).for_each(|_| f());
    now().wrapping_sub(start) / TIMES
}

#[unsafe(no_mangle)]
extern "C" fn main(arg: u32) -> ! {
    if arg == 0 {
        loop {
            let _ = reply_recv(1, [0; 3], 0);
        }
    }
    // 100 命令の列で、1 命令あたりの目盛りを求める
    let scale = time(|| unsafe { core::arch::asm!(".rept 100", "nop", ".endr") });
    let null = time(|| assert!(close(0).is_err()));
    let round = time(|| assert!(call(2, [1, 2, 3], 0).is_ok()));
    say!(1, "bench: 100 nops {scale}, kernel entry {null}, round trip {round}");
    exit(0)
}
