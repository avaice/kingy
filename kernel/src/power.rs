// 電源を切る・再起動する・スリープする
use crate::{acpi, audio, cores, cpu, disk, graphics, io, keyboard, lock, log, mouse, process, system_ui, timer};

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

// --- スリープ ---
// 画面を復帰させるには GPU ごとの初期化が要るので、ACPI の S3 は使わない。
// アプリを止めて画面を消し、起こされるまで CPU を休ませる

const QUIET: u64 = 700; // スリープさせたキーの押しっぱなしで起きないよう、キーがこれだけ止まるまでは無視する（ms）
const JUST_WOKEN: u64 = 3000; // 復帰してから、電源ボタンで電源を切らない間（ms）

static mut SLEEPING: bool = false;
static mut FREEZING: bool = false; // スリープする前に、ほかのコアのアプリを止めている
static mut REQUESTED: bool = false;
static mut QUIET_UNTIL: u64 = 0;
static mut JUST_WOKEN_UNTIL: u64 = 0;

type Change = extern "C" fn(asleep: bool);
static mut DRIVERS: [Option<Change>; 8] = [None; 8];

// スリープに入るときと復帰するときに呼ぶ関数を、ドライバが届け出る
pub fn register(change: Change) {
    match unsafe { (*(&raw mut DRIVERS)).iter_mut().find(|slot| slot.is_none()) } {
        Some(slot) => *slot = Some(change),
        None => log::text(b"power: too many drivers"),
    }
}

fn tell_drivers(asleep: bool) {
    for change in unsafe { *(&raw const DRIVERS) }.into_iter().flatten() {
        change(asleep);
    }
}

pub fn sleeping() -> bool {
    unsafe { SLEEPING }
}

// アプリを動かさない
pub fn frozen() -> bool {
    unsafe { SLEEPING || FREEZING }
}

// 復帰したばかりで、起こすつもりの操作がまだ届くかもしれない
pub fn just_woken() -> bool {
    timer::ticks() < unsafe { JUST_WOKEN_UNTIL }
}

// ホームのタスクが、次に poll したときにスリープする
pub fn request_sleep() {
    unsafe { REQUESTED = true };
}

// ここから下は、割り込みを止めた状態で呼ぶ

// ホームのループから呼ばれる。スリープ中なら、次の割り込みまで休んで true を返す
pub fn poll() -> bool {
    if !sleeping() {
        if !unsafe { REQUESTED } || disk::busy() || system_ui::booting() || process::holding() {
            return false;
        }
        disk::locked(disk::sync);
        unsafe { FREEZING = true };
        process::empty_cores();
        unsafe { FREEZING = false };
        // 待っている間に、ディスクを使い始めたアプリがあれば、終わってからやり直す。取り消されたかもしれない
        if disk::busy() || !core::mem::take(unsafe { &mut *(&raw mut REQUESTED) }) {
            return false;
        }
        sleep();
    }
    if mouse::pressed() {
        wake_by_input();
        return true;
    }
    if process::others_ready() {
        // カーネルの仕事（ACPI の読み取りなど）が動いている
        timer::set_slow(false);
        process::schedule();
    } else {
        timer::set_slow(true);
        rest();
    }
    true
}

fn sleep() {
    log::text(b"power: sleep");
    audio::stop();
    unsafe {
        SLEEPING = true;
        QUIET_UNTIL = timer::ticks() + QUIET;
    }
    graphics::hide();
    tell_drivers(true);
    // 休んでいるコアも、深く休ませる
    for core in 1..cores::count() {
        cores::interrupt(core);
    }
}

pub fn wake() {
    unsafe { REQUESTED = false };
    if !sleeping() {
        return;
    }
    unsafe {
        SLEEPING = false;
        JUST_WOKEN_UNTIL = timer::ticks() + JUST_WOKEN;
    }
    timer::set_slow(false);
    if !graphics::show() {
        process::redraw();
    }
    tell_drivers(false);
    keyboard::clear();
    acpi::refresh();
    process::wake_all();
    log::text(b"power: wake");
}

// キーかボタンが押された。ふたを閉じている間は、画面に当たって押されたものとみなす。起きたら true
pub fn wake_by_input() -> bool {
    let now = timer::ticks();
    if now < unsafe { QUIET_UNTIL } {
        unsafe { QUIET_UNTIL = now + QUIET };
        return false;
    }
    if acpi::lid_closed() {
        return false;
    }
    wake();
    true
}

// 次の割り込みまで、このコアを休ませる
pub fn rest() {
    static MONITORED: u64 = 0;
    match deepest() {
        // ecx = 1: 割り込みを止めていても、届いたら起きる
        Some(hint) => unsafe {
            lock::release();
            core::arch::asm!("monitor", in("eax") &raw const MONITORED as usize, in("ecx") 0, in("edx") 0, options(nostack));
            core::arch::asm!("mwait", in("eax") hint, in("ecx") 1, options(nostack));
        },
        None => lock::leave_and_halt(),
    }
    lock::enter();
}

// 一番深い省電力状態を選ぶ、mwait の値。タイマーが止まり得る CPU では使わない
fn deepest() -> Option<u32> {
    const MONITOR: u32 = 1 << 3;
    const EXTENSIONS: u32 = 0b11; // 状態の一覧があり、割り込みを止めたまま待てる
    if !timer::always_running() || cpu::__cpuid(1).ecx & MONITOR == 0 {
        return None;
    }
    let leaf = cpu::__cpuid(5);
    if leaf.ecx & EXTENSIONS != EXTENSIONS {
        return None;
    }
    // edx は 4bit ずつ、C0 から C7 までの段階の数
    (1..8).rev().find(|state| leaf.edx >> (4 * state) & 0xF != 0).map(|state| (state - 1) << 4)
}
