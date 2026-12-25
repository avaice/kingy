// USB キーボード（ブートプロトコル。ドライバが同じ形に直して渡すものも含む）。レポートを PS/2 のキーコード（セット1）にして keyboard に渡す
//   USB のキーボードは押しっぱなしでも同じキーを送り直さないので、ここで繰り返す
//   レポートはタスクの中でも届く（disk がコントローラを使っている間）ので、ためておいてタイマー割り込みで渡す
use crate::{io::without_interrupts, keyboard, timer, touchpad};
use driver::usage;

const DELAY: u64 = 500; // 押してから繰り返し始めるまで（ミリ秒）
const RATE: u64 = 33;   // 繰り返す間隔（ミリ秒）
const EXTENDED: u16 = 0x100; // 0xE0 を付けて送るキー

// 修飾キー（レポートの1バイト目の bit 0〜7）: 左Ctrl・左Shift・左Alt・左Super・右Ctrl・右Shift・右Alt・右Super
const MODIFIERS: [u16; 8] = [0x1D, 0x2A, 0x38, EXTENDED | 0x5B, EXTENDED | 0x1D, 0x36, EXTENDED | 0x38, EXTENDED | 0x5C];

// Usage（キーボードのページ）→ セット1。0 = 使わない
fn scancode(usage: u8) -> u16 {
    const LETTERS: [u8; 26] = [
        0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, // A〜M
        0x31, 0x18, 0x19, 0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C, // N〜Z
    ];
    const KEYPAD: [u8; 10] = [0x4F, 0x50, 0x51, 0x4B, 0x4C, 0x4D, 0x47, 0x48, 0x49, 0x52]; // 1〜9, 0
    match usage {
        0x04..=0x1D => LETTERS[(usage - 0x04) as usize] as u16,
        0x1E..=0x27 => (usage - 0x1E + 0x02) as u16, // 1〜9, 0
        0x28 => 0x1C, // Enter
        0x29 => 0x01, // Esc
        0x2A => 0x0E, // Backspace
        0x2B => 0x0F, // Tab
        0x2C => 0x39, // Space
        0x2D => 0x0C, // -
        0x2E => 0x0D, // =（日本語配列では ^）
        0x2F => 0x1A, // [（@）
        0x30 => 0x1B, // ]（[）
        0x31 | 0x32 => 0x2B, // \（]）
        0x33 => 0x27, // ;
        0x34 => 0x28, // '（:）
        0x35 => 0x29, // `（半角/全角）
        0x36 => 0x33, // ,
        0x37 => 0x34, // .
        0x38 => 0x35, // /
        0x39 => 0x3A, // Caps Lock
        0x3A..=0x43 => (usage - 0x3A + 0x3B) as u16, // F1〜F10
        0x44 => 0x57, // F11
        0x45 => 0x58, // F12
        0x46 => EXTENDED | 0x37, // Print Screen
        0x47 => 0x46, // Scroll Lock
        0x49 => EXTENDED | 0x52, // Insert
        0x4A => EXTENDED | 0x47, // Home
        0x4B => EXTENDED | 0x49, // Page Up
        0x4C => EXTENDED | 0x53, // Delete
        0x4D => EXTENDED | 0x4F, // End
        0x4E => EXTENDED | 0x51, // Page Down
        0x4F => EXTENDED | 0x4D, // →
        0x50 => EXTENDED | 0x4B, // ←
        0x51 => EXTENDED | 0x50, // ↓
        0x52 => EXTENDED | 0x48, // ↑
        0x53 => 0x45, // Num Lock
        0x54 => EXTENDED | 0x35, // テンキー /
        0x55 => 0x37, // テンキー *
        0x56 => 0x4A, // テンキー -
        0x57 => 0x4E, // テンキー +
        0x58 => EXTENDED | 0x1C, // テンキー Enter
        0x59..=0x62 => KEYPAD[(usage - 0x59) as usize] as u16,
        0x63 => 0x53, // テンキー .
        0x64 => 0x56, // ISO 配列の \
        0x65 => EXTENDED | 0x5D, // アプリケーション
        0x67 => 0x59, // テンキー =
        0x7F => EXTENDED | 0x20, // ミュート
        0x80 => EXTENDED | 0x30, // 音量+
        0x81 => EXTENDED | 0x2E, // 音量-
        0x85 => 0x7E, // テンキー ,
        0x87 => 0x73, // ろ（\ _）
        0x88 => 0x70, // カタカナひらがな
        0x89 => 0x7D, // ¥
        0x8A => 0x79, // 変換
        0x8B => 0x7B, // 無変換
        0x90 => 0x79, // かな（Mac）。変換と同じく日本語入力を入れる
        0x91 => 0x7B, // 英数（Mac）。無変換と同じく日本語入力を切る
        usage::SCREEN_DOWN => EXTENDED | keyboard::SCREEN_DOWN as u16,
        usage::SCREEN_UP => EXTENDED | keyboard::SCREEN_UP as u16,
        usage::KEYS_DOWN => EXTENDED | keyboard::KEYS_DOWN as u16,
        usage::START => EXTENDED | keyboard::START as u16,
        usage::KEYS_UP => EXTENDED | keyboard::KEYS_UP as u16,
        _ => 0,
    }
}

// 前に届いたレポート
#[derive(Clone, Copy, Default)]
pub struct Keys {
    modifiers: u8,
    usages: [u8; 6],
}

impl Keys {
    pub const NONE: Keys = Keys { modifiers: 0, usages: [0; 6] };
}

const QUEUE_SIZE: usize = 64;
static mut QUEUE: [u8; QUEUE_SIZE] = [0; QUEUE_SIZE];
static mut HEAD: usize = 0;
static mut TAIL: usize = 0;
static mut REPEAT: Option<(u8, u64)> = None; // (繰り返すキーの Usage, 次に送る時刻)

// 割り込みを止めた状態で呼ぶ
fn enqueue(byte: u8) {
    unsafe {
        let next = (HEAD + 1) % QUEUE_SIZE;
        if next != TAIL {
            QUEUE[HEAD] = byte;
            HEAD = next;
        }
    }
}

fn send(code: u16, pressed: bool) {
    if code == 0 {
        return;
    }
    if code & EXTENDED != 0 {
        enqueue(0xE0);
    }
    enqueue(code as u8 | if pressed { 0 } else { 0x80 });
}

// 届いたレポート（修飾キー・予約・押しているキー6つ）を、押した・離したに分ける
pub fn report(keys: &mut Keys, data: &[u8]) {
    let Some(data) = data.get(..8) else { return };
    let modifiers = data[0];
    let usages: [u8; 6] = core::array::from_fn(|i| data[2 + i]);
    if usages.contains(&1) {
        return; // 一度に押しすぎた（ErrorRollOver）。どのキーかは分からない
    }
    without_interrupts(|| unsafe {
        let changed = keys.modifiers ^ modifiers;
        for bit in (0..8).filter(|bit| changed >> bit & 1 != 0) {
            send(MODIFIERS[bit], modifiers >> bit & 1 != 0);
        }
        for &usage in keys.usages.iter().filter(|&&usage| usage != 0 && !usages.contains(&usage)) {
            send(scancode(usage), false);
            if REPEAT.is_some_and(|(repeating, _)| repeating == usage) {
                REPEAT = None;
            }
        }
        for &usage in usages.iter().filter(|&&usage| usage != 0 && !keys.usages.contains(&usage)) {
            send(scancode(usage), true);
            if scancode(usage) != 0 {
                REPEAT = Some((usage, timer::ticks() + DELAY));
            }
        }
    });
    *keys = Keys { modifiers, usages };
    // 修飾キーのほかのキーが押された
    if usages != [0; 6] {
        touchpad::typed();
    }
}

// 抜かれた。押したままのキーを離す
pub fn release(keys: &Keys) {
    report(&mut { *keys }, &[0; 8]);
}

// タイマー割り込みから呼ぶ。repeat は、押したままのキーを繰り返してよいか
pub fn tick(repeat: bool) {
    unsafe {
        if let Some((usage, at)) = REPEAT.filter(|_| repeat) {
            let now = timer::ticks();
            if now >= at {
                send(scancode(usage), true);
                REPEAT = Some((usage, at.max(now.saturating_sub(RATE)) + RATE));
            }
        }
        while TAIL != HEAD {
            let byte = QUEUE[TAIL];
            TAIL = (TAIL + 1) % QUEUE_SIZE;
            keyboard::receive(byte);
        }
    }
}
