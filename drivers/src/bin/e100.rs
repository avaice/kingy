// Intel PRO/100 系のLANカード（ICH2〜ICH4 の内蔵LAN を含む）
// 送受信は、メモリに置いた「ブロック」の輪っかで行う。ブロックはヘッダ（16byte）のすぐ後ろにフレームが続く
//   受信（RU）: 空きブロックを並べておくと、カードが届いたフレームを書き込んで status に印をつける。空きがなくなると止まる
//   送信（CU）: ブロックを順に送り、S（一時停止）の印があるブロックを送ったら止まる。新しいブロックをつないだら再開させる
#![no_std]
#![no_main]

use driver::{FrameCounts, NetDevice, Pci, api};
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};

const fn intel<const N: usize>(devices: [u16; N]) -> [(u16, u16); N] {
    let mut ids = [(0x8086, 0); N];
    let mut i = 0;
    while i < N {
        ids[i].1 = devices[i];
        i += 1;
    }
    ids
}

driver::driver! {
    class: driver::class::ETHERNET,
    ids: intel([
        0x1029, 0x1030, 0x1209, 0x1229, // 82557〜82559
        0x2449, 0x2459, 0x245D, // ICH2
        0x1031, 0x1032, 0x1033, 0x1034, 0x1035, 0x1036, 0x1037, 0x1038, // ICH3（ThinkPad X22）
        0x1039, 0x103A, 0x103B, 0x103C, 0x103D, 0x103E, // ICH4
    ]),
    probe: probe,
}

// レジスタの位置
const STATUS: usize = 0x00;  // 8bit。bit2〜5 = RU の状態、bit6〜7 = CU の状態
const COMMAND: usize = 0x02; // 8bit。受け取られると 0 に戻る
const IRQ_MASK: usize = 0x03; // 8bit
const POINTER: usize = 0x04; // 32bit。命令に渡す番地
const PORT: usize = 0x08;    // 32bit。リセット
const EEPROM: usize = 0x0E;  // 8bit
const MDI: usize = 0x10;     // 32bit。PHY の読み書き
const REGS_SIZE: usize = 0x1000;

const RU_READY: u8 = 4;

// COMMAND に書く命令
const CU_START: u8 = 0x10;
const CU_RESUME: u8 = 0x20;
const CU_COUNTERS: u8 = 0x40; // 数えたフレームの数を書く番地を教える
const CU_BASE: u8 = 0x60;
const CU_DUMP_RESET: u8 = 0x70; // 数えたフレームの数を書いて、0 に戻す
const RU_START: u8 = 0x01;
const RU_BASE: u8 = 0x06;

const PORT_RESET: u32 = 0;
const PORT_SELECTIVE_RESET: u32 = 2; // 動いている DMA を止めてから、リセットする

// EEPROM のつながっている線
const CLOCK: u8 = 1 << 0;
const SELECT: u8 = 1 << 1;
const DATA_IN: u8 = 1 << 2;  // カード → EEPROM
const DATA_OUT: u8 = 1 << 3; // EEPROM → カード

// PHY
const BMCR: u32 = 0;
const BMSR: u32 = 1;
const BMCR_RESTART: u16 = 1 << 9;
const BMCR_ISOLATE: u16 = 1 << 10;
const BMCR_POWER_DOWN: u16 = 1 << 11;
const BMCR_AUTO: u16 = 1 << 12; // 速度を自動で合わせる
const BMSR_LINK: u16 = 1 << 2;

// ブロックのヘッダ（先頭からの位置）
const BLOCK_STATUS: usize = 0;  // 16bit
const BLOCK_COMMAND: usize = 2; // 16bit
const BLOCK_LINK: usize = 4;    // 32bit。次のブロック
const BLOCK_TABLE: usize = 8;   // 32bit。フレームが別の場所にあるときの表。NO_TABLE = すぐ後ろにある
const BLOCK_LENGTH: usize = 12; // 16bit。フレームの長さ
const BLOCK_SIZE: usize = 14;   // 16bit。受信: 受け取れる長さ / 送信: 送り始めるまでにためる量（8byte 単位）
const BLOCK_HEADER: usize = 16;
const NO_TABLE: u32 = 0xFFFF_FFFF;

const DONE: u16 = 1 << 15; // BLOCK_STATUS
const OK: u16 = 1 << 13;   // BLOCK_STATUS

// BLOCK_COMMAND
const END: u16 = 1 << 15; // ここで終わり
const SUSPEND: u16 = 1 << 14;
const SET_ADDRESS: u16 = 1;
const CONFIGURE: u16 = 2;
const TRANSMIT: u16 = 4;

const RX_COUNT: usize = 128; // 受信はタイマー割り込み（1ms ごと）で読む。割り込みが遅れても、あふれない数にする
const TX_COUNT: usize = 32;
const SLOT: usize = 2048; // ブロック1つの大きさ
const MAX_FRAME: usize = 1518;

const COUNTERS_DONE: u32 = 0xA007; // 数を書き終えた印
const COUNTERS_SIZE: usize = 96;

// 設定。送受信の詳しい動きを決める
const CONFIG: [u8; 22] = [
    22,   // 長さ
    0x08, // FIFO
    0, 0, 0, 0,
    0x32, // 標準の形のブロックと数え方を使う
    0x07, // 短すぎるフレームを捨てる。送信が途切れたら3回までやり直す
    0x01, // PHY と MII でつなぐ
    0,
    0x2E, // 送り元の MAC アドレスは自分で書く。プリアンブルは 7byte
    0,
    0x60, // フレームの間隔
    0x00, 0xF2,
    0x48, // 自分宛てとブロードキャストだけ受け取る
    0, 0x40,
    0xF2, // 短いフレームを埋める。受信した CRC は取り除く
    0x86, // 全二重かどうかは PHY に合わせる
    0x3F, 0x05,
];

struct E100 {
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

static mut DEVICE: E100 = E100 {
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

fn probe(pci: Pci) -> bool {
    let base = pci.bar0();
    if pci.read(0x10) & 1 != 0 || base == 0 {
        return false;
    }
    pci.enable_memory_only();
    let Some(regs) = api::map_mmio(base, REGS_SIZE) else {
        return false;
    };
    let device = unsafe { &mut *(&raw mut DEVICE) };
    if device.init(pci, regs).is_none() {
        return false;
    }
    api::register_net(device, b"Intel PRO/100");
    true
}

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
        let page = api::alloc_dma()?;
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

impl E100 {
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
        (0..10_000).any(|_| self.read8(COMMAND) == 0).then_some(())?;
        if let Some(pointer) = pointer {
            write32(self.regs + POINTER, pointer as u32);
        }
        fence(Ordering::SeqCst); // ブロックを書いてからカードに渡す
        self.write8(COMMAND, command);
        self.read8(COMMAND); // 書き込みを反映する
        Some(())
    }

    fn reset(&self) {
        for kind in [PORT_SELECTIVE_RESET, PORT_RESET] {
            write32(self.regs + PORT, kind);
            api::delay_us(20);
            self.read8(STATUS);
        }
        self.write8(IRQ_MASK, 1); // 割り込みは使わず、自分から見に行く
    }

    // EEPROM の word 番目の 16bit を読む。番地の長さは型番で違うので、最初に 0 番を読んで address_bits を合わせる
    fn read_eeprom(&self, word: u32, address_bits: &mut u32) -> u16 {
        const READ: u32 = 0b110;
        let set = |lines: u8| {
            self.write8(EEPROM, lines);
            self.read8(EEPROM);
            api::delay_us(4);
        };
        let request = (READ << *address_bits | word) << 16;
        let mut data = 0u16;
        set(SELECT | CLOCK);
        let mut bit = 32;
        while bit > 0 {
            bit -= 1;
            let line = if request >> bit & 1 != 0 { SELECT | DATA_IN } else { SELECT };
            set(line);
            set(line | CLOCK);
            let out = self.read8(EEPROM) & DATA_OUT != 0;
            // 番地を受け取り終えると 0 を返してくる。思ったより早ければ、番地が短い
            if !out && bit > 16 {
                *address_bits -= bit - 16;
                bit = 16 + 1;
            }
            data = data << 1 | out as u16;
        }
        set(0);
        data
    }

    fn read_mac(&mut self) -> Option<()> {
        let mut address_bits = 8;
        self.read_eeprom(0, &mut address_bits);
        for i in 0..3 {
            let word = self.read_eeprom(i as u32, &mut address_bits);
            self.mac[i * 2..i * 2 + 2].copy_from_slice(&word.to_le_bytes());
        }
        (self.mac != [0; 6] && self.mac[0] & 1 == 0).then_some(())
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

    fn write_phy(&self, phy: u32, reg: u32, value: u16) {
        self.mdi(1 << 26 | phy << 21 | reg << 16 | value as u32);
    }

    fn start_phy(&mut self) -> Option<()> {
        // ふつうは 1 番にいる
        self.phy = [1, 0].into_iter().chain(2..32).find(|&phy| {
            let (control, status) = (self.read_phy(phy, BMCR), self.read_phy(phy, BMSR));
            control != 0xFFFF && (control != 0 || status != 0)
        })?;
        let control = self.read_phy(self.phy, BMCR);
        if control & BMCR_AUTO == 0 || control & (BMCR_ISOLATE | BMCR_POWER_DOWN) != 0 {
            self.write_phy(self.phy, BMCR, BMCR_AUTO | BMCR_RESTART);
        }
        Some(())
    }

    // 設定用のブロックを1つ実行して、終わるまで待つ
    fn execute(&self, command: u16, data: &[u8]) -> Option<()> {
        let block = self.tx[0];
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), (block + BLOCK_TABLE) as *mut u8, data.len()) };
        write16(block + BLOCK_STATUS, 0);
        write16(block + BLOCK_COMMAND, command | END);
        self.command(CU_START, Some(block))?;
        for _ in 0..1000 {
            api::delay_us(10);
            if read16(block + BLOCK_STATUS) & DONE != 0 {
                return (read16(block + BLOCK_STATUS) & OK != 0).then_some(());
            }
        }
        None
    }

    fn init(&mut self, pci: Pci, regs: usize) -> Option<()> {
        self.regs = regs;
        self.reset();
        self.read_mac()?;
        self.start_phy()?;

        alloc_blocks(&mut self.rx)?;
        alloc_blocks(&mut self.tx)?;
        self.counters = api::alloc_dma()?;
        for &block in &self.rx {
            write16(block + BLOCK_STATUS, 0);
            write16(block + BLOCK_COMMAND, 0);
            write16(block + BLOCK_LENGTH, 0);
            write16(block + BLOCK_SIZE, MAX_FRAME as u16);
        }
        write16(self.rx[RX_COUNT - 1] + BLOCK_COMMAND, END);

        pci.enable();
        self.command(CU_BASE, Some(0))?;
        self.command(RU_BASE, Some(0))?;
        self.command(CU_COUNTERS, Some(self.counters))?;
        self.execute(CONFIGURE, &CONFIG)?;
        self.execute(SET_ADDRESS, &self.mac)?;

        for &block in &self.tx {
            write32(block + BLOCK_TABLE, NO_TABLE);
            write16(block + BLOCK_STATUS, DONE); // 最初は全部空き
        }
        self.command(RU_START, Some(self.rx[0]))
    }

    fn arrived(&self) -> bool {
        read16(self.rx[self.rx_next] + BLOCK_STATUS) & DONE != 0
    }
}

impl NetDevice for E100 {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn link_up(&self) -> bool {
        self.read_phy(self.phy, BMSR); // 一度切れた印が残っているので、2回読む
        let status = self.read_phy(self.phy, BMSR);
        status != 0xFFFF && status & BMSR_LINK != 0
    }

    fn take_frame_counts(&self) -> FrameCounts {
        let counter = |i: usize| unsafe { read_volatile((self.counters + i * 4) as *const u32) };
        for i in 0..COUNTERS_SIZE / 4 {
            write32(self.counters + i * 4, 0);
        }
        if self.command(CU_DUMP_RESET, None).is_some() {
            // 印の場所は型番で違う
            let _ = (0..100).any(|_| {
                api::delay_us(10);
                (16..COUNTERS_SIZE / 4).any(|i| counter(i) == COUNTERS_DONE)
            });
        }
        FrameCounts { good_tx: counter(0), good_rx: counter(9) }
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        if frame.len() > MAX_FRAME {
            return false;
        }
        let i = self.tx_next;
        let block = self.tx[i];
        // 割り込みが止まっている終了処理からも呼ばれるので、空きがなければ失敗を返す
        if read16(block + BLOCK_STATUS) & DONE == 0 {
            return false;
        }
        const WHOLE_FRAME: u16 = 1 << 15; // フレームは全部このブロックにある
        const THRESHOLD: u16 = 0xE0;
        unsafe { core::ptr::copy_nonoverlapping(frame.as_ptr(), (block + BLOCK_HEADER) as *mut u8, frame.len()) };
        write16(block + BLOCK_LENGTH, frame.len() as u16 | WHOLE_FRAME);
        write16(block + BLOCK_SIZE, THRESHOLD);
        write16(block + BLOCK_STATUS, 0);
        write16(block + BLOCK_COMMAND, TRANSMIT | SUSPEND);
        fence(Ordering::SeqCst); // 書き終えてから、前のブロックの先に進めるようにする
        self.tx_next = (i + 1) % TX_COUNT;
        if self.started {
            write16(self.tx[(i + TX_COUNT - 1) % TX_COUNT] + BLOCK_COMMAND, TRANSMIT);
            return self.command(CU_RESUME, None).is_some();
        }
        self.started = self.command(CU_START, Some(block)).is_some();
        self.started
    }

    fn recv(&mut self, buf: &mut [u8]) -> Option<usize> {
        for _ in 0..RX_COUNT {
            if !self.arrived() {
                // 空きがなくなって止まっていたら、次のブロックから受信し直す
                if self.read8(STATUS) >> 2 & 0xF == RU_READY {
                    return None;
                }
                if !self.arrived() {
                    self.command(RU_START, Some(self.rx[self.rx_next]));
                    return None;
                }
            }
            fence(Ordering::SeqCst); // 印を確認してから DMA の結果を読む
            let i = self.rx_next;
            let block = self.rx[i];
            let length = (read16(block + BLOCK_LENGTH) & 0x3FFF) as usize;
            let ok = read16(block + BLOCK_STATUS) & OK != 0 && length <= buf.len();
            if ok {
                unsafe { core::ptr::copy_nonoverlapping((block + BLOCK_HEADER) as *const u8, buf.as_mut_ptr(), length) };
            }
            // 読み終わったブロックを最後につなぎ直す
            write16(block + BLOCK_LENGTH, 0);
            write16(block + BLOCK_COMMAND, END);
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
