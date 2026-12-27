// 16 バイト記述子の送受信キュー。起動時に JS が渡したオフセットだけをタイマーから使う。
use crate::{log, memory, net, paging, pci, timer};
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, compiler_fence};
use driver::{
    FrameCounts, Pci,
    abi::{Bytes, NetOps},
};
const REGS_SIZE: usize = 0x20000;
// 表の大きさは128byte（8行）の倍数にする
const RX_COUNT: usize = 256; // 受信はタイマー割り込み（1ms ごと）で読む。描画などで割り込みが遅れても、あふれない数にする
const TX_COUNT: usize = 32;
const BUF_SIZE: usize = 2048;
const DESC_SIZE: usize = 16;

#[repr(C)]
struct RxDesc {
    addr: u64,
    length: u16,
    checksum: u16,
    status: u8,
    errors: u8,
    special: u16,
}

#[repr(C)]
struct TxDesc {
    addr: u64,
    length: u16,
    cso: u8,
    cmd: u8,
    status: u8,
    css: u8,
    special: u16,
}

struct Queue {
    done: u8,
    end: u8,
    transmit: u8,
    rx_tail: usize,
    tx_tail: usize,
    status: usize,
    mask: u32,
    tx_count: usize,
    rx_count: usize,
    regs: usize,
    rx: usize, // 受信の表
    tx: usize, // 送信の表
    rx_bufs: [usize; RX_COUNT],
    tx_bufs: [usize; TX_COUNT],
    rx_next: usize, // 次に届くはずの行
    tx_next: usize, // 次に使う行
    mac: [u8; 6],
}

static mut DEVICE: Queue = Queue {
    done: 0,
    end: 0,
    transmit: 0,
    rx_tail: 0,
    tx_tail: 0,
    status: 0,
    mask: 0,
    tx_count: 0,
    rx_count: 0,
    regs: 0,
    rx: 0,
    tx: 0,
    rx_bufs: [0; RX_COUNT],
    tx_bufs: [0; TX_COUNT],
    rx_next: 0,
    tx_next: 0,
    mac: [0; 6],
};

fn power_on(pci: Pci) {
    const CAPABILITIES: u32 = 1 << 20; // status: 機能の一覧がある
    const POWER: u32 = 0x01;
    if pci.read(0x04) & CAPABILITIES == 0 {
        return;
    }
    let mut at = pci.read(0x34) as u8 & 0xFC;
    for _ in 0..48 {
        if at == 0 {
            return;
        }
        let head = pci.read(at);
        if head & 0xFF == POWER && at <= 0xf8 {
            let control = pci.read(at + 4);
            if control & 0b11 != 0 {
                // D3 から戻ると BAR が消えることがあるので、控えて書き戻す
                let bars: [u32; 6] = core::array::from_fn(|i| pci.read(0x10 + i as u8 * 4));
                let interrupt = pci.read(0x3C);
                pci.write(at + 4, control & !0b11 & !(1 << 15));
                timer::delay_us(10_000);
                for (i, bar) in bars.into_iter().enumerate() {
                    pci.write(0x10 + i as u8 * 4, bar);
                }
                pci.write(0x3C, interrupt);
            }
            return;
        }
        at = (head >> 8) as u8 & 0xFC;
    }
}
// 2KBのバッファを2つずつ、ページから切り出す
fn alloc_buffers(bufs: &mut [usize]) -> Option<()> {
    for pair in bufs.chunks_mut(2) {
        let page = memory::alloc()?;
        for (i, buf) in pair.iter_mut().enumerate() {
            *buf = page + i * BUF_SIZE;
        }
    }
    Some(())
}

impl Queue {
    fn read(&self, reg: usize) -> u32 {
        unsafe { read_volatile((self.regs + reg) as *const u32) }
    }

    fn write(&self, reg: usize, value: u32) {
        unsafe { write_volatile((self.regs + reg) as *mut u32, value) }
    }

    fn rx_desc(&self, i: usize) -> *mut RxDesc {
        (self.rx + i * DESC_SIZE) as *mut RxDesc
    }

    fn tx_desc(&self, i: usize) -> *mut TxDesc {
        (self.tx + i * DESC_SIZE) as *mut TxDesc
    }
    fn send(&mut self, frame: &[u8]) -> bool {
        if frame.len() > BUF_SIZE {
            return false;
        }
        let i = self.tx_next;
        let desc = self.tx_desc(i);
        // 割り込みが止まっている終了処理からも呼ばれるので、空きがなければ失敗を返す
        if unsafe { read_volatile(&raw const (*desc).status) } & self.done == 0 {
            return false;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(frame.as_ptr(), self.tx_bufs[i] as *mut u8, frame.len());
            write_volatile(
                desc,
                TxDesc {
                    addr: self.tx_bufs[i] as u64,
                    length: frame.len() as u16,
                    cso: 0,
                    cmd: self.transmit,
                    status: 0,
                    css: 0,
                    special: 0,
                },
            );
        }
        compiler_fence(Ordering::Release); // バッファと記述子を書いてから DMA に渡す
        self.tx_next = (i + 1) % TX_COUNT;
        self.write(self.tx_tail, self.tx_next as u32); // カードに「ここまで送って」と伝える
        true
    }

    fn recv(&mut self, buf: &mut [u8]) -> Option<usize> {
        for _ in 0..RX_COUNT {
            let i = self.rx_next;
            let desc = self.rx_desc(i);
            let status = unsafe { read_volatile(&raw const (*desc).status) };
            if status & self.done == 0 {
                return None; // まだ何も届いていない
            }
            compiler_fence(Ordering::Acquire); // DD を確認してから DMA の結果を読む
            let (length, errors) = unsafe {
                (
                    read_volatile(&raw const (*desc).length) as usize,
                    read_volatile(&raw const (*desc).errors),
                )
            };
            let ok =
                status & self.end != 0 && errors == 0 && length <= BUF_SIZE && length <= buf.len();
            if ok {
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        self.rx_bufs[i] as *const u8,
                        buf.as_mut_ptr(),
                        length,
                    )
                };
            }
            compiler_fence(Ordering::Release); // コピーを終えてから記述子を返す
            unsafe { write_volatile(&raw mut (*desc).status, 0) };
            self.write(self.rx_tail, i as u32); // 読み終わった行をカードに返す
            self.rx_next = (i + 1) % RX_COUNT;
            if ok {
                return Some(length);
            }
        }
        None
    }
}

static mut CARD: Option<Pci> = None;
static mut READY: bool = false;
static mut NAME: [u8; 32] = [0; 32];
fn queue() -> &'static mut Queue {
    unsafe { &mut *(&raw mut DEVICE) }
}
fn reg(offset: u64) -> Option<usize> {
    (offset < REGS_SIZE as u64 && offset % 4 == 0).then_some(offset as usize)
}

pub fn setup([op, i, a, b, c, d]: [u64; 6]) -> Option<u64> {
    let q = queue();
    if op == 30 && q.regs == 0 {
        let card = pci::function(i as usize)?;
        if card.class() != driver::class::ETHERNET || card.read(0x10) & 1 != 0 {
            return None;
        }
        let base = card.bar0();
        power_on(card);
        card.enable_memory_only();
        q.regs = paging::map_mmio(base, REGS_SIZE)?;
        unsafe { CARD = Some(card) };
        return Some(0);
    }
    let card = unsafe { CARD? };
    if unsafe { READY } {
        return None;
    }
    // ベースと長さは割り当てたページに固定する。
    if matches!(op, 31..=33) && matches!(i,0x2800..=0x2808|0x3800..=0x3808) {
        return None;
    }
    match op {
        31 => return Some(q.read(reg(i)?) as u64),
        32 => q.write(reg(i)?, a as u32),
        33 => {
            if let Some(port) = (1..6)
                .find_map(|index| card.io_bar(index))
                .filter(|&port| port <= 0xfff8)
            {
                let command = card.read(4) & 0xffff;
                card.write(4, command | 1);
                unsafe {
                    crate::io::outl(port, reg(i)? as u32);
                    crate::io::outl(port + 4, a as u32);
                }
                timer::delay_us(1);
                card.write(4, command);
            } else {
                q.write(reg(i)?, a as u32);
            }
        }
        34 if q.rx == 0 && (i, a, b) == (0x2800, 0x2804, 0x2808) => {
            q.rx = memory::alloc()?;
            alloc_buffers(&mut q.rx_bufs)?;
            for n in 0..RX_COUNT {
                unsafe { write_volatile(&raw mut (*q.rx_desc(n)).addr, q.rx_bufs[n] as u64) };
            }
            q.write(reg(i)?, q.rx as u32);
            q.write(reg(a)?, ((q.rx as u64) >> 32) as u32);
            q.write(reg(b)?, (RX_COUNT * DESC_SIZE) as u32);
            return Some(RX_COUNT as u64);
        }
        35 if q.tx == 0 && (i, a, b) == (0x3800, 0x3804, 0x3808) => {
            q.tx = memory::alloc()?;
            alloc_buffers(&mut q.tx_bufs)?;
            q.write(reg(i)?, q.tx as u32);
            q.write(reg(a)?, ((q.tx as u64) >> 32) as u32);
            q.write(reg(b)?, (TX_COUNT * DESC_SIZE) as u32);
            return Some(TX_COUNT as u64);
        }
        36 if q.rx != 0 && q.tx != 0 => {
            q.rx_tail = reg(i)?;
            q.tx_tail = reg(a)?;
            q.status = reg(b)?;
            q.mask = c as u32;
            q.done = d as u8;
            q.end = (d >> 8) as u8;
            q.transmit = (d >> 16) as u8;
            if q.done == 0 || q.end == 0 || q.transmit == 0 || (i, a) != (0x2818, 0x3818) {
                return None;
            }
            for n in 0..TX_COUNT {
                unsafe { write_volatile(&raw mut (*q.tx_desc(n)).status, q.done) };
            }
            card.enable();
        }
        37 if i < 32 && (32..=126).contains(&a) => unsafe {
            NAME[i as usize] = a as u8;
        },
        38 if q.mask != 0 => {
            q.rx_count = reg(i)?;
            q.tx_count = reg(a)?;
            q.mac[..4].copy_from_slice(&(b as u32).to_le_bytes());
            q.mac[4..].copy_from_slice(&(c as u16).to_le_bytes());
            if q.mac[0] & 1 != 0 || q.mac == [0; 6] {
                return None;
            }
            unsafe { READY = true };
        }
        39 if i <= 1000 => timer::delay_us(i),
        _ => return None,
    }
    Some(0)
}

pub fn finish(success: bool) {
    let Some(card) = (unsafe { CARD }) else {
        return;
    };
    if !success || !unsafe { READY } {
        card.disable_bus_master();
        log::text(b"js: Ethernet setup failed");
        return;
    }
    let name = unsafe { &*(&raw const NAME) };
    let name = &name[..name.iter().position(|&b| b == 0).unwrap_or(name.len())];
    net::register(&OPS, name);
    log::line(&[
        log::Part::Text(b"js: Ethernet ready "),
        log::Part::Text(name),
    ]);
}
static OPS: NetOps = NetOps::new(mac, link, counts, send, receive);
extern "C" fn mac(out: &mut [u8; 6]) {
    *out = queue().mac;
}
extern "C" fn link() -> bool {
    let q = queue();
    q.read(q.status) & q.mask != 0
}
extern "C" fn counts(out: &mut FrameCounts) {
    let q = queue();
    out.good_tx = q.read(q.tx_count);
    out.good_rx = q.read(q.rx_count);
}
extern "C" fn send(data: Bytes) -> bool {
    queue().send(unsafe { data.get() })
}
extern "C" fn receive(buf: *mut u8, len: usize) -> isize {
    queue()
        .recv(unsafe { core::slice::from_raw_parts_mut(buf, len) })
        .map_or(-1, |n| n as isize)
}
