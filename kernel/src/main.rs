#![no_std]
#![no_main]
// インストーラーとしてビルドすると、デスクトップとアプリの部分は使わない
#![cfg_attr(feature = "installer", allow(dead_code, unused_imports))]

#[cfg(target_arch = "x86")]
#[path = "../../shared/mem32.rs"]
mod mem32;
#[cfg(target_arch = "x86")]
use core::arch::x86 as cpu;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64 as cpu;

// pushad (32 byte) と DS/ES (各2 byte) の上が CPU の積んだフレーム。ユーザーの DS/ES は null の場合もある。
#[cfg(target_arch = "x86")]
macro_rules! irq32 {
    ($handler:ident, $skip:literal) => {
        core::arch::naked_asm!(
            "pushad", "push ds", "push es", "mov ax, 0x10", "mov ds, ax", "mov es, ax",
            "cld", "mov ebp, esp", "lea eax, [ebp+36]", "and esp, -16", "sub esp, 12",
            "push eax", "call {handler}", "mov esp, ebp", "pop es", "pop ds", "popad",
            "add esp, {skip}", "iretd", handler = sym $handler, skip = const $skip,
        )
    };
}

mod gdt;
mod font;
mod fontdata;
mod shared_file;
mod glyph;
mod graphics;
mod io;
mod lock;
mod cores;
mod keyboard;
mod mouse;
mod desktop;
mod exception;
mod idt;
mod syscall;
mod screenshot;
mod pic;
mod timer;
mod memory;
mod paging;
mod user;
mod system_ui;
mod kbmp;
mod launcher;
mod process;
mod embed;
mod reserve;
mod table;
mod pci;
mod js_driver;
mod usb;
mod xhci;
mod ehci;
mod uhci;
mod hid;
mod hpet;
mod usb_input;
mod usb_keyboard;
mod usb_touchpad;
mod usb_storage;
mod ahci;
mod nvme;
mod internal;
mod disk;
mod gpt;
mod drives;
mod fat32;
mod format;
mod driver_api;
mod drivers;
mod net;
mod rtc;
mod entropy;
mod display;
mod config;
mod language;
mod timezone;
mod touchpad;
mod profile;
mod audio;
mod light;
mod log;
mod update;
mod power;
mod acpi;
mod qemu;
#[cfg(feature = "installer")]
mod installer;
#[cfg(feature = "lab")]
mod lab;
#[allow(dead_code)]
#[path = "../../shared/remote_update.rs"]
mod remote_update;

use core::panic::PanicInfo;
use keyboard::{Key, Keyboard};


unsafe extern "C" {
    static __bss_start: u8;
    static __bss_end: u8;
}

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    // bss(初期値0の変数) の値を初期化する
    unsafe {
        // ポインタを取る
        let start = &raw const __bss_start as *mut u8;
        let end = &raw const __bss_end as usize; // startは始点のポインタとして使うけど、endはアドレスの値だけ知れればいいからusize

        core::ptr::write_bytes(start, 0, end - start as usize);
    }

    // アプリが小数の計算や SSE の命令を使えるようにする（カーネル自身は使わない）
    //   CR0: EM を消して MP を立てる。CR4: OSFXSR と OSXMMEXCPT を立てる
    unsafe {
        core::arch::asm!(
            "mov {tmp}, cr0", "and {tmp}, -5", "or {tmp}, 2", "mov cr0, {tmp}",
            "mov {tmp}, cr4", "or {tmp}, 0x600", "mov cr4, {tmp}",
            "fninit",
            tmp = out(reg) _,
        );
    }

    memory::init(); // E820 の一覧が上書きされる前に読む
    gdt::init();
    paging::init();
    log::init();
    #[cfg(feature = "lab")]
    lab::init();
    process::init();
    qemu::init();
    system_ui::draw_boot();
    system_ui::boot_status(b"Starting devices");
    idt::init();
    pic::init();
    uhci::release_ps2();
    mouse::init();
    timer::init();
    #[cfg(feature = "lab")]
    lab::watch();
    // ローダーのスタックは 0x7000 から下。無線の初期化から USB の読み書きまで
    // 呼び出しが重なるので、割り込みを受け付ける前に専用のスタックに移る。
    unsafe {
        let base = (&raw mut BOOT_STACK.0).cast::<u8>();
        #[cfg(feature = "lab")]
        base.write_bytes(0xA5, BOOT_STACK_SIZE);
        let top = base.add(BOOT_STACK_SIZE);
        core::arch::asm!(
            #[cfg(target_arch = "x86_64")]
            "mov rsp, {top}",
            #[cfg(target_arch = "x86")]
            "mov esp, {top}",
            "call {entry}",
            top = in(reg) top,
            entry = sym run,
            options(noreturn),
        );
    }
}

const BOOT_STACK_SIZE: usize = 64 * 1024;
#[repr(align(16))]
struct BootStack([u8; BOOT_STACK_SIZE]);
static mut BOOT_STACK: BootStack = BootStack([0; BOOT_STACK_SIZE]);

extern "C" fn run() -> ! {
    lock::leave(); // 割り込みを受け付ける
    timer::sleep(200); // 残りの演出はデスクトップの準備ができてから

    #[cfg(feature = "installer")]
    installer::run();
    #[cfg(not(feature = "installer"))]
    desktop();
}

#[cfg(not(feature = "installer"))]
fn desktop() -> ! {
    let boot_fs = launcher::init();
    if let Some(fs) = boot_fs.as_ref() {
        system_ui::boot_status(b"Loading drivers");
        #[cfg(feature = "lab")]
        lab::save_lines(true);
        pci::snapshot();
        js_driver::boot();
        drivers::load(fs, |_| true);
        #[cfg(feature = "lab")]
        {
            lab::save_lines(false);
            // スタックの下端から、初期値が残った範囲だけ調べる。
            let base = unsafe { (&raw const BOOT_STACK.0).cast::<u8>() };
            let free = (0..BOOT_STACK_SIZE).take_while(|&i| unsafe { base.add(i).read_volatile() == 0xA5 }).count();
            log::line(&[log::Part::Text(b"lab: boot stack used "), log::Part::Number((BOOT_STACK_SIZE - free) as u64)]);
        }
    }
    if let Some(fs) = boot_fs.as_ref() {
        system_ui::boot_status(b"Loading fonts");
        display::load_fonts(fs);
    }
    #[cfg(target_arch = "x86_64")]
    if !cfg!(feature = "lab") {
        cores::start(); // lab は、2 つ目のコアを見張りに使う
    }
    // デスクトップが最初の画面を描くまで、起動画面を残す
    system_ui::boot_status(b"Loading desktop");
    lock::enter();
    if !launcher::open_desktop() {
        system_ui::draw_home();
    }
    lock::leave();
    const STALLED: u64 = 20_000; // デスクトップを開いてから、これだけたっても出なければログを出す（ms）
    let mut stalled_at = timer::ticks() + STALLED;

    // ここから下はホーム画面（タスク0）。画面を触っている間は、他のタスクに切り替わらないように割り込みを止める
    let mut keyboard = Keyboard::new();
    loop {
        lock::enter();
        #[cfg(feature = "lab")]
        lab::poll();
        acpi::poll();
        usb_input::poll();
        if power::poll() {
            lock::leave();
            unsafe { core::arch::asm!("nop") }; // sti の次の命令までは割り込まれない
            continue;
        }
        net::wifi::poll();
        let was_home = process::at_home();
        if let Some((app, argument)) = (!system_ui::booting()).then(qemu::take_autorun).flatten() {
            launcher::autorun(app, argument);
        }
        mouse::poll();
        process::settle();
        if system_ui::booting() && timer::ticks() >= stalled_at {
            system_ui::show_stalled_boot();
            stalled_at = timer::ticks() + 1000;
        }
        if was_home && !process::at_home() {
            keyboard = Keyboard::new();
        }
        let Some(code) = process::pop_key() else {
            // かな漢字変換の辞書を、使われる前に少しずつ読んでおく。読み終わるまでは CPU を止めない
            if !system_ui::booting() && shared_file::step() {
                process::schedule();
            } else {
                process::idle();
            }
            lock::leave();
            continue;
        };
        match keyboard.process(code.into()) {
            Some(Key::Escape) if system_ui::is_crushed() => system_ui::dismiss(),
            _ if system_ui::is_crushed() => {}
            Some(key) => {
                launcher::key(key);
                if !process::at_home() {
                    keyboard = Keyboard::new();
                }
            }
            None => {}
        }
        lock::leave();
    }
}

// fn halt() -> ! {
//     loop {
//         unsafe { core::arch::asm!("hlt") }
//     }
// }

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    unsafe { core::arch::asm!("cli") };
    cores::stop_others();
    // QEMU でログを COM1 に出しているときは、理由も出す（./dev.sh check が見る）。
    // core::fmt を使うとカーネルが 30KB 余り増えるので、決まった文の理由と場所だけを出す
    if qemu::serial_enabled() {
        qemu::serial_text(b"kernel panic: ");
        qemu::serial_text(info.message().as_str().unwrap_or("(formatted message)").as_bytes());
        if let Some(at) = info.location() {
            qemu::serial_text(b" at ");
            qemu::serial_text(at.file().as_bytes());
            qemu::serial_text(b":");
            qemu::serial_number(at.line() as u64);
        }
        qemu::serial_text(b"\n");
    }
    #[cfg(feature = "lab")]
    lab::died(&[
        log::Part::Text(b"kernel panic: "),
        log::Part::Text(info.message().as_str().unwrap_or("(formatted message)").as_bytes()),
        log::Part::Text(b" at "),
        log::Part::Text(info.location().map_or("", |at| at.file()).as_bytes()),
        log::Part::Text(b":"),
        log::Part::Number(info.location().map_or(0, |at| at.line()) as u64),
    ]);
    graphics::reset_target();
    graphics::clear(0);
    
    let left = (graphics::width() - 320) / 2;
    graphics::rect(left, 160, 320, font::LINE + 20, graphics::color::YELLOW);
    font::draw_text(left + 20, 170, b"Kingy has PANIC!", graphics::color::BLACK);
    font::draw_text(left, 240, info.message().as_str().unwrap_or("").as_bytes(), graphics::color::WHITE);
    if let Some(at) = info.location() {
        font::draw_text(left, 240 + font::LINE, at.file().as_bytes(), graphics::color::WHITE);
        font::draw_number(left, 240 + 2 * font::LINE, at.line() as u64, graphics::color::WHITE);
    }
    
    loop {
        unsafe { core::arch::asm!("hlt") }
    }
}

// i586 Linux 用の core が参照する。panic=abort なので巻き戻しは行わない。
#[cfg(target_arch = "x86")]
#[unsafe(no_mangle)]
pub extern "C" fn rust_eh_personality() {}
