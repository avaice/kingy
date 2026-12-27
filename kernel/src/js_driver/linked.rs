// 連結型の送受信キュー。初期化コマンドと PHY の選択はホストから受け取る。
use crate::{log, memory, net, paging, pci, timer};
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};
use driver::{
    FrameCounts, Pci,
    abi::{Bytes, NetOps},
};
const STATUS: usize = 0x00; // 8bit。bit2〜5 = RU の状態、bit6〜7 = CU の状態
const COMMAND: usize = 0x02; // 8bit。受け取られると 0 に戻る
const POINTER: usize = 0x04; // 32bit。命令に渡す番地
const MDI: usize = 0x10; // 32bit。PHY の読み書き

// ブロックのヘッダ（先頭からの位置）
const BLOCK_STATUS: usize = 0; // 16bit
const BLOCK_COMMAND: usize = 2; // 16bit
const BLOCK_LINK: usize = 4; // 32bit。次のブロック
const BLOCK_TABLE: usize = 8; // 32bit。フレームが別の場所にあるときの表。NO_TABLE = すぐ後ろにある
const BLOCK_LENGTH: usize = 12; // 16bit。フレームの長さ
const BLOCK_SIZE: usize = 14; // 16bit。受信: 受け取れる長さ / 送信: 送り始めるまでにためる量（8byte 単位）
const BLOCK_HEADER: usize = 16;
const NO_TABLE: u32 = 0xFFFF_FFFF;

const RX_COUNT: usize = 128; // 受信はタイマー割り込み（1ms ごと）で読む。割り込みが遅れても、あふれない数にする
const TX_COUNT: usize = 32;
const SLOT: usize = 2048; // ブロック1つの大きさ
const MAX_FRAME: usize = 1518;

const COUNTERS_SIZE: usize = 96;

// 設定。送受信の詳しい動きを決める
#[derive(Default)]
struct Format {
    start: u8,
    resume: u8,
    dump: u8,
    receive: u8,
    done: u16,
    ok: u16,
    ready: u8,
    link: u16,
    whole: u16,
    threshold: u16,
    transmit: u16,
    suspend: u16,
    end: u16,
    length: u16,
    status: u32,
    tx: usize,
    rx: usize,
    marker: usize,
    complete: u32,
}
struct LinkedQueue {
    format: Format,
    loaded: u8,
    regs: usize,
    phy: u32,
    rx: [usize; RX_COUNT],
    tx: [usize; TX_COUNT],
    rx_next: usize, // 次に届くはずのブロック
    tx_next: usize, // 次に使うブロック
    started: bool,  // CU に最初のブロックを渡した
    counters: usize,
    mac: [u8; 6],
}

static mut DEVICE: LinkedQueue = LinkedQueue {
    format: Format {
        start: 0,
        resume: 0,
        dump: 0,
        receive: 0,
        done: 0,
        ok: 0,
        ready: 0,
        link: 0,
        whole: 0,
        threshold: 0,
        transmit: 0,
        suspend: 0,
        end: 0,
        length: 0,
        status: 0,
        tx: 0,
        rx: 0,
        marker: 0,
        complete: 0,
    },
    loaded: 0,
    regs: 0,
    phy: 0,
    rx: [0; RX_COUNT],
    tx: [0; TX_COUNT],
    rx_next: 0,
    tx_next: 0,
    started: false,
    counters: 0,
    mac: [0; 6],
};

fn read16(addr: usize) -> u16 {
    unsafe { read_volatile(addr as *const u16) }
}

fn write16(addr: usize, value: u16) {
    unsafe { write_volatile(addr as *mut u16, value) }
}

fn write32(addr: usize, value: u32) {
    unsafe { write_volatile(addr as *mut u32, value) }
}

// ブロックを2つずつ、ページから切り出して、輪っかにつなぐ
fn alloc_blocks(blocks: &mut [usize]) -> Option<()> {
    for pair in blocks.chunks_mut(2) {
        let page = memory::alloc()?;
        for (i, block) in pair.iter_mut().enumerate() {
            *block = page + i * SLOT;
        }
    }
    for (i, &block) in blocks.iter().enumerate() {
        write32(block + BLOCK_LINK, blocks[(i + 1) % blocks.len()] as u32);
        write32(block + BLOCK_TABLE, NO_TABLE);
    }
    Some(())
}

impl LinkedQueue {
    fn read8(&self, reg: usize) -> u8 {
        unsafe { read_volatile((self.regs + reg) as *const u8) }
    }

    fn write8(&self, reg: usize, value: u8) {
        unsafe { write_volatile((self.regs + reg) as *mut u8, value) }
    }

    fn read_reg(&self, reg: usize) -> u32 {
        unsafe { read_volatile((self.regs + reg) as *const u32) }
    }

    // 前の命令が受け取られるのを待ってから、命令を出す
    fn command(&self, command: u8, pointer: Option<usize>) -> Option<()> {
        (0..10_000)
            .any(|_| self.read8(COMMAND) == 0)
            .then_some(())?;
        if let Some(pointer) = pointer {
            write32(self.regs + POINTER, pointer as u32);
        }
        fence(Ordering::SeqCst); // ブロックを書いてからカードに渡す
        self.write8(COMMAND, command);
        self.read8(COMMAND); // 書き込みを反映する
        Some(())
    }

    fn mdi(&self, request: u32) -> u16 {
        const READY: u32 = 1 << 28;
        write32(self.regs + MDI, request);
        for _ in 0..10_000 {
            let value = self.read_reg(MDI);
            if value & READY != 0 {
                return value as u16;
            }
        }
        0xFFFF
    }

    fn read_phy(&self, phy: u32, reg: u32) -> u16 {
        self.mdi(2 << 26 | phy << 21 | reg << 16)
    }

    fn execute(&self, command: u16, data: &[u8]) -> Option<()> {
        let block = self.tx[0];
        unsafe {
            core::ptr::copy_nonoverlapping(
                data.as_ptr(),
                (block + BLOCK_TABLE) as *mut u8,
                data.len(),
            )
        };
        write16(block + BLOCK_STATUS, 0);
        write16(block + BLOCK_COMMAND, command | self.format.end);
        self.command(self.format.start, Some(block))?;
        for _ in 0..1000 {
            timer::delay_us(10);
            if read16(block + BLOCK_STATUS) & self.format.done != 0 {
                return (read16(block + BLOCK_STATUS) & self.format.ok != 0).then_some(());
            }
        }
        None
    }

    fn arrived(&self) -> bool {
        read16(self.rx[self.rx_next] + BLOCK_STATUS) & self.format.done != 0
    }
}

impl LinkedQueue {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn link_up(&self) -> bool {
        self.read_phy(self.phy, self.format.status); // 一度切れた印が残っているので、2回読む
        let status = self.read_phy(self.phy, self.format.status);
        status != 0xFFFF && status & self.format.link != 0
    }

    fn take_frame_counts(&self) -> FrameCounts {
        let counter = |i: usize| unsafe { read_volatile((self.counters + i * 4) as *const u32) };
        for i in 0..COUNTERS_SIZE / 4 {
            write32(self.counters + i * 4, 0);
        }
        if self.command(self.format.dump, None).is_some() {
            // 印の場所は型番で違う
            let _ = (0..100).any(|_| {
                timer::delay_us(10);
                (self.format.marker..COUNTERS_SIZE / 4).any(|i| counter(i) == self.format.complete)
            });
        }
        FrameCounts {
            good_tx: counter(self.format.tx),
            good_rx: counter(self.format.rx),
        }
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        if frame.len() > MAX_FRAME {
            return false;
        }
        let i = self.tx_next;
        let block = self.tx[i];
        // 割り込みが止まっている終了処理からも呼ばれるので、空きがなければ失敗を返す
        if read16(block + BLOCK_STATUS) & self.format.done == 0 {
            return false;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(
                frame.as_ptr(),
                (block + BLOCK_HEADER) as *mut u8,
                frame.len(),
            )
        };
        write16(block + BLOCK_LENGTH, frame.len() as u16 | self.format.whole);
        write16(block + BLOCK_SIZE, self.format.threshold);
        write16(block + BLOCK_STATUS, 0);
        write16(
            block + BLOCK_COMMAND,
            self.format.transmit | self.format.suspend,
        );
        fence(Ordering::SeqCst); // 書き終えてから、前のブロックの先に進めるようにする
        self.tx_next = (i + 1) % TX_COUNT;
        if self.started {
            write16(
                self.tx[(i + TX_COUNT - 1) % TX_COUNT] + BLOCK_COMMAND,
                self.format.transmit,
            );
            return self.command(self.format.resume, None).is_some();
        }
        self.started = self.command(self.format.start, Some(block)).is_some();
        self.started
    }

    fn recv(&mut self, buf: &mut [u8]) -> Option<usize> {
        for _ in 0..RX_COUNT {
            if !self.arrived() {
                // 空きがなくなって止まっていたら、次のブロックから受信し直す
                if self.read8(STATUS) >> 2 & 0xF == self.format.ready {
                    return None;
                }
                if !self.arrived() {
                    self.command(self.format.receive, Some(self.rx[self.rx_next]));
                    return None;
                }
            }
            fence(Ordering::SeqCst); // 印を確認してから DMA の結果を読む
            let i = self.rx_next;
            let block = self.rx[i];
            let length = (read16(block + BLOCK_LENGTH) & self.format.length) as usize;
            let ok = read16(block + BLOCK_STATUS) & self.format.ok != 0
                && length <= MAX_FRAME
                && length <= buf.len();
            if ok {
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        (block + BLOCK_HEADER) as *const u8,
                        buf.as_mut_ptr(),
                        length,
                    )
                };
            }
            // 読み終わったブロックを最後につなぎ直す
            write16(block + BLOCK_LENGTH, 0);
            write16(block + BLOCK_COMMAND, self.format.end);
            write16(block + BLOCK_STATUS, 0);
            fence(Ordering::SeqCst);
            write16(self.rx[(i + RX_COUNT - 1) % RX_COUNT] + BLOCK_COMMAND, 0);
            self.rx_next = (i + 1) % RX_COUNT;
            if ok {
                return Some(length);
            }
        }
        None
    }
}

static mut CARD: Option<Pci> = None;
static mut CONFIG: [u8; 22] = [0; 22];
static mut READY: bool = false;
fn queue() -> &'static mut LinkedQueue {
    unsafe { &mut *(&raw mut DEVICE) }
}
pub fn setup([op, i, a, b, c, d]: [u64; 6]) -> Option<u64> {
    let q = queue();
    if unsafe { READY } {
        return None;
    }
    if op == 40 && q.regs == 0 {
        let card = pci::function(i as usize)?;
        if card.class() != driver::class::ETHERNET || card.read(0x10) & 1 != 0 {
            return None;
        }
        card.enable_memory_only();
        q.regs = paging::map_mmio(card.bar0(), 4096)?;
        unsafe {
            CARD = Some(card);
        }
        return Some(0);
    }
    let card = unsafe { CARD? };
    match op {
        80 if q.counters == 0 && i < 5 => {
            let f = &mut q.format;
            match i {
                0 => (f.start, f.resume, f.dump, f.receive) = (a as u8, b as u8, c as u8, d as u8),
                1 if a > 0 && b > 0 => {
                    (f.done, f.ok, f.ready, f.link) = (a as u16, b as u16, c as u8, d as u16)
                }
                2 => {
                    (f.whole, f.threshold, f.transmit, f.suspend) =
                        (a as u16, b as u16, c as u16, d as u16)
                }
                3 if c < 32 => (f.end, f.length, f.status) = (a as u16, b as u16, c as u32),
                4 if a.max(b).max(c) < (COUNTERS_SIZE / 4) as u64 => {
                    (f.tx, f.rx, f.marker, f.complete) =
                        (a as usize, b as usize, c as usize, d as u32)
                }
                _ => return None,
            }
            q.loaded |= 1 << i;
        }
        41 if i < 4096 => return Some(q.read8(i as usize) as u64),
        42 if i < 4096 && b == 1 => q.write8(i as usize, a as u8),
        42 if i < 4096 && b == 4 && i % 4 == 0 => write32(q.regs + i as usize, a as u32),
        43 => return Some(q.mdi(i as u32) as u64),
        44 if i < 22 => unsafe { CONFIG[i as usize] = a as u8 },
        45 if q.loaded == 31 && i < 32 && q.counters == 0 => {
            q.phy = i as u32;
            q.mac[..4].copy_from_slice(&(a as u32).to_le_bytes());
            q.mac[4..].copy_from_slice(&(b as u16).to_le_bytes());
            if q.mac[0] & 1 != 0 || q.mac == [0; 6] {
                return None;
            }
            alloc_blocks(&mut q.rx)?;
            alloc_blocks(&mut q.tx)?;
            q.counters = memory::alloc()?;
            for &block in &q.rx {
                write16(block + BLOCK_STATUS, 0);
                write16(block + BLOCK_COMMAND, 0);
                write16(block + BLOCK_LENGTH, 0);
                write16(block + BLOCK_SIZE, MAX_FRAME as u16);
            }
            write16(q.rx[RX_COUNT - 1] + BLOCK_COMMAND, q.format.end);
            card.enable();
        }
        46 if q.counters != 0 && a <= 2 => {
            let ptr = [0, q.counters, q.rx[0]][a as usize];
            q.command(i as u8, Some(ptr))?;
        }
        47 if q.counters != 0 => {
            if a == 0 {
                q.execute(i as u16, unsafe { &*(&raw const CONFIG) })?;
            } else {
                q.execute(i as u16, &q.mac)?;
            }
        }
        48 if q.counters != 0 => {
            for &block in &q.tx {
                write32(block + BLOCK_TABLE, NO_TABLE);
                write16(block + BLOCK_STATUS, q.format.done);
            }
            q.command(q.format.receive, Some(q.rx[0]))?;
            unsafe {
                READY = true;
            }
        }
        49 if i <= 1000 && c == 0 => timer::delay_us(i),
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
        log::text(b"js: linked queue failed");
        return;
    }
    net::register(&OPS, b"Intel PRO/100");
    log::text(b"js: Ethernet ready Intel PRO/100");
}
static OPS: NetOps = NetOps::new(mac, link, counts, send, receive);
extern "C" fn mac(out: &mut [u8; 6]) {
    *out = queue().mac();
}
extern "C" fn link() -> bool {
    queue().link_up()
}
extern "C" fn counts(out: &mut FrameCounts) {
    *out = queue().take_frame_counts();
}
extern "C" fn send(data: Bytes) -> bool {
    queue().send(unsafe { data.get() })
}
extern "C" fn receive(buf: *mut u8, len: usize) -> isize {
    queue()
        .recv(unsafe { core::slice::from_raw_parts_mut(buf, len) })
        .map_or(-1, |n| n as isize)
}
