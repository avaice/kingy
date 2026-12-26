//! 画面のドライバ（QEMU の標準 VGA）。ハンドル: 1 = 受け口、2 = メモリ、3 = I/O ポート、4 = 機器の番地
#![no_std]
#![no_main]

use user::*;

const WIDTH: u32 = 640;
const HEIGHT: u32 = 480;
const PAGES: u32 = (WIDTH * HEIGHT * 4).div_ceil(PAGE);
const FRONT: u32 = 0x5000_0000;
const BACK: u32 = 0x6000_0000;
const DEVICE_START: u32 = 0xC000_0000;

/// PCI のバス 0 から画面を探し、画素の番地を返す
fn find() -> Option<u32> {
    let read = |device: u32, register: u32| {
        outl(0xCF8, 1 << 31 | device << 11 | register);
        inl(0xCFC)
    };
    (0..32).find(|&d| read(d, 0) == 0x1111_1234).map(|d| read(d, 0x10) & !0xF)
}

#[unsafe(no_mangle)]
extern "C" fn main() -> ! {
    attach(3, 0, 0).unwrap();
    let physical = find().unwrap();
    let pixels = derive(4, right::READ | right::WRITE, (physical - DEVICE_START) / PAGE, PAGES).unwrap();
    attach(pixels, FRONT, 0).unwrap();
    for (register, value) in [(4, 0), (1, WIDTH as u16), (2, HEIGHT as u16), (3, 32), (4, 0x41)] {
        outw(0x1CE, register);
        outw(0x1CF, value);
    }
    let surface = create(2, REGION, PAGES).unwrap();
    attach(surface, BACK, 0).unwrap();
    let lent = derive(surface, right::READ | right::WRITE, 0, PAGES).unwrap();

    let mut event = recv(1);
    loop {
        let (mut reply, mut lend) = ([0; 3], 0);
        if let Ok(Event::Message(m)) = event {
            if m.handle != 0 {
                let _ = close(m.handle);
            }
            match m.words[0] {
                screen::SURFACE => (reply, lend) = ([WIDTH, HEIGHT, 0], lent),
                screen::PRESENT => unsafe {
                    core::ptr::copy_nonoverlapping(BACK as *const u32, FRONT as *mut u32, (WIDTH * HEIGHT) as usize)
                },
                _ => {}
            }
        }
        event = reply_recv(1, reply, lend);
    }
}
