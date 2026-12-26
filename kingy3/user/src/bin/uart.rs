//! シリアルポートのドライバ。ハンドル: 1 = 受け口、2 = I/O ポート（8 個）、3 = 割り込み
#![no_std]
#![no_main]

use user::*;

const BASE: u16 = 0x3F8;
const RECEIVED: u32 = 1;

#[unsafe(no_mangle)]
extern "C" fn main() -> ! {
    attach(2, 0, 0).unwrap();
    attach(3, 1, RECEIVED).unwrap();
    // 折り返しで 1 バイト送り、割り込みが届くか確かめる
    for (register, value) in [(1, 0), (3, 0x80), (0, 1), (1, 0), (3, 3), (2, 0), (4, 0x1B), (1, 1), (0, b'K')] {
        outb(BASE + register, value);
    }
    let arrived = matches!(recv(1), Ok(Event::Notice(RECEIVED))) && inb(BASE) == b'K';
    outb(BASE + 1, 0);
    outb(BASE + 4, 0x03);
    notify(3, 0).unwrap();
    if !arrived {
        exit(1);
    }
    let mut event = recv(1);
    loop {
        if let Ok(Event::Message(m)) = event {
            let mut bytes = [0; 12];
            for (to, word) in bytes.chunks_mut(4).zip(m.words) {
                to.copy_from_slice(&word.to_le_bytes());
            }
            for &b in &bytes[1..=(bytes[0] as usize).min(11)] {
                while inb(BASE + 5) & 0x20 == 0 {}
                outb(BASE, b);
            }
        }
        event = reply_recv(1, [0; 3], 0);
    }
}
