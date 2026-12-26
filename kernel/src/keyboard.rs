use crate::{io, lock, pic, power, process, screenshot};
use driver::Light;

#[path = "../../shared/keyboard.rs"]
#[allow(dead_code)] // Key::Click などはアプリだけが使う
mod decoder;
pub use decoder::{JIS, Key, Keyboard};

const QUEUE_SIZE: usize = 64;
static mut QUEUE: [u8; QUEUE_SIZE] = [0; QUEUE_SIZE];
static mut HEAD: usize = 0; // 挿入する位置
static mut TAIL: usize = 0; // 取り出す位置

pub fn push(code: u8) {
    unsafe {
        let next = (HEAD + 1) % QUEUE_SIZE;
        if next == TAIL {
            return; // リングバッファが満杯なら入れない
        }
        QUEUE[HEAD] = code;
        HEAD = next;
        process::wake_reader();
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

// 日本語入力を切り替えるキー。シェルが設定を読んで SET_IME で渡す（渡されるまでは Alt+`）
#[derive(Clone, Copy)]
enum Toggle {
    AltGrave, // Alt+`（日本語キーボードでは Alt+半角/全角）
    Grave,    // ` だけ（日本語キーボードでは 半角/全角）。` は打てなくなる
    CtrlSpace,
    ShiftSpace,
    CapsLock,
}

static mut TOGGLE: Toggle = Toggle::AltGrave;

// 数は SET_IME で渡す値。知らない数なら Alt+`
pub fn set_toggle(value: u64) {
    let toggle = match value {
        1 => Toggle::Grave,
        2 => Toggle::CtrlSpace,
        3 => Toggle::ShiftSpace,
        4 => Toggle::CapsLock,
        _ => Toggle::AltGrave,
    };
    unsafe { TOGGLE = toggle };
}

// キーボードの設定。シェルが system/config/keyboard.ini を読んで SET_KEYBOARD で渡す
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Settings {
    pub jis: bool,  // JIS 配列（違えば US 配列）
    pub swap: bool, // Ctrl と Super を入れ替える
}

static mut SETTINGS: Settings = Settings { jis: false, swap: false };

pub fn settings() -> Settings {
    unsafe { SETTINGS }
}

pub fn set(settings: Settings) {
    lock::with(|| unsafe {
        if settings.swap != SETTINGS.swap {
            // 押したままのキーは、離したときに別のキーになるので、ここで離す
            CTRL = false;
            SUPER = false;
            SUPER_ALONE = false;
            push(0x9D);
        }
        SETTINGS = settings;
    });
}

// Ctrl と Super を入れ替える
fn swap(extended: bool, code: u8) -> (bool, u8) {
    let release = code & 0x80;
    match (extended, code & 0x7F) {
        (false, 0x1D) => (true, 0x5B | release),
        (true, 0x1D) => (true, 0x5C | release),
        (true, 0x5B) => (false, 0x1D | release),
        (true, 0x5C) => (true, 0x1D | release),
        _ => (extended, code),
    }
}

// 明るさのキーなど（0xE0 を付けて届く）。セット1に決まった番号がないので、使われていないものを使う
pub const SCREEN_DOWN: u8 = 0x05;
pub const SCREEN_UP: u8 = 0x06;
pub const KEYS_DOWN: u8 = 0x07; // キーボードバックライト
pub const KEYS_UP: u8 = 0x08;
pub const START: u8 = 0x09; // スタートメニュー。Super として扱う

// どのアプリが前にいても効くキー（Super, Super+D, Alt+Tab, 日本語入力の切り替え, 音量・明るさのキー, PrintScreen, Super+Shift+S）
enum Hotkey {
    Start, // Super だけを押して離したら、スタートメニュー
    Home,
    Next,
    Kana, // 日本語入力の切り替え
    Volume(isize), // 音量を変える段数（0 = 消音の切り替え）
    Screenshot(screenshot::Kind),
    Repeat, // 撮ったキー・消音のキーの押しっぱなし。アプリにも渡さない
    Light(Light, isize), // 明るさを変える段数
}

static mut EXTENDED: bool = false; // 0xE0 が届いて、続きを待っている
static mut LEFT_ALT: bool = false;
static mut RIGHT_ALT: bool = false;
static mut CTRL: bool = false;
static mut LEFT_SHIFT: bool = false;
static mut RIGHT_SHIFT: bool = false;
static mut SUPER: bool = false;
static mut SUPER_ALONE: bool = false; // Super を押してから、ほかのキーを押していない
static mut Y_DOWN: bool = false;
static mut PRINT_DOWN: bool = false;
static mut MUTE_DOWN: bool = false;
static mut SELECT_DOWN: bool = false; // Super+Shift+S で撮ってから、S を離していない

fn hotkey(extended: bool, code: u8) -> Option<Hotkey> {
    unsafe {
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
            (false, 0x0F) if LEFT_ALT || RIGHT_ALT => return Some(Hotkey::Next), // Tab
            (false, 0x29) if (LEFT_ALT || RIGHT_ALT) && matches!(TOGGLE, Toggle::AltGrave) => return Some(Hotkey::Kana),
            (false, 0x29) if matches!(TOGGLE, Toggle::Grave) => return Some(Hotkey::Kana),
            (false, 0x39) if CTRL && matches!(TOGGLE, Toggle::CtrlSpace) => return Some(Hotkey::Kana),
            (false, 0x39) if (LEFT_SHIFT || RIGHT_SHIFT) && matches!(TOGGLE, Toggle::ShiftSpace) => return Some(Hotkey::Kana),
            (false, 0x3A) if matches!(TOGGLE, Toggle::CapsLock) => return Some(Hotkey::Kana),
            (true, 0x30) => return Some(Hotkey::Volume(1)),      // 音量+
            (true, 0x2E) => return Some(Hotkey::Volume(-1)),     // 音量-
            (true, 0x20) if MUTE_DOWN => return Some(Hotkey::Repeat),
            (true, 0x20) => {
                MUTE_DOWN = true;
                return Some(Hotkey::Volume(0)); // ミュート
            }
            (true, 0xA0) => MUTE_DOWN = false,
            (true, 0x37) if !PRINT_DOWN => {
                PRINT_DOWN = true; // 押しっぱなしで繰り返し届く分は数えない
                return Some(Hotkey::Screenshot(screenshot::Kind::Screen)); // PrintScreen
            }
            (true, 0xB7) => PRINT_DOWN = false,
            (false, 0x1F) if SELECT_DOWN => return Some(Hotkey::Repeat),
            (false, 0x1F) if SUPER && (LEFT_SHIFT || RIGHT_SHIFT) => {
                SELECT_DOWN = true;
                return Some(Hotkey::Screenshot(screenshot::Kind::Select)); // S
            }
            (false, 0x9F) => SELECT_DOWN = false,
            (true, SCREEN_DOWN) => return Some(Hotkey::Light(Light::Screen, -1)),
            (true, SCREEN_UP) => return Some(Hotkey::Light(Light::Screen, 1)),
            (true, KEYS_DOWN) => return Some(Hotkey::Light(Light::Keys, -1)),
            (true, KEYS_UP) => return Some(Hotkey::Light(Light::Keys, 1)),
            _ => {}
        }
        None
    }
}

// スリープ中のキーと、復帰させたキーの押しっぱなしは、どこにも渡さない
fn ignored(extended: bool, code: u8) -> bool {
    static mut WAKER: Option<(bool, u8)> = None; // 復帰させてから、まだ離していないキー
    let key = Some((extended, code & 0x7F));
    let pressed = code & 0x80 == 0;
    unsafe {
        if power::sleeping() {
            // PS/2 キーボードが PrintScreen や矢印などの前に付ける Shift。本来のキーは次に届く
            let prefix = extended && matches!(code, 0x2A | 0x36);
            if pressed && !prefix && power::wake_by_input() {
                WAKER = key;
            }
            return true;
        }
        if WAKER != key {
            return false;
        }
        if !pressed {
            WAKER = None;
            resync(); // 復帰したときに、Shift などを押していると伝えてある
        }
        true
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
    lock::enter();
    // キーボードから1バイト読む
    let code = unsafe { (io::inb(0x64) & 0x21 == 1).then(|| io::inb(0x60)) };
    pic::end_of_interrupt();
    if let Some(code) = code {
        receive(code);
    }
    lock::release();
}

// キーボードから届いた1バイト（セット1）を処理する。割り込みの中から呼ぶ（USB キーボードはタイマー割り込みから）
pub fn receive(code: u8) {
    crate::entropy::add(crate::entropy::rdtsc() ^ code as u64); // キーを押したタイミングは予測できない
    if code == 0xE0 {
        unsafe { EXTENDED = true };
        return;
    }
    let extended = unsafe { core::mem::take(&mut *(&raw mut EXTENDED)) };
    let (extended, code) = if settings().swap { swap(extended, code) } else { (extended, code) };
    let code = if extended && code & 0x7F == START { 0x5B | code & 0x80 } else { code };
    // インストーラーにはアプリもホームもないので、すべてそのまま受け取る
    if cfg!(feature = "installer") {
        if extended {
            push(0xE0);
        }
        return push(code);
    }
    let hotkey = hotkey(extended, code);
    if ignored(extended, code) {
        return;
    }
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
        Some(Hotkey::Start) => process::start_key(),
        Some(Hotkey::Home) => process::home(),
        Some(Hotkey::Next) => process::next(),
        Some(Hotkey::Kana) => push(0x70), // カタカナひらがなキーとして、アプリに渡す
        Some(Hotkey::Screenshot(kind)) => screenshot::take(kind),
        Some(Hotkey::Repeat) => {}
        Some(Hotkey::Volume(change)) => {
            crate::audio::press_volume(change);
            push(0xE0);
            push(code); // アプリにも渡す（アプリは知らないキーとして捨てる）
        }
        Some(Hotkey::Light(light, change)) => crate::light::press(light, change),
        // Super はアプリに渡さない。スタートメニューのために start_key が渡す
        None if extended && matches!(code, 0x5B | 0x5C | 0xDB | 0xDC) => {}
        None => {
            if extended {
                push(0xE0);
            }
            push(code); // リングバッファに入れる
        }
    }
}
