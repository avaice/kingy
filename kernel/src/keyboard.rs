use crate::{config, fat32::Fat32, io, pic, process};

#[path = "../../shared/keyboard.rs"]
mod decoder;
pub use decoder::{Key, Keyboard};

const QUEUE_SIZE: usize = 64;
static mut QUEUE: [u8; QUEUE_SIZE] = [0; QUEUE_SIZE];
static mut HEAD: usize = 0; // 挿入する位置
static mut TAIL: usize = 0; // 取り出す位置

fn push(code: u8) {
    unsafe {
        let next = (HEAD + 1) % QUEUE_SIZE;
        if next == TAIL {
            return; // リングバッファが満杯なら入れない
        }
        QUEUE[HEAD] = code;
        HEAD = next;
    }
}

// 割り込みを止めた状態で呼ぶ
pub fn pop() -> Option<u8> {
    unsafe {
        if TAIL == HEAD {
            None
        } else {
            let code = QUEUE[TAIL];
            TAIL = (TAIL + 1) % QUEUE_SIZE;
            Some(code)
        }
    }
}

pub fn clear() {
    unsafe {
        TAIL = HEAD;
        // Alt+Tab などで離したキーは元のアプリに届かないので、切り替え先に今の状態を渡す。
        push(0xE0);
        push(if RIGHT_ALT { 0x38 } else { 0xB8 });
        push(if LEFT_ALT { 0x38 } else { 0xB8 });
        push(if LEFT_SHIFT { 0x2A } else { 0xAA });
        push(if RIGHT_SHIFT { 0x36 } else { 0xB6 });
        push(if CTRL { 0x1D } else { 0x9D });
    }
}

// キーを読むタスクが変わった。残っているキーは捨てずに、押している Shift などを新しい受け手に伝える
pub fn resync() {
    unsafe {
        push(0xE0);
        push(if RIGHT_ALT { 0x38 } else { 0xB8 });
        push(if LEFT_ALT { 0x38 } else { 0xB8 });
        push(if LEFT_SHIFT { 0x2A } else { 0xAA });
        push(if RIGHT_SHIFT { 0x36 } else { 0xB6 });
        push(if CTRL { 0x1D } else { 0x9D });
    }
}

// キーボードに読まれないまま残っているキーを捨てる（残っていると、次のキーの割り込みが来ない）
pub fn flush() {
    for _ in 0..32 {
        if unsafe { io::inb(0x64) } & 1 == 0 {
            break;
        }
        unsafe { io::inb(0x60) };
        crate::timer::delay_us(50); // 続きがあれば、コントローラが次の1バイトを出すまで待つ
    }
}

// 日本語入力を切り替えるキー。USB メモリの system/config/ime.ini に書かれたとおりにする
//
//   toggle=ctrl+space
const CONFIG: &[u8] = b"system/config/ime.ini";

#[derive(Clone, Copy)]
enum Toggle {
    AltGrave, // Alt+`（日本語キーボードでは Alt+半角/全角）
    Grave,    // ` だけ（日本語キーボードでは 半角/全角）。` は打てなくなる
    CtrlSpace,
    ShiftSpace,
    CapsLock,
}

static mut TOGGLE: Toggle = Toggle::AltGrave;

// ime.ini を読んで、そのとおりのキーにする。ファイルがなかったり、知らないキーだったりしたら Alt+`
pub fn apply(fs: &Fat32) {
    let mut text = [0; 64];
    let toggle = match config::read(fs, CONFIG, &mut text).and_then(|text| config::value(text, b"toggle")) {
        Some(b"grave") => Toggle::Grave,
        Some(b"ctrl+space") => Toggle::CtrlSpace,
        Some(b"shift+space") => Toggle::ShiftSpace,
        Some(b"capslock") => Toggle::CapsLock,
        _ => Toggle::AltGrave,
    };
    unsafe { TOGGLE = toggle };
}

// どのアプリが前にいても効くキー（Super, Super+D, Alt+Tab, F12, 日本語入力の切り替え, 音量キー）
enum Hotkey {
    Start, // Super だけを押して離したら、スタートメニュー
    Home,
    Next,
    Log,  // ログビューア（F12）
    Kana, // 日本語入力の切り替え
    Volume(isize), // 音量を変える段数（0 = 消音の切り替え）
}

static mut EXTENDED: bool = false;
static mut LEFT_ALT: bool = false;
static mut RIGHT_ALT: bool = false;
static mut CTRL: bool = false;
static mut LEFT_SHIFT: bool = false;
static mut RIGHT_SHIFT: bool = false;
static mut SUPER: bool = false;
static mut SUPER_ALONE: bool = false; // Super を押してから、ほかのキーを押していない
static mut Y_DOWN: bool = false;

fn hotkey(code: u8) -> Option<Hotkey> {
    unsafe {
        if code == 0xE0 {
            EXTENDED = true;
            return None;
        }
        let extended = EXTENDED;
        EXTENDED = false;
        if code & 0x80 == 0 && !(extended && matches!(code, 0x5B | 0x5C)) {
            SUPER_ALONE = false;
        }
        match (extended, code) {
            (false, 0x38 | 0xB8) => LEFT_ALT = code == 0x38,
            (true, 0x38 | 0xB8) => RIGHT_ALT = code == 0x38,
            (_, 0x1D) => CTRL = true, // 左Ctrl（0xE0 が付くと右Ctrl）
            (_, 0x9D) => CTRL = false,
            (false, 0x2A | 0xAA) => LEFT_SHIFT = code == 0x2A,
            (false, 0x36 | 0xB6) => RIGHT_SHIFT = code == 0x36,
            (true, 0x5B | 0x5C) => {
                SUPER_ALONE |= !SUPER; // 押しっぱなしで繰り返し届く分は数えない
                SUPER = true; // 左Super, 右Super
            }
            (true, 0xDB | 0xDC) => {
                SUPER = false;
                if core::mem::take(&mut *(&raw mut SUPER_ALONE)) {
                    return Some(Hotkey::Start);
                }
            }
            (false, 0x20) if SUPER => return Some(Hotkey::Home), // D
            (false, 0x58) => return Some(Hotkey::Log), // F12
            (false, 0x0F) if LEFT_ALT || RIGHT_ALT => return Some(Hotkey::Next), // Tab
            (false, 0x29) if (LEFT_ALT || RIGHT_ALT) && matches!(TOGGLE, Toggle::AltGrave) => return Some(Hotkey::Kana),
            (false, 0x29) if matches!(TOGGLE, Toggle::Grave) => return Some(Hotkey::Kana),
            (false, 0x39) if CTRL && matches!(TOGGLE, Toggle::CtrlSpace) => return Some(Hotkey::Kana),
            (false, 0x39) if (LEFT_SHIFT || RIGHT_SHIFT) && matches!(TOGGLE, Toggle::ShiftSpace) => return Some(Hotkey::Kana),
            (false, 0x3A) if matches!(TOGGLE, Toggle::CapsLock) => return Some(Hotkey::Kana),
            (true, 0x30) => return Some(Hotkey::Volume(1)),      // 音量+
            (true, 0x2E) => return Some(Hotkey::Volume(-1)),     // 音量-
            (true, 0x20) => return Some(Hotkey::Volume(0)),      // ミュート
            _ => {}
        }
        None
    }
}

#[unsafe(naked)]
pub extern "C" fn keyboard_entry() {
    #[cfg(target_arch = "x86")]
    irq32!(keyboard_handler, 0);
    #[cfg(target_arch = "x86_64")]
    core::arch::naked_asm!(
        "push rax", "push rcx", "push rdx", "push rsi", "push rdi",
        "push r8", "push r9", "push r10", "push r11",
        "cld",
        "call {handler}",
        "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rax",
        "iretq",
        handler = sym keyboard_handler,
    )
}

extern "C" fn keyboard_handler() {
    if unsafe { io::inb(0x64) } & 0x21 != 1 {
        pic::end_of_interrupt();
        return;
    }
    let code = unsafe { io::inb(0x60) }; // キーボードから1バイト読む
    crate::entropy::add(crate::entropy::rdtsc() ^ code as u64); // キーを押したタイミングは予測できない
    pic::end_of_interrupt();
    let extended = unsafe { EXTENDED };
    let hotkey = hotkey(code);
    let fresh_y = if !extended && matches!(code, 0x15 | 0x95) {
        let pressed = code == 0x15;
        let was_down = unsafe { Y_DOWN };
        unsafe { Y_DOWN = pressed };
        pressed && !was_down
    } else {
        false
    };
    if process::confirming() {
        if fresh_y {
            process::answer_confirmation(true);
        } else if !extended && matches!(code, 0x31 | 0x01) { // N, Esc
            process::answer_confirmation(false);
        }
        return;
    }
    match hotkey {
        Some(Hotkey::Start) => crate::start_menu::request(), // 描くのは、ホームのタスクがやる
        Some(Hotkey::Home) => process::home(),
        Some(Hotkey::Next) => process::next(),
        Some(Hotkey::Log) => crate::log_view::request(), // 描くのは、ホームのタスクがやる
        Some(Hotkey::Kana) => push(0x70), // カタカナひらがなキーとして、アプリに渡す
        Some(Hotkey::Volume(change)) => {
            crate::audio::press_volume(change);
            push(code); // 前に入れた 0xE0 の続きとして、アプリにも渡す（アプリは知らないキーとして捨てる）
        }
        None => push(code), // リングバッファに入れる
    }
}
