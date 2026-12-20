#![no_std]
#![no_main]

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
mod webfont;
mod glyph;
mod graphics;
mod io;
mod keyboard;
mod mouse;
mod desktop;
mod exception;
mod idt;
mod syscall;
mod pic;
mod timer;
mod memory;
mod paging;
mod user;
mod system_ui;
mod kbmp;
mod launcher;
mod start_menu;
mod app_menu;
mod process;
mod embed;
mod reserve;
mod table;
mod pci;
mod usb;
mod xhci;
mod ehci;
mod uhci;
mod hid;
mod usb_mouse;
mod usb_storage;
mod disk;
mod drives;
mod fat32;
mod driver_api;
mod drivers;
mod net;
mod rtc;
mod entropy;
mod display;
mod config;
mod language;
mod timezone;
mod profile;
mod audio;
mod log;
mod log_view;
mod association;
mod dictionary;
mod update;
mod power;
mod acpi;
mod qemu;
#[allow(dead_code)]
#[path = "../../shared/remote_update.rs"]
mod remote_update;
mod sentence;
#[path = "../../shared/romaji.rs"]
mod romaji;
#[path = "../../shared/ime.rs"]
mod ime;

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
    process::init();
    graphics::reserve_overlay();
    qemu::init();
    system_ui::draw_boot();
    system_ui::boot_status(b"Starting devices");
    idt::init();
    pic::init();
    uhci::release_ps2();
    mouse::init();
    timer::init();
    unsafe { core::arch::asm!("sti") }; // 割り込みを受け付ける
    timer::sleep(1000); // 起動ロゴと進捗が見えるように待つ

    let boot_fs = launcher::init();
    if let Some(fs) = boot_fs.as_ref() {
        system_ui::boot_status(b"Loading drivers");
        drivers::load(fs);
    }
    start_menu::load(); // バーに固定したアプリを出す
    if let Some(fs) = launcher::fs() {
        system_ui::boot_status(b"Loading sound settings");
        audio::apply(fs);
    }
    if let Some(fs) = boot_fs.as_ref() {
        system_ui::boot_status(b"Loading fonts");
        display::apply_at_boot(fs);
    }
    // デスクトップが最初の画面を描くまで、起動画面を残す
    system_ui::boot_status(b"Loading desktop");
    unsafe { core::arch::asm!("cli") };
    if !launcher::open_desktop() {
        system_ui::draw_home();
    }
    unsafe { core::arch::asm!("sti") };
    audio::chime(); // コーデックの電源を入れた直後は音が出ないので、ホーム画面が出てから鳴らす

    // ここから下はホーム画面（タスク0）。画面を触っている間は、他のタスクに切り替わらないように割り込みを止める
    let mut keyboard = Keyboard::new();
    net::wifi::connect();
    loop {
        unsafe { core::arch::asm!("cli") };
        audio::save();
        net::wifi::poll();
        acpi::poll();
        usb_mouse::poll();
        if log_view::take_request() {
            process::toggle_log();
        }
        if start_menu::take_request() {
            start_menu::toggle();
        }
        let was_home = process::at_home();
        if let Some((app, argument)) = qemu::take_autorun() {
            launcher::autorun(app, argument);
        }
        mouse::poll();
        process::settle();
        if was_home && !process::at_home() {
            keyboard = Keyboard::new();
        }
        let Some(code) = process::pop_key() else {
            start_menu::blink();
            log_view::refresh();
            process::idle();
            continue;
        };
        match keyboard.process(code) {
            Some(key) if log_view::is_open() => log_view::key(key, keyboard.shift_pressed()),
            Some(Key::Escape) if system_ui::is_crushed() => system_ui::dismiss(),
            _ if system_ui::is_crushed() => {}
            Some(key) if app_menu::is_open() => app_menu::key(key),
            Some(key) if start_menu::is_open() => start_menu::key(key),
            Some(key) => {
                launcher::key(key);
                if !process::at_home() {
                    keyboard = Keyboard::new();
                }
            }
            None => {}
        }
        unsafe { core::arch::asm!("sti") };
    }
}

// fn halt() -> ! {
//     loop {
//         unsafe { core::arch::asm!("hlt") }
//     }
// }

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    unsafe { core::arch::asm!("cli") };
    graphics::clear(0);
    
    let left = (graphics::width() - 320) / 2;
    graphics::rect(left, 160, 320, font::LINE + 20, graphics::color::YELLOW);
    font::draw_text(left + 20, 170, b"Kingy has PANIC!", graphics::color::BLACK);
    
    loop {
        unsafe { core::arch::asm!("hlt") }
    }
}

// i586 Linux 用の core が参照する。panic=abort なので巻き戻しは行わない。
#[cfg(target_arch = "x86")]
#[unsafe(no_mangle)]
pub extern "C" fn rust_eh_personality() {}
