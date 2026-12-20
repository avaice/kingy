use crate::{entropy, io::{inb, outb}, pic, process, profile};

const PIT_FREQ: u32 = 1_193_182; // PITは1秒に 1,193,182 回振動する
const HZ: u32 = 1000; // 1秒に1000回タイマー発生
static mut TICKS: u64 = 0;
static mut TSC_HZ: u64 = 0; // CPU のクロック（TSC）が1秒に進む数

pub fn init() {
    let divisor = PIT_FREQ / HZ;
    unsafe {
        outb(0x43, 0x36); // 一定間隔で鳴らし続ける
        outb(0x40, divisor as u8);        // 下位8bit
        outb(0x40, (divisor >> 8) as u8); // 上位8bit
    }

    // TSC の進む速さを、PIT で 20ms 計って求める
    let start = entropy::rdtsc();
    delay_us(20_000);
    unsafe { TSC_HZ = (entropy::rdtsc() - start) * 50 };
}

pub fn tsc_hz() -> u64 {
    unsafe { TSC_HZ }
}

// 割り込まれたときのスタック（timer_entry が積んだレジスタと、CPU が積んだ戻り先）
#[repr(C)]
struct Frame {
    #[cfg(target_arch = "x86_64")]
    saved: [u64; 9],
    rip: usize,
    cs: usize,
}

#[unsafe(naked)]
pub extern "C" fn timer_entry() {
    #[cfg(target_arch = "x86")]
    irq32!(timer_handler, 0);
    #[cfg(target_arch = "x86_64")]
    core::arch::naked_asm!(
        // 作業中のレジスタを退避
        "push rax", "push rcx", "push rdx", "push rsi", "push rdi",
        "push r8", "push r9", "push r10", "push r11",
        "cld",
        "mov rdi, rsp",
        "call {handler}", // Rustの関数を呼ぶ
        // 退避したレジスタを元に戻す
        "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rax",
        "iretq", // 割り込まれた場所に戻る
        handler = sym timer_handler,
    )
}

extern "C" fn timer_handler(frame: &Frame) {
    let ticks = unsafe {
        TICKS += 1;
        TICKS
    };

    if !crate::system_ui::booting() {
        if ticks % 16 == 0 {
            crate::desktop::flush();
        }
        if ticks % 50 == 0 {
            crate::system_ui::update_network();
        }
        if ticks % 200 == 0 {
            crate::system_ui::update_memory();
        }
        if ticks % 1000 == 0 {
            crate::system_ui::update_clock();
        }
    }
    crate::usb_mouse::tick();
    crate::net::tick(); // 届いているフレームを取り込む
    crate::entropy::add(crate::entropy::rdtsc()); // タイマーと CPU のクロックのずれは、少しずつばらつく
    profile::sample(process::current(), frame.rip as u64);
    crate::audio::tick(ticks);
    crate::system_ui::tick(ticks);
    pic::end_of_interrupt();
    if frame.cs & 3 == 3 {
        process::finish_close_request();
    }
    crate::mouse::tick();
    process::tick(ticks);
}

// 起動してからのミリ秒
pub fn ticks() -> u64 {
    // x86 では 2 回のロードの間にタイマーが桁上がりしたら読み直す。
    #[cfg(target_arch = "x86")]
    unsafe {
        let words = (&raw const TICKS).cast::<u32>();
        loop {
            let hi = words.add(1).read_volatile();
            let lo = words.read_volatile();
            if hi == words.add(1).read_volatile() {
                return (hi as u64) << 32 | lo as u64;
            }
        }
    }
    #[cfg(target_arch = "x86_64")]
    unsafe { core::ptr::read_volatile(&raw const TICKS) }
}

// ms ミリ秒待つ（割り込みが有効なときだけ使える）
pub fn sleep(ms: u64) {
    let end = ticks() + ms;
    while ticks() < end {
        unsafe { core::arch::asm!("hlt") };
    }
}

// us マイクロ秒待つ。割り込みが止まっていても使えるよう、PIT のチャンネル2を一回だけ数えさせる
pub fn delay_us(us: u64) {
    let mut left = us;
    while left > 0 {
        let chunk = left.min(50_000); // 16bit で数えられるのは約55msまで
        let count = (PIT_FREQ as u64 * chunk / 1_000_000).max(1) as u16;
        unsafe {
            outb(0x61, (inb(0x61) & !0x02) | 0x01); // スピーカーは鳴らさず、数え始める
            outb(0x43, 0xB0); // チャンネル2、0になったら止まる
            outb(0x42, count as u8);
            outb(0x42, (count >> 8) as u8);
            while inb(0x61) & 0x20 == 0 {}
        }
        left -= chunk;
    }
}
