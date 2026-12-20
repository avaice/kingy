// AC'97（HD Audio より前の、PC の内蔵音源）。ICH〜ICH4 のコントローラ
//   コントローラ: バッファに置いた音を、コーデックへ送り続ける
//   コーデック（ミキサー）: 届いた音をアナログの信号にして、端子へ出す。音量もここで変える
#![no_std]
#![no_main]

use driver::api::{self, inb, inl, inw, outb, outl, outw, LogPart};
use driver::{AudioDevice, Pci};
use core::cell::Cell;
use core::ptr::write_volatile;

driver::driver! {
    class: driver::class::AC97,
    ids: [
        (0x8086, 0x2415), // ICH（QEMU の AC97）
        (0x8086, 0x2425), // ICH0
        (0x8086, 0x2445), // ICH2
        (0x8086, 0x2485), // ICH3（ThinkPad X22）
        (0x8086, 0x24C5), // ICH4（ThinkPad X40）
    ],
    probe: probe,
}

// コーデックのレジスタ
const RESET: u16 = 0x00;
const MASTER_VOLUME: u16 = 0x02;
const HEADPHONE_VOLUME: u16 = 0x04;
const MONO_VOLUME: u16 = 0x06;
const PCM_VOLUME: u16 = 0x18;
const POWER: u16 = 0x26; // 下位 4bit = 使える部品、上位 8bit = 電源を切る部品

const MUTE: u16 = 1 << 15;
const PCM_0DB: u16 = 0x0808;

// コントローラのレジスタ。PO_ は出力用
const PO_TABLE: u16 = 0x10;   // 32bit。バッファの表の番地
const PO_CURRENT: u16 = 0x14; // 8bit。鳴らしている行
const PO_LAST: u16 = 0x15;    // 8bit。この行を鳴らし終えたら止まる
const PO_STATUS: u16 = 0x16;  // 16bit
const PO_LEFT: u16 = 0x18;    // 16bit。鳴らしている行の残り（16bit の値の数）
const PO_CONTROL: u16 = 0x1B; // 8bit
const GLOBAL_CONTROL: u16 = 0x2C;
const GLOBAL_STATUS: u16 = 0x30;
const CODEC_BUSY: u16 = 0x34; // 8bit。読んで 0 なら、コーデックを1回読み書きできる

const RUN: u8 = 1 << 0;
const PO_RESET: u8 = 1 << 1;
const VENDOR_ID1: u16 = 0x7C;
const VENDOR_ID2: u16 = 0x7E;

// PCI の設定。ICH4 は、I/O ポートの窓（BAR0・BAR1）が初めは閉じている
const ICH4: u16 = 0x24C5;
const CFG: u8 = 0x40;         // 0x41 の bit0 が、I/O ポートの窓を開く
const IO_SPACE: u32 = 1 << 8;
const SUBSYSTEM: u8 = 0x2C;

const NOT_RESET: u32 = 1 << 1;  // GLOBAL_CONTROL: 0 = コーデックをリセット中
const WARM_RESET: u32 = 1 << 2; // GLOBAL_CONTROL: 眠っているコーデックを起こす
const CODEC_READY: u32 = 1 << 8;

const ROWS: usize = 32;
const ROW_SIZE: usize = 4096;
const BUFFER_SIZE: usize = ROWS * ROW_SIZE; // 約0.68秒ぶん

struct Ac97 {
    mixer: u16,
    bus: u16,
    buffer: usize,
    position: Cell<usize>, // 最後に読めた位置
}

static mut DEVICE: Ac97 = Ac97 { mixer: 0, bus: 0, buffer: 0, position: Cell::new(0) };

fn probe(pci: Pci) -> bool {
    api::log(&[
        LogPart::Text(b"ac97: "),
        LogPart::Hex(pci.device_id() as u64),
        LogPart::Text(b" subsystem "),
        LogPart::Hex(pci.read(SUBSYSTEM) as u64),
    ]);
    if pci.device_id() == ICH4 {
        let cfg = pci.read(CFG);
        if cfg & IO_SPACE == 0 {
            pci.write(CFG, cfg | IO_SPACE);
        }
    }
    let (Some(mixer), Some(bus)) = (pci.io_bar(0), pci.io_bar(1)) else {
        fail(b"no I/O ports");
        return false;
    };
    pci.enable_io();
    let device = unsafe { &mut *(&raw mut DEVICE) };
    (device.mixer, device.bus) = (mixer, bus);
    if device.init().is_none() {
        return false;
    }
    api::register_audio(device, b"Intel AC'97");
    true
}

fn fail(stage: &[u8]) {
    api::log(&[LogPart::Text(b"ac97: failed at "), LogPart::Text(stage)]);
}

// done が true を返すまで、1秒まで待つ
fn wait(mut done: impl FnMut() -> bool) -> Option<()> {
    (0..1000).any(|_| {
        let finished = done();
        if !finished {
            api::delay_us(1000);
        }
        finished
    }).then_some(())
}

impl Ac97 {
    // 音量を変えるときは割り込みの中から呼ばれるので、時間ではなく回数で見切る
    fn wait_codec(&self) {
        let _ = (0..1000).any(|_| unsafe { inb(self.bus + CODEC_BUSY) } & 1 == 0);
    }

    fn read_codec(&self, reg: u16) -> u16 {
        self.wait_codec();
        unsafe { inw(self.mixer + reg) }
    }

    fn write_codec(&self, reg: u16, value: u16) {
        self.wait_codec();
        unsafe { outw(self.mixer + reg, value) };
    }

    fn init(&mut self) -> Option<()> {
        if self.reset().is_none() {
            // 起こすだけでは話せないことがあるので、コーデックをリセットし直す
            self.cold_reset().or_else(|| {
                fail(b"codec ready");
                None
            })?;
        }
        api::log(&[
            LogPart::Text(b"ac97: codec "),
            LogPart::Hex((self.read_codec(VENDOR_ID1) as u64) << 16 | self.read_codec(VENDOR_ID2) as u64),
            LogPart::Text(b" status "),
            LogPart::Hex(unsafe { inl(self.bus + GLOBAL_STATUS) } as u64),
        ]);
        self.write_codec(RESET, 0);
        self.write_codec(POWER, 0); // 外のアンプ（EAPD）も、電源を入れたままにする
        wait(|| self.read_codec(POWER) & 0xF == 0xF).or_else(|| {
            fail(b"codec power");
            None
        })?;
        self.write_codec(PCM_VOLUME, PCM_0DB);
        self.set_volume(1, 1);

        if self.buffer == 0 {
            self.buffer = api::alloc_dma_pages(ROWS)?;
        }
        self.start().or_else(|| {
            fail(b"start");
            None
        })
    }

    // リセット中ならリセットを解き、すでに動いていれば眠っているコーデックを起こす
    fn reset(&self) -> Option<()> {
        unsafe {
            let control = inl(self.bus + GLOBAL_CONTROL);
            let reset = if control & NOT_RESET == 0 { NOT_RESET } else { NOT_RESET | WARM_RESET };
            outl(self.bus + GLOBAL_CONTROL, reset);
            wait(|| inl(self.bus + GLOBAL_CONTROL) & WARM_RESET == 0)?;
            wait(|| inl(self.bus + GLOBAL_STATUS) & CODEC_READY != 0)
        }
    }

    fn cold_reset(&self) -> Option<()> {
        unsafe {
            outl(self.bus + GLOBAL_CONTROL, 0);
            api::delay_us(10);
            outl(self.bus + GLOBAL_CONTROL, NOT_RESET);
            wait(|| inl(self.bus + GLOBAL_STATUS) & CODEC_READY != 0)
        }
    }

    // buffer を繰り返しコーデックへ送り始める
    fn start(&mut self) -> Option<()> {
        let table = api::alloc_dma()?;
        for row in 0..ROWS {
            unsafe {
                write_volatile((table + row * 8) as *mut u32, (self.buffer + row * ROW_SIZE) as u32);
                write_volatile((table + row * 8 + 4) as *mut u32, (ROW_SIZE / 2) as u32); // 16bit の値の数
            }
        }
        unsafe {
            outb(self.bus + PO_CONTROL, 0);
            outb(self.bus + PO_CONTROL, PO_RESET);
            wait(|| inb(self.bus + PO_CONTROL) & PO_RESET == 0)?;
            outl(self.bus + PO_TABLE, table as u32);
            outb(self.bus + PO_LAST, (ROWS - 1) as u8);
            outw(self.bus + PO_STATUS, 0x1C); // 前の印を消す
            outb(self.bus + PO_CONTROL, RUN);
            wait(|| inw(self.bus + PO_LEFT) != 0)
        }
    }
}

impl AudioDevice for Ac97 {
    fn buffer(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.buffer as *mut u8, BUFFER_SIZE) }
    }

    // 行の切り替わりでは行と残りが食い違うので、2回読んで同じときだけ使う
    fn position(&self) -> usize {
        for _ in 0..8 {
            let read = || unsafe { (inb(self.bus + PO_CURRENT) as usize % ROWS, inw(self.bus + PO_LEFT) as usize * 2) };
            let (row, left) = read();
            // 最後の行をいつも1周先に置く。タイマーが長く止まって最後まで鳴らし終えていても、これで続きから動き出す
            unsafe { outb(self.bus + PO_LAST, ((row + ROWS - 1) % ROWS) as u8) };
            if left == 0 || left > ROW_SIZE || read() != (row, left) {
                continue;
            }
            self.position.set(row * ROW_SIZE + ROW_SIZE - left);
            break;
        }
        self.position.get()
    }

    // 1段につき 3dB 下げる。目盛りは 1.5dB で、大きいほど小さい音になる
    fn set_volume(&mut self, level: usize, max: usize) {
        let down = ((max - level.min(max)) * 2).min(31) as u16;
        let volume = if level == 0 { MUTE } else { down << 8 | down };
        self.write_codec(MASTER_VOLUME, volume);
        self.write_codec(HEADPHONE_VOLUME, volume);
        self.write_codec(MONO_VOLUME, if level == 0 { MUTE } else { down });
    }
}
