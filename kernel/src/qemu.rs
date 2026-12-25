// QEMU の fw_cfg で渡されたテスト用の指示（実機では署名が合わないので何も起きない）
//   opt/kingy/autorun: 「アプリ 引数」。ホームが出たらそのアプリを開く。16KB まで
//   opt/kingy/serial: あれば、ログの行を COM1 にも出す
use crate::io::{inb, outb, outw};

const SELECTOR: u16 = 0x510;
const DATA: u16 = 0x511;
const COM1: u16 = 0x3F8;

static mut SERIAL: bool = false;
static mut AUTORUN: [u8; 16384] = [0; 16384];
static mut AUTORUN_LEN: usize = 0;

fn select(key: u16) {
    unsafe { outw(SELECTOR, key) };
}

fn byte() -> u8 {
    unsafe { inb(DATA) }
}

fn be32() -> u32 {
    (0..4).fold(0, |n, _| n << 8 | byte() as u32)
}

fn be16() -> u16 {
    (0..2).fold(0, |n, _| n << 8 | byte() as u16)
}

// name のファイルの (選択番号, 大きさ)
fn find(name: &[u8]) -> Option<(u16, usize)> {
    select(0x0019);
    let count = be32();
    for _ in 0..count.min(256) {
        let size = be32();
        let key = be16();
        be16();
        let mut entry = [0u8; 56];
        for b in entry.iter_mut() {
            *b = byte();
        }
        let len = entry.iter().position(|&b| b == 0).unwrap_or(entry.len());
        if &entry[..len] == name {
            return Some((key, size as usize));
        }
    }
    None
}

// ログを初期化したあとに呼ぶ
pub fn init() {
    select(0x0000);
    let mut signature = [0u8; 4];
    for b in signature.iter_mut() {
        *b = byte();
    }
    if &signature != b"QEMU" {
        return;
    }
    if find(b"opt/kingy/serial").is_some() {
        unsafe {
            outb(COM1 + 1, 0);
            outb(COM1 + 3, 0x80);
            outb(COM1, 1);
            outb(COM1 + 1, 0);
            outb(COM1 + 3, 3);
            outb(COM1 + 2, 0xC7);
            outb(COM1 + 4, 0x0B);
            SERIAL = true;
        }
    }
    if let Some((key, size)) = find(b"opt/kingy/autorun") {
        select(key);
        let buffer = unsafe { &mut *(&raw mut AUTORUN) };
        let len = size.min(buffer.len());
        for b in &mut buffer[..len] {
            *b = byte();
        }
        unsafe { AUTORUN_LEN = len };
    }
}

pub fn serial_enabled() -> bool {
    unsafe { SERIAL }
}

pub fn serial_write(byte: u8) {
    for _ in 0..10000 {
        if unsafe { inb(COM1 + 5) } & 0x20 != 0 {
            break;
        }
    }
    unsafe { outb(COM1, byte) };
}

// ログを通さずに COM1 に書く（パニックのときに使う）
pub fn serial_text(text: &[u8]) {
    text.iter().for_each(|&byte| serial_write(byte));
}

pub fn serial_number(mut n: u64) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    serial_text(&digits[at..]);
}

#[cfg(feature = "lab")]
pub fn set_autorun(text: &[u8]) {
    let len = text.len().min(256);
    unsafe {
        (&mut (*(&raw mut AUTORUN)))[..len].copy_from_slice(&text[..len]);
        AUTORUN_LEN = len;
    }
}

// 自動起動の指示を一度だけ返す（アプリの名前, 引数）
pub fn take_autorun() -> Option<(&'static [u8], &'static [u8])> {
    let len = unsafe { AUTORUN_LEN };
    unsafe { AUTORUN_LEN = 0 };
    if len == 0 {
        return None;
    }
    let text = unsafe { &(&*(&raw const AUTORUN))[..len] }.trim_ascii();
    let split = text.iter().position(|&b| b == b' ').unwrap_or(text.len());
    Some((&text[..split], text[split..].trim_ascii()))
}
