mod local;

use crate::{entropy, hpet::Hpet, io::{inb, outb}, lock, log, pic, process, profile};

const PIT_FREQ: u32 = 1_193_182; // PITは1秒に 1,193,182 回振動する
const HZ: u32 = 1000; // 1秒に1000回タイマー発生
static mut TICKS: u64 = 0;
const SLOW: u64 = 50; // スリープ中の割り込みの間隔（ms。PIT で数えられるのは約55msまで）
static mut STEP: u64 = 1; // 今の割り込みの間隔（ms）
static mut TSC_HZ: u64 = 0; // CPU のクロック（TSC）が1秒に進む数
static mut LOCAL: Option<local::Local> = None;
static mut HPET: Option<Hpet> = None; // PIT が動かないときに使う

pub fn init() {
    unsafe {
        STEP = 1;
        start_pit(1);
        // ACPI 初期化後に PIT の割り込みが止まる機器もあるため、ARAT を優先する。
        if let Some((timer, freq)) = local::Local::start(HZ) {
            TSC_HZ = freq;
            LOCAL = Some(timer);
            log::text(b"timer: local APIC");
            return;
        }
        if !pit_running() {
            HPET = Hpet::start(HZ);
            log::text(if (*(&raw const HPET)).is_some() { b"timer: HPET" } else { b"timer: not running" });
        }
    }

    // TSC の進む速さを、 20ms 計って求める（途中で設定し直さないよう、一度に数えさせる）
    let start = entropy::rdtsc();
    wait(20_000, 20_000);
    unsafe { TSC_HZ = (entropy::rdtsc() - start) * 50 };
}

// PIT を ms ミリ秒ごとに鳴らす
fn start_pit(ms: u64) {
    let divisor = (PIT_FREQ as u64 * ms / HZ as u64) as u16;
    unsafe {
        outb(0x43, 0x36); // 一定間隔で鳴らし続ける
        outb(0x40, divisor as u8);        // 下位8bit
        outb(0x40, (divisor >> 8) as u8); // 上位8bit
    }
}

// 割り込みの間隔を、スリープ中の長いものにするか、1ms に戻す。割り込みを止めた状態で呼ぶ
pub fn set_slow(slow: bool) {
    let step = if slow { SLOW } else { 1 };
    unsafe {
        if STEP == step {
            return;
        }
        STEP = step;
        if let Some(timer) = (*(&raw const LOCAL)).as_ref() {
            timer.set_period(step as u32);
        } else if let Some(hpet) = (*(&raw const HPET)).as_ref() {
            hpet.set_period(step as u32);
        } else {
            start_pit(step);
        }
    }
}

// 省電力状態でも動くタイマーを使っている（CPU を深く休ませても、割り込みが届く）
pub fn always_running() -> bool {
    unsafe { (*(&raw const LOCAL)).is_some() }
}

// BIOS を呼ぶ前に、割り込みを止めた状態で呼ぶ。戻ったら init で動かし直す
pub fn stop() {
    if let Some(timer) = unsafe { (*(&raw mut LOCAL)).take() } {
        timer.stop();
    }
}

// PIT のチャンネル0が数えているか（クロックが止められていると、同じ数のまま変わらない）
fn pit_running() -> bool {
    let count = || unsafe {
        outb(0x43, 0x00); // チャンネル0の今の数を読む
        [inb(0x40), inb(0x40)]
    };
    let first = count();
    (0..1000).any(|_| count() != first)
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

// 起動したコアが、アプリを動かしているほかのコアに 1ms ごとに送る割り込み
#[cfg(target_arch = "x86_64")]
pub const CORE_VECTOR: usize = 0xF0;

#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub extern "C" fn core_entry() {
    core::arch::naked_asm!(
        "push rax", "push rcx", "push rdx", "push rsi", "push rdi",
        "push r8", "push r9", "push r10", "push r11",
        "cld",
        "mov rdi, rsp",
        "call {handler}",
        "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rax",
        "iretq",
        handler = sym core_handler,
    )
}

// ほとんどの回は、することがないので、ロックを取らずに戻る
#[cfg(target_arch = "x86_64")]
extern "C" fn core_handler(frame: &Frame) {
    crate::cores::end_of_interrupt();
    crate::cores::answer_forget(crate::cores::index());
    profile::sample(process::current(), frame.rip as u64);
    if !process::slice_over() {
        return;
    }
    lock::enter();
    if frame.cs & 3 == 3 {
        process::finish_close_request();
    }
    process::schedule();
    lock::release();
}

extern "C" fn timer_handler(frame: &Frame) {
    lock::enter();
    let ticks = unsafe {
        TICKS += STEP;
        TICKS
    };

    if !crate::system_ui::booting() && !crate::power::sleeping() {
        if ticks % 16 == 0 {
            crate::desktop::flush();
        }
    }
    #[cfg(feature = "lab")]
    crate::lab::tick(ticks);
    crate::acpi::tick();
    crate::usb_input::tick();
    crate::net::tick(); // 届いているフレームを取り込む
    crate::entropy::add(crate::entropy::rdtsc()); // タイマーと CPU のクロックのずれは、少しずつばらつく
    profile::sample(process::current(), frame.rip as u64);
    crate::audio::tick(ticks);
    crate::system_ui::tick(ticks);
    if let Some(timer) = unsafe { (*(&raw const LOCAL)).as_ref() } {
        timer.end_of_interrupt();
    } else {
        pic::end_of_interrupt();
    }
    if frame.cs & 3 == 3 {
        process::finish_close_request();
    }
    crate::mouse::tick();
    process::tick(ticks);
    lock::release();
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

// us マイクロ秒待つ。割り込みが止まっていても使えるよう、TSC、HPET または PIT のチャンネル2で測る。
// 1ms ずつ、割り込みを止めて数えさせる（割り込みの中の delay_us が途中で設定し直さないように）。
// PIT が数え終わらなくても、TSC（測る前は読む回数）で区切って戻る
pub fn delay_us(us: u64) {
    if unsafe { (*(&raw const LOCAL)).is_some() } {
        let cycles = us.saturating_mul(tsc_hz()).div_ceil(1_000_000);
        let start = entropy::rdtsc();
        while entropy::rdtsc().wrapping_sub(start) < cycles {
            core::hint::spin_loop();
        }
        return;
    }
    wait(us, 1000);
}

// delay_us の中身。一度に数えさせるのは chunk_us まで（16bit で数えられるのは約55msまで）
fn wait(us: u64, chunk_us: u64) {
    if let Some(hpet) = unsafe { (*(&raw const HPET)).as_ref() } {
        return hpet.wait(us);
    }
    const SPINS: u32 = 1_000_000; // TSC の速さが分かる前の上限（port の読み 1 回は 1us ほど）
    let mut left = us;
    while left > 0 {
        let chunk = left.min(chunk_us);
        let count = (PIT_FREQ as u64 * chunk / 1_000_000).max(1) as u16;
        let tsc_hz = unsafe { TSC_HZ };
        lock::with(|| unsafe {
            outb(0x61, (inb(0x61) & !0x02) | 0x01); // スピーカーは鳴らさず、数え始める
            outb(0x43, 0xB0); // チャンネル2、0になったら止まる
            outb(0x42, count as u8);
            outb(0x42, (count >> 8) as u8);
            // 予定の 4 倍 + 1ms で諦める
            let limit = entropy::rdtsc() + tsc_hz / 1_000_000 * (4 * chunk + 1000);
            let mut spins = 0u32;
            while inb(0x61) & 0x20 == 0 {
                spins += 1;
                if if tsc_hz != 0 { entropy::rdtsc() > limit } else { spins >= SPINS } {
                    break;
                }
            }
        });
        left -= chunk;
    }
}
