// I/O ポートで進捗を読む PCM リング。タイマーからは JS を呼ばず、登録時の位置と変換表を使う。
use crate::{audio, io::*, log, memory, pci, timer};
use driver::{Pci, abi::AudioOps};

const ROWS: usize = 32;
const PAGE: usize = memory::PAGE_SIZE;
struct Ring {
    pci: Pci,
    mixer: u16,
    controller: u16,
    buffer: usize,
    current: u16,
    remaining: u16,
    last: u16,
    busy: u16,
    outputs: [u16; 3],
    gains: [[u16; 3]; 16],
    played: usize,
    running: bool,
}
static mut RING: Option<Ring> = None;
fn ring() -> Option<&'static mut Ring> {
    unsafe { (*(&raw mut RING)).as_mut() }
}

fn port(r: &Ring, block: usize, offset: usize, width: usize) -> Option<u16> {
    let (base, len) = match block {
        0 => (r.mixer, 128),
        1 => (r.controller, 64),
        _ => return None,
    };
    if !matches!(width, 1 | 2 | 4) || offset % width != 0 || offset.checked_add(width)? > len {
        return None;
    }
    base.checked_add(offset as u16)
}

pub fn setup([op, i, a, b, c, d]: [u64; 6]) -> Option<u64> {
    if op == 20 {
        if ring().is_some() {
            return None;
        }
        let pci = pci::function(i as usize)?;
        if pci.class() != driver::class::AC97 {
            return None;
        }
        if a != 0 {
            pci.write(0x40, pci.read(0x40) | (a as u32 & 0x100));
        }
        let mixer = pci.io_bar(0)?;
        let controller = pci.io_bar(1)?;
        if mixer & 127 != 0 || controller & 63 != 0 {
            return None;
        }
        pci.enable_io();
        unsafe {
            RING = Some(Ring {
                pci,
                mixer,
                controller,
                buffer: 0,
                current: 0,
                remaining: 0,
                last: 0,
                busy: 0,
                outputs: [0; 3],
                gains: [[0; 3]; 16],
                played: 0,
                running: false,
            });
        }
        return Some(0);
    }
    let r = ring()?;
    if r.running {
        return None;
    }
    match op {
        21 | 22 => {
            if i == 1 && a < 0x2c && (a % 16) < 4 {
                return None;
            } // DMA のアドレスは 23 だけが設定する
            let p = port(r, i as usize, a as usize, b as usize)?;
            unsafe {
                match (op, b) {
                    (21, 1) => return Some(inb(p) as u64),
                    (21, 2) => return Some(inw(p) as u64),
                    (21, 4) => return Some(inl(p) as u64),
                    (22, 1) => outb(p, c as u8),
                    (22, 2) => outw(p, c as u16),
                    (22, 4) => outl(p, c as u32),
                    _ => return None,
                }
            }
        }
        23 if r.buffer == 0 && i == 0x10 => {
            let base = memory::alloc_contiguous(ROWS + 1)?;
            if base.checked_add((ROWS + 1) * PAGE - 1)? > u32::MAX as usize {
                crate::process::free_pages(base, ROWS + 1);
                return None;
            }
            r.buffer = base + PAGE;
            for n in 0..ROWS {
                unsafe {
                    ((base + n * 8) as *mut u32).write_volatile((r.buffer + n * PAGE) as u32);
                    ((base + n * 8 + 4) as *mut u32).write_volatile((PAGE / 2) as u32);
                }
            }
            unsafe {
                outl(port(r, 1, i as usize, 4)?, base as u32);
            }
            return Some(ROWS as u64);
        }
        24 => {
            r.current = port(r, 1, i as usize, 1)?;
            r.remaining = port(r, 1, a as usize, 2)?;
            r.last = port(r, 1, b as usize, 1)?;
            r.busy = port(r, 1, c as usize, 1)?;
        }
        25 if i < 16 => r.gains[i as usize] = [a as u16, b as u16, c as u16],
        26 if r.buffer != 0 && r.current != 0 && r.remaining != 0 && r.busy != 0 && r.last != 0 => {
            r.outputs = [
                port(r, 0, i as usize, 2)?,
                port(r, 0, a as usize, 2)?,
                port(r, 0, b as usize, 2)?,
            ];
            r.running = true;
        }
        27 if i <= 1000 => timer::delay_us(i),
        28 if d == 0 => {
            let p = port(r, i as usize, a as usize, 1)?;
            return Some((0..1000).any(|_| unsafe { inb(p) } & b as u8 == c as u8) as u64);
        }
        _ => return None,
    }
    Some(0)
}

pub fn finish(success: bool) {
    let Some(r) = ring() else { return };
    if success && r.running {
        super::profiles::audio(r.pci);
        audio::register(&OPS, b"Intel AC'97");
        log::text(b"js: PCM ring ready");
    } else {
        // DMA が完全に止まったことを確認できるまで、機器が参照したページは再利用しない。
        r.pci.disable_bus_master();
    }
}

static OPS: AudioOps = AudioOps::new(buffer, position, gain);
extern "C" fn buffer(len: &mut usize) -> *mut u8 {
    *len = ROWS * PAGE;
    ring().unwrap().buffer as *mut u8
}
extern "C" fn position() -> usize {
    let r = ring().unwrap();
    for _ in 0..8 {
        let read = || unsafe {
            (
                inb(r.current) as usize % ROWS,
                inw(r.remaining) as usize * 2,
            )
        };
        let (n, left) = read();
        unsafe { outb(r.last, ((n + ROWS - 1) % ROWS) as u8) };
        if left != 0 && left <= PAGE && read() == (n, left) {
            r.played = (n + 1) * PAGE - left;
            break;
        }
    }
    r.played
}
extern "C" fn gain(level: usize, max: usize) {
    let r = ring().unwrap();
    let n = (level.min(max) * 15).checked_div(max).unwrap_or(0);
    for (port, value) in r.outputs.into_iter().zip(r.gains[n]) {
        let _ = (0..1000).any(|_| unsafe { inb(r.busy) } & 1 == 0);
        unsafe { outw(port, value) };
    }
}
