// Intel HD Audio（PC の内蔵音源）
//   コントローラ: バッファに置いた音を、決まった速さでコーデックへ送り続ける
//   コーデック: 届いた音をアナログの信号にして、端子へ出す。中は「ウィジェット」という部品がつながってできている
// コーデックへの命令は CORB という表に書き、返事は RIRB という表で受け取る
// 実機で音が出ないときに1回の起動で原因が分かるよう、コーデックの ID・端子の構成・初期化の各段階をログに書く
#![no_std]
#![no_main]

use driver::api::LogPart::{Hex, Number, Text};
use driver::{AudioDevice, Pci, api};
use core::cell::Cell;
use core::ptr::{read_volatile, write_volatile};

mod speaker;
use speaker::Speaker;

driver::driver! {
    class: driver::class::HD_AUDIO,
    ids: [], // 規格どおりに作られているので、メーカーや型番を問わない
    probe: probe,
}

// レジスタの位置
const GCAP: usize = 0x00;      // 16bit。bit8〜11 = 入力ストリームの数、bit12〜15 = 出力ストリームの数
const GCTL: usize = 0x08;      // 32bit。bit0 を 0 にするとリセット、1 にすると動き出す
const STATESTS: usize = 0x0E;  // 16bit。つながっているコーデックの番号の bit が立つ
const CORBLBASE: usize = 0x40; // 32bit。CORB の番地
const CORBUBASE: usize = 0x44;
const CORBWP: usize = 0x48;    // 16bit。最後に命令を書いた行
const CORBRP: usize = 0x4A;    // 16bit。コントローラが最後に送った行
const CORBCTL: usize = 0x4C;   // 8bit
const CORBSIZE: usize = 0x4E;  // 8bit
const RIRBLBASE: usize = 0x50; // 32bit。RIRB の番地
const RIRBUBASE: usize = 0x54;
const RIRBWP: usize = 0x58;    // 16bit。コントローラが最後に返事を書いた行
const RINTCNT: usize = 0x5A;   // 16bit。返事がいくつ届いたら RIRBSTS に印をつけるか
const RIRBCTL: usize = 0x5C;   // 8bit
const RIRBSTS: usize = 0x5D;   // 8bit
const RIRBSIZE: usize = 0x5E;  // 8bit
const STREAMS: usize = 0x80;   // ストリームのレジスタ（0x20 ずつ。入力用、出力用の順に並ぶ）
const REGS_SIZE: usize = 0x4000;

// ストリームのレジスタ（ストリームごとの先頭からの位置）
const SD_CTL: usize = 0x00;  // 32bit。上位 8bit は状態
const SD_LPIB: usize = 0x04; // 32bit。いま鳴らしている位置（バッファの先頭からの byte 数）
const SD_CBL: usize = 0x08;  // 32bit。バッファ全体の長さ
const SD_LVI: usize = 0x0C;  // 16bit。BDL の最後の行
const SD_FMT: usize = 0x12;  // 16bit。音の形式
const SD_BDPL: usize = 0x18; // 32bit。BDL（バッファの番地と長さの表）の番地
const SD_BDPU: usize = 0x1C;

const CRST: u32 = 1 << 0;       // GCTL: 0 = リセット中
const POINTER_RESET: u16 = 1 << 15; // CORBRP・RIRBWP: 行を 0 に戻す
const RING_RUN: u8 = 1 << 1;    // CORBCTL・RIRBCTL: 表を使い始める
const RIRB_NOTIFY: u8 = 1 << 0; // RIRBCTL: 返事が届いたら RIRBSTS に印をつける
const RIRB_CLEAR: u8 = 0b101;   // RIRBSTS: 印を消す
const SD_RESET: u32 = 1 << 0;
const SD_RUN: u32 = 1 << 1;

const RING_ROWS: usize = 256; // CORB は1行 4byte、RIRB は1行 8byte
const RING_SIZE_256: u8 = 2;  // CORBSIZE・RIRBSIZE: 256行
const STREAM_TAG: u32 = 1;    // ストリームの番号（コントローラとコーデックで合わせる。0 は「使わない」）
const FORMAT: u16 = 0x0011;   // 48kHz・16bit・2ch
const BUFFER_PAGES: usize = 32; // 約0.68秒ぶん
const BUFFER_SIZE: usize = BUFFER_PAGES * 4096;

// コーデックへの命令（下位に値を足して送る）
const GET_PARAMETER: u32 = 0xF00 << 8;
const GET_CONNECTIONS: u32 = 0xF02 << 8; // 入力側につながっている部品の番号を、4つずつ返す
const GET_PIN_CONFIG: u32 = 0xF1C << 8;  // 端子が何につながっているか
const GET_PIN_SENSE: u32 = 0xF09 << 8;   // bit31 = 端子に何か挿さっている
const GET_SUBSYSTEM: u32 = 0xF20 << 8;   // 上位 16bit = 基板を作ったメーカー（BIOS が書く）
const SET_CONNECTION: u32 = 0x701 << 8;  // 何番目の入力を使うか
const SET_PIN_SENSE: u32 = 0x709 << 8;   // 挿さっているかを調べさせる（PIN_SENSE_TRIGGER の端子だけ）
const SET_GPIO_DATA: u32 = 0x715 << 8;   // GPIO の出力の値
const SET_GPIO_MASK: u32 = 0x716 << 8;   // 使う GPIO
const SET_GPIO_DIRECTION: u32 = 0x717 << 8; // 1 = 出力
const SET_POWER: u32 = 0x705 << 8;       // 0 = 電源を入れる
const SET_STREAM: u32 = 0x706 << 8;      // 上位 4bit = 受け取るストリームの番号
const SET_PIN: u32 = 0x707 << 8;
const SET_EAPD: u32 = 0x70C << 8;        // 2 = 端子の先のアンプ（内蔵スピーカー用など）の電源を入れる
const SET_FORMAT: u32 = 0x2 << 16;
const SET_AMP: u32 = 0x3 << 16;          // 音量と消音
// 書いた設定を読み戻す命令（ログに書いて、コーデックが受け付けたかを確かめる）
const GET_POWER: u32 = 0xF05 << 8;       // bit0〜3 = 指示した状態、bit4〜7 = 実際の状態
const GET_STREAM: u32 = 0xF06 << 8;
const GET_GPIO_DATA: u32 = 0xF15 << 8;
const GET_PROCESSING: u32 = 0xF03 << 8;  // 0 = 止まっている、1 = 動いている、2 = 素通し

// GET_PARAMETER で調べられる項目
const VENDOR_ID: u32 = 0x00;        // 上位 16bit = メーカー、下位 16bit = 型番
const REVISION_ID: u32 = 0x02;
const NODE_COUNT: u32 = 0x04;       // 子の部品（bit16〜23 = 最初の番号、bit0〜7 = 数）
const FUNCTION_TYPE: u32 = 0x05;    // 下位 8bit が 1 = 音声
const WIDGET_CAPS: u32 = 0x09;      // 部品の種類と機能
const PIN_CAPS: u32 = 0x0C;
const IN_AMP_CAPS: u32 = 0x0D;      // 下位 7bit = 0dB になる目盛り
const CONNECTION_COUNT: u32 = 0x0E; // 入力側につながっている部品の数
const GPIO_COUNT: u32 = 0x11;       // 下位 8bit = GPIO の数
const OUT_AMP_CAPS: u32 = 0x12;

// WIDGET_CAPS の中身
const KIND_DAC: u32 = 0;   // 届いた音をアナログの信号にする
const KIND_MIXER: u32 = 2; // 入力を全部まぜる
const KIND_PIN: u32 = 4;   // 端子
const HAS_IN_AMP: u32 = 1 << 1;
const HAS_OUT_AMP: u32 = 1 << 2;
const OWN_AMP_CAPS: u32 = 1 << 3; // 音量の目盛りを自分で持っている（なければ親と同じ）
const HAS_CONNECTIONS: u32 = 1 << 8;
const DIGITAL: u32 = 1 << 9;
const POWER_CONTROL: u32 = 1 << 10; // 電源を部品ごとに入れ切りできる
const PROCESSING: u32 = 1 << 6;     // 音を加工する機能を持っている

const PIN_SENSE_TRIGGER: u32 = 1 << 1; // PIN_CAPS: 挿さっているかを調べる前に SET_PIN_SENSE が要る
const PIN_CAN_SENSE: u32 = 1 << 2;     // PIN_CAPS: 挿さっているかを調べられる
const PIN_CAN_HEADPHONE: u32 = 1 << 3; // PIN_CAPS: ヘッドホンを鳴らせる
const PIN_CAN_OUTPUT: u32 = 1 << 4;    // PIN_CAPS
const PIN_HAS_EAPD: u32 = 1 << 16;     // PIN_CAPS: 端子の先にアンプがある
const PIN_HEADPHONE: u32 = 1 << 7;     // SET_PIN: ヘッドホン用のアンプを使う
const PIN_OUTPUT: u32 = 1 << 6;        // SET_PIN: 音を出す
const AMP_OUT: u32 = 1 << 15;       // SET_AMP: 出口側
const AMP_IN: u32 = 1 << 14;        // SET_AMP: 入口側（bit8〜11 = 何番目の入力か）
const AMP_BOTH: u32 = 0b11 << 12;   // SET_AMP: 左右とも
const AMP_MUTE: u32 = 1 << 7;       // SET_AMP: 消音
const AMP_STEPS: u32 = 0x7F << 8;   // OUT_AMP_CAPS: 目盛りの数 - 1（0 なら、大きさは変えられない）
const MAX_DEPTH: usize = 5;         // 端子から DAC まで、部品をいくつまでたどるか
const MAX_AMPS: usize = 8;
const MAX_NODES: usize = 16;        // 音の通り道の部品（ログに書く）
const POWER_WAIT_MS: u32 = 300;     // 部品の電源が実際に入るまで待つ長さ
const NO_SNOOP: u32 = 1 << 11;      // PCI Express の Device Control: CPU のキャッシュを通さずにメモリを読んでよい

struct Hda {
    regs: usize,
    corb: usize,     // 命令の表
    rirb: usize,     // 返事の表
    answered: Cell<usize>, // 最後に読んだ返事の行
    codec: u32,      // 命令を送る相手（コーデックの番号）
    buffer: usize,   // 鳴らし続けるバッファ
    stream: usize,   // 出力ストリームのレジスタの位置
    amps: [(u32, u32); MAX_AMPS], // 音量を変えるときに動かすアンプ（部品の番号, 出口側のアンプの目盛り）。DAC で音量、端子で消音
    amp_count: usize,
    speaker: Option<Speaker>, // デジタル出力につながった内蔵スピーカー
    board: u32,      // PCI のサブシステム ID（下位 16bit = 基板を作ったメーカー）
    path: [(u32, u32); MAX_DEPTH + 1], // 最後につないだ端子から DAC までの部品（DAC から順に。部品の番号, 使う入力）
    path_len: usize,
    nodes: [u32; MAX_NODES], // つないだ端子から DAC までの部品すべて
    node_count: usize,
}

static mut DEVICE: Hda = Hda {
    regs: 0, corb: 0, rirb: 0, answered: Cell::new(0), codec: 0, buffer: 0, stream: 0, amps: [(0, 0); MAX_AMPS], amp_count: 0, speaker: None, board: 0,
    path: [(0, 0); MAX_DEPTH + 1], path_len: 0, nodes: [0; MAX_NODES], node_count: 0,
};

const APPLE: u16 = 0x106B;
const CS4208: u32 = 0x1013_4208; // Cirrus Logic CS4208（MacBook Pro 2013〜2015 など）

// 機種ごとの違い
struct Quirk {
    codec: u32,
    vendor: u16, // サブシステムか基板を作ったメーカー
    gpio: u32,   // 端子の先のアンプの電源を入れる GPIO
}

const QUIRKS: &[Quirk] = &[
    // Apple の CS4208（GPIO0 = スピーカー、GPIO1 = ヘッドホン）
    Quirk { codec: CS4208, vendor: APPLE, gpio: 0b11 },
];

fn probe(pci: Pci) -> bool {
    let board = pci.read(0x2C);
    api::log(&[
        Text(b"hda: controller "), Hex(pci.vendor() as u64), Text(b":"), Hex(pci.device_id() as u64),
        Text(b" board "), Hex(board as u64),
    ]);
    let base = pci.bar0();
    if pci.read(0x10) & 1 != 0 || base == 0 {
        api::log(&[Text(b"hda: no memory BAR")]);
        return false;
    }
    pci.enable();
    if pci.vendor() == 0x8086 {
        pci.write(0x44, pci.read(0x44) & !0b111); // Intel は、音を流す通信路を TC0 にしておかないと音が乱れることがある
    }
    // キャッシュを通さずに読まれると、CPU が書いたばかりの音がコントローラに届かない（Intel の PCH は、許されていればそう読む）
    if let Some(pcie) = pci.capability(0x10) {
        let control = pci.read(pcie + 8) & 0xFFFF; // 上位 16bit は状態（1 を書くと消える）
        pci.write(pcie + 8, control & !NO_SNOOP);
        api::log(&[Text(b"hda: pcie control "), Hex(control as u64), Text(b" -> "), Hex((pci.read(pcie + 8) & 0xFFFF) as u64)]);
    }
    let Some(regs) = api::map_mmio(base, REGS_SIZE) else {
        api::log(&[Text(b"hda: cannot map registers")]);
        return false;
    };
    let device = unsafe { &mut *(&raw mut DEVICE) };
    device.board = board;
    if let Err(reason) = device.init(regs) {
        api::log(&[Text(b"hda: "), Text(reason.as_bytes())]);
        device.write32(GCTL, 0); // 表の読み書きを止める（次のコントローラが同じメモリを使うので）
        return false;
    }
    let mut name = [0u8; 32];
    let len = device.name(&mut name);
    api::log(&[Text(b"hda: playing on codec "), Number(device.codec as u64), Text(b" ("), Text(&name[..len]), Text(b")")]);
    api::register_audio(device, &name[..len]);
    true
}

// done が true を返すまで待つ。音量を変えるときは割り込みの中から呼ばれるので、時間ではなく回数で見切る
fn wait(mut done: impl FnMut() -> bool) -> Option<()> {
    (0..1_000_000).any(|_| done()).then_some(())
}

impl Hda {
    // コーデックの名前（Realtek ALC269 など）を buf に書いて、長さを返す
    fn name(&self, buf: &mut [u8; 32]) -> usize {
        let id = self.parameter(0, VENDOR_ID);
        let (vendor, model) = (id >> 16, id & 0xFFFF);
        let maker: &[u8] = match vendor {
            0x10EC => b"Realtek ALC",
            0x14F1 => b"Conexant ",
            0x111D | 0x8384 => b"IDT ",
            0x11D4 => b"Analog Devices ",
            0x1013 => b"Cirrus Logic CS",
            0x1106 => b"VIA ",
            0x8086 => b"Intel ",
            0x1AF4 => b"QEMU ",
            _ => b"",
        };
        let mut len = maker.len();
        buf[..len].copy_from_slice(maker);
        let mut push = |byte: u8| {
            buf[len] = byte;
            len += 1;
        };
        let digit = |value: u32, i: u32| -> u8 {
            let d = (value >> (i * 4) & 0xF) as u8;
            if d < 10 { b'0' + d } else { b'A' + d - 10 }
        };
        if maker.is_empty() {
            (0..4).rev().for_each(|i| push(digit(vendor, i)));
            push(b':');
        }
        let skip = if vendor == 0x10EC { ((model.leading_zeros() - 16) / 4).min(3) } else { 0 }; // Realtek は 0x0269 → ALC269
        (0..4 - skip).rev().for_each(|i| push(digit(model, i)));
        len
    }

    fn read16(&self, reg: usize) -> u16 {
        unsafe { read_volatile((self.regs + reg) as *const u16) }
    }

    fn read32(&self, reg: usize) -> u32 {
        unsafe { read_volatile((self.regs + reg) as *const u32) }
    }

    fn write8(&self, reg: usize, value: u8) {
        unsafe { write_volatile((self.regs + reg) as *mut u8, value) }
    }

    fn write16(&self, reg: usize, value: u16) {
        unsafe { write_volatile((self.regs + reg) as *mut u16, value) }
    }

    fn write32(&self, reg: usize, value: u32) {
        unsafe { write_volatile((self.regs + reg) as *mut u32, value) }
    }

    fn init(&mut self, regs: usize) -> Result<(), &'static str> {
        self.regs = regs;
        self.amp_count = 0;
        self.write32(GCTL, 0);
        wait(|| self.read32(GCTL) & CRST == 0).ok_or("controller did not enter reset")?;
        api::delay_us(1000);
        self.write32(GCTL, CRST);
        wait(|| self.read32(GCTL) & CRST != 0).ok_or("controller did not leave reset")?;
        api::delay_us(1000); // コーデックが名乗り出るのを待つ
        let codecs = self.read16(STATESTS);
        api::log(&[Text(b"hda: codecs "), Hex(codecs as u64), Text(b" gcap "), Hex(self.read16(GCAP) as u64)]);
        if codecs & 0x7FFF == 0 {
            return Err("no codec");
        }

        if self.buffer == 0 { // 前のコントローラで失敗していたら、そのとき借りたものを使う
            self.corb = api::alloc_dma().ok_or("out of memory")?; // CORB（1KB）・BDL・RIRB（2KB）を1ページに置く
            self.buffer = api::alloc_dma_pages(BUFFER_PAGES).ok_or("out of memory")?;
        }
        self.rirb = self.corb + 0x800;
        self.start_rings();

        for codec in 0..15 {
            if codecs & 1 << codec == 0 {
                continue;
            }
            self.codec = codec;
            match self.connect_outputs() {
                Some(true) => return self.start(),
                Some(false) => api::log(&[Text(b"hda: codec "), Number(codec as u64), Text(b" has no analog output")]),
                None => api::log(&[Text(b"hda: codec "), Number(codec as u64), Text(b" stopped answering")]),
            }
        }
        Err("no usable codec")
    }

    // CORB と RIRB を使えるようにする
    fn start_rings(&mut self) {
        self.write8(CORBSIZE, RING_SIZE_256);
        self.write32(CORBLBASE, self.corb as u32);
        self.write32(CORBUBASE, 0);
        self.write16(CORBWP, 0);
        self.write16(CORBRP, POINTER_RESET);
        wait(|| self.read16(CORBRP) & POINTER_RESET != 0);
        self.write16(CORBRP, 0);
        wait(|| self.read16(CORBRP) & POINTER_RESET == 0);

        self.write8(RIRBSIZE, RING_SIZE_256);
        self.write32(RIRBLBASE, self.rirb as u32);
        self.write32(RIRBUBASE, 0);
        self.write16(RIRBWP, POINTER_RESET);
        self.write16(RINTCNT, 1);
        self.answered.set(0);

        self.write8(CORBCTL, RING_RUN);
        self.write8(RIRBCTL, RING_RUN | RIRB_NOTIFY);
    }

    // コーデックの部品 nid に命令を送って、返事を受け取る
    fn command(&self, nid: u32, verb: u32) -> Option<u32> {
        let row = (self.read16(CORBWP) as usize + 1) % RING_ROWS;
        unsafe { write_volatile((self.corb + row * 4) as *mut u32, self.codec << 28 | nid << 20 | verb) };
        self.write16(CORBWP, row as u16);

        wait(|| self.read16(RIRBWP) as usize % RING_ROWS != self.answered.get())?;
        let answered = self.read16(RIRBWP) as usize % RING_ROWS;
        self.answered.set(answered);
        self.write8(RIRBSTS, RIRB_CLEAR); // 印を消さないと、次の命令を送ってくれないコントローラがある
        Some(unsafe { read_volatile((self.rirb + answered * 8) as *const u32) })
    }

    fn parameter(&self, nid: u32, id: u32) -> u32 {
        self.command(nid, GET_PARAMETER | id).unwrap_or(0)
    }

    // nid の子の部品の番号
    fn children(&self, nid: u32) -> core::ops::Range<u32> {
        let count = self.parameter(nid, NODE_COUNT);
        let first = count >> 16 & 0xFF;
        first..first + (count & 0xFF)
    }

    // 音を出せる端子（スピーカー・ヘッドホン・ライン出力）を全部、DAC とつなぐ。1つでもつなげたら true
    fn connect_outputs(&mut self) -> Option<bool> {
        let id = self.command(0, GET_PARAMETER | VENDOR_ID)?;
        let revision = self.parameter(0, REVISION_ID);
        api::log(&[Text(b"hda: codec "), Number(self.codec as u64), Text(b" id "), Hex(id as u64), Text(b" rev "), Hex(revision as u64)]);
        let mut connected = false;
        for group in self.children(0) {
            if self.parameter(group, FUNCTION_TYPE) & 0xFF != 1 {
                continue;
            }
            self.command(group, SET_POWER)?;
            api::delay_us(10_000); // 電源が入るのを待つ
            let subsystem = self.command(group, GET_SUBSYSTEM)?;
            let gpios = self.parameter(group, GPIO_COUNT);
            let power = self.command(group, GET_POWER)?;
            api::log(&[
                Text(b"hda: audio group "), Hex(group as u64), Text(b" subsystem "), Hex(subsystem as u64),
                Text(b" gpio caps "), Hex(gpios as u64), Text(b" power "), Hex(power as u64),
            ]);
            self.node_count = 0;
            self.power_up(group)?;
            let quirk = QUIRKS.iter().find(|quirk| {
                let vendor = quirk.vendor as u32;
                quirk.codec == id && (subsystem >> 16 == vendor || self.board & 0xFFFF == vendor)
            });
            self.speaker = quirk.and_then(|_| self.find_speaker(group));
            let mut found = self.connect_pins(group, true)?;
            if !found {
                // BIOS が端子の構成を書いていない機種もあるので、そのときは出力できる端子を全部つなぐ
                api::log(&[Text(b"hda: no pin is configured as an output; trying every output pin")]);
                found = self.connect_pins(group, false)?;
            }
            if found {
                if self.speaker.is_none() {
                    self.power_amps(group, quirk)?;
                }
                self.check_streams()?;
            }
            connected |= found;
        }
        Some(connected)
    }

    // group の端子を DAC とつなぐ。configured なら、BIOS が書いた構成で出力になっている端子だけ。1つでもつなげたら true
    fn connect_pins(&mut self, group: u32, configured: bool) -> Option<bool> {
        let mut connected = false;
        let mut unused = 0; // 基板の上で何にもつながっていない端子の数（多いので、1行ずつは書かない）
        for pin in self.children(group) {
            let caps = self.parameter(pin, WIDGET_CAPS);
            if caps >> 20 & 0xF != KIND_PIN {
                continue;
            }
            let pin_caps = self.parameter(pin, PIN_CAPS);
            let config = self.command(pin, GET_PIN_CONFIG)?;
            let result = self.connect_pin(group, pin, caps, pin_caps, config, configured);
            if !configured && result == Err("not an output") {
                continue;
            }
            if result == Err("not connected") {
                unused += 1;
                continue;
            }
            let (outcome, dac) = match result {
                Ok(dac) => ("dac ", Some(dac)),
                Err(reason) => (reason, None),
            };
            // 端子に挿さっているか（ヘッドホンの端子など）。調べられない端子は書かない
            let mut jack: &[u8] = b"";
            if pin_caps & PIN_CAN_SENSE != 0 && config >> 30 == 0 {
                if pin_caps & PIN_SENSE_TRIGGER != 0 {
                    self.command(pin, SET_PIN_SENSE)?;
                    api::delay_us(1000);
                }
                jack = if self.command(pin, GET_PIN_SENSE)? & 1 << 31 != 0 { b", plugged" } else { b", empty" };
            }
            api::log(&[
                Text(b"hda: pin "), Hex(pin as u64), Text(b" config "), Hex(config as u64), Text(b" caps "), Hex(pin_caps as u64),
                Text(b": "), Text(outcome.as_bytes()), dac.map_or(Text(b""), |dac| Hex(dac as u64)), Text(jack),
            ]);
            if dac.is_some() {
                for i in (0..self.path_len).rev() {
                    let (nid, _) = self.path[i];
                    let known = self.nodes[..self.node_count].contains(&nid);
                    if !known && self.node_count < MAX_NODES {
                        self.nodes[self.node_count] = nid;
                        self.node_count += 1;
                    }
                }
                connected = true;
            }
        }
        if unused > 0 {
            api::log(&[Text(b"hda: "), Number(unused), Text(b" pins not connected")]);
        }
        Some(connected)
    }

    // group の部品の電源を全部入れて、実際に入るまで待つ。入らない部品があれば、ログに書いて先へ進む
    fn power_up(&mut self, group: u32) -> Option<()> {
        for nid in self.children(group) {
            if self.parameter(nid, WIDGET_CAPS) & POWER_CONTROL != 0 {
                self.command(nid, SET_POWER)?;
            }
        }
        let mut asleep = [(0u32, 0u32); 8];
        for ms in 0..=POWER_WAIT_MS {
            let mut count = 0;
            for nid in core::iter::once(group).chain(self.children(group)) {
                if nid != group && self.parameter(nid, WIDGET_CAPS) & POWER_CONTROL == 0 {
                    continue;
                }
                let power = self.command(nid, GET_POWER)?;
                if power >> 4 & 0xF != 0 { // bit4〜7 = 実際の状態。0 = D0
                    if count < asleep.len() {
                        asleep[count] = (nid, power);
                    }
                    count += 1;
                }
            }
            if count == 0 {
                api::log(&[Text(b"hda: widgets powered in "), Number(ms as u64), Text(b" ms")]);
                break;
            }
            if ms == POWER_WAIT_MS {
                let mut parts: [api::LogPart; 5 + 8 * 4] = core::array::from_fn(|_| Text(b""));
                let mut len = 0;
                for part in [Text(b"hda: "), Number(count as u64), Text(b" widgets still off after "), Number(ms as u64), Text(b" ms:")] {
                    parts[len] = part;
                    len += 1;
                }
                for &(nid, power) in &asleep[..count.min(asleep.len())] {
                    for part in [Text(b" "), Hex(nid as u64), Text(b" = "), Hex(power as u64)] {
                        parts[len] = part;
                        len += 1;
                    }
                }
                api::log(&parts[..len]);
            } else {
                api::delay_us(1000);
            }
        }
        // 音を加工する部品が止まっていると、音が通らないことがある
        for nid in self.children(group) {
            if self.parameter(nid, WIDGET_CAPS) & PROCESSING != 0 {
                let state = self.command(nid, GET_PROCESSING)?;
                api::log(&[Text(b"hda: widget "), Hex(nid as u64), Text(b" processing "), Hex(state as u64)]);
            }
        }
        Some(())
    }

    // DAC が受け取るストリームの番号が残っているかを確かめて、消えていたら書き直す
    fn check_streams(&mut self) -> Option<()> {
        for i in 0..self.node_count {
            let nid = self.nodes[i];
            if self.parameter(nid, WIDGET_CAPS) >> 20 & 0xF != KIND_DAC {
                continue;
            }
            let stream = self.command(nid, GET_STREAM)?;
            if stream >> 4 & 0xF == STREAM_TAG {
                continue;
            }
            self.command(nid, SET_FORMAT | self.format() as u32)?;
            self.command(nid, SET_STREAM | STREAM_TAG << 4)?;
            let again = self.command(nid, GET_STREAM)?;
            api::log(&[Text(b"hda: dac "), Hex(nid as u64), Text(b" lost its stream ("), Hex(stream as u64), Text(b"), set again: "), Hex(again as u64)]);
        }
        Some(())
    }

    // 端子 pin を DAC とつないで、音を出せるようにする。つないだ DAC の番号か、つながなかった理由を返す
    fn connect_pin(&mut self, group: u32, pin: u32, caps: u32, pin_caps: u32, config: u32, configured: bool) -> Result<u32, &'static str> {
        if let Some(speaker) = self.speaker.as_ref().filter(|speaker| speaker.pin == pin) {
            self.path_len = 0;
            return Ok(speaker.converter);
        }
        if caps & DIGITAL != 0 || pin_caps & PIN_CAN_OUTPUT == 0 {
            return Err("not an output");
        }
        if configured && config >> 30 == 1 {
            return Err("not connected"); // 基板の上で何にもつながっていない
        }
        if configured && config >> 20 & 0xF > 2 {
            return Err("not an output"); // 0 = ライン出力、1 = スピーカー、2 = ヘッドホン
        }
        self.path_len = 0;
        let dac = self.route(group, pin, MAX_DEPTH).ok_or("no path to a DAC")?;
        let headphone = if pin_caps & PIN_CAN_HEADPHONE != 0 { PIN_HEADPHONE } else { 0 };
        self.command(pin, SET_PIN | PIN_OUTPUT | headphone).ok_or("no answer")?;
        if pin_caps & PIN_HAS_EAPD != 0 {
            self.command(pin, SET_EAPD | 2).ok_or("no answer")?;
        }
        if let Some(speaker) = &mut self.speaker {
            speaker.headphone = Some((pin, dac));
        }
        Ok(dac)
    }

    // 端子の先のアンプの電源を、機種ごとの決まりで入れる
    fn power_amps(&self, group: u32, quirk: Option<&Quirk>) -> Option<()> {
        if let Some(&Quirk { gpio, .. }) = quirk {
            self.command(group, SET_GPIO_MASK | gpio)?;
            self.command(group, SET_GPIO_DIRECTION | gpio)?;
            self.command(group, SET_GPIO_DATA | gpio)?;
            let read = self.command(group, GET_GPIO_DATA)?;
            api::log(&[Text(b"hda: amplifiers on (gpio "), Hex(gpio as u64), Text(b", read "), Hex(read as u64), Text(b")")]);
        }
        Some(())
    }

    // nid から入力側へたどって DAC を探す。見つけたら、通り道の電源を入れ、入力を選び、音量を上げて、DAC の番号を返す
    fn route(&mut self, group: u32, nid: u32, depth: usize) -> Option<u32> {
        let caps = self.parameter(nid, WIDGET_CAPS);
        let kind = caps >> 20 & 0xF;
        self.command(nid, SET_POWER)?; // 電源が切れている間に書いた設定は、捨てられることがある
        let (dac, used) = if kind == KIND_DAC {
            if caps & DIGITAL != 0 {
                return None;
            }
            self.command(nid, SET_FORMAT | self.format() as u32)?;
            self.command(nid, SET_STREAM | STREAM_TAG << 4)?;
            (nid, 0)
        } else {
            if depth == 0 || caps & HAS_CONNECTIONS == 0 {
                return None;
            }
            let count = self.parameter(nid, CONNECTION_COUNT);
            if count & 0x80 != 0 {
                return None; // 番号が 16bit の形式（部品が多いコーデック）は扱わない
            }
            let (used, dac) = (0..count).find_map(|index| {
                // 番号は一度に4つずつ返ってくる。上位 bit が立っているのは「前の番号からここまで全部」の形式で、扱わない
                let next = self.command(nid, GET_CONNECTIONS | index & !3).unwrap_or(0x80) >> (index % 4 * 8) & 0xFF;
                if next & 0x80 != 0 {
                    return None;
                }
                self.route(group, next, depth - 1).map(|dac| (index, dac))
            })?;
            if kind == KIND_MIXER {
                // 使う入力だけを通して、残りは消音する（マイクの音がまざらないように）
                for index in 0..count {
                    self.set_amp(group, nid, caps, AMP_IN | index << 8, index != used);
                }
            } else {
                if count > 1 {
                    self.command(nid, SET_CONNECTION | used)?;
                }
                if kind != KIND_PIN { // 端子の入口側のアンプは、録音用
                    self.set_amp(group, nid, caps, AMP_IN | used << 8, false);
                }
            }
            (dac, used)
        };
        if let Some(mut steps) = self.set_amp(group, nid, caps, AMP_OUT, false) {
            // DAC で音量を変えられるなら、端子は消音にだけ使う（両方で下げると、小さくなりすぎる）
            if kind == KIND_PIN && self.amps[..self.amp_count].iter().any(|&(amp, steps)| amp == dac && steps & AMP_STEPS != 0) {
                steps &= !AMP_STEPS;
            }
            let known = self.amps[..self.amp_count].iter().any(|&(amp, _)| amp == nid);
            if (kind == KIND_DAC || kind == KIND_PIN) && !known && self.amp_count < MAX_AMPS {
                self.amps[self.amp_count] = (nid, steps);
                self.amp_count += 1;
            }
        }
        // ここまで来た部品は、どれも DAC への道の上にある（途中で行き止まった部品は None を返している）
        if self.path_len < self.path.len() {
            self.path[self.path_len] = (nid, used);
            self.path_len += 1;
        }
        Some(dac)
    }

    // 部品 nid のアンプ（side = AMP_OUT か、AMP_IN と入力の番号）を、0dB にするか消音する。アンプがあれば、その目盛りを返す
    fn set_amp(&self, group: u32, nid: u32, caps: u32, side: u32, mute: bool) -> Option<u32> {
        let (has, param) = if side & AMP_OUT != 0 { (HAS_OUT_AMP, OUT_AMP_CAPS) } else { (HAS_IN_AMP, IN_AMP_CAPS) };
        if caps & has == 0 {
            return None;
        }
        let owner = if caps & OWN_AMP_CAPS != 0 { nid } else { group };
        let steps = self.parameter(owner, param);
        let gain = if mute { AMP_MUTE } else { steps & 0x7F };
        self.command(nid, SET_AMP | side | AMP_BOTH | gain);
        Some(steps)
    }

    // コーデックへ送る音の形式
    fn format(&self) -> u16 {
        if self.speaker.is_some() { speaker::FORMAT } else { FORMAT }
    }

    fn start(&mut self) -> Result<(), &'static str> {
        let Some(mut speaker) = self.speaker.take() else {
            return self.start_stream(self.buffer, BUFFER_SIZE, FORMAT);
        };
        self.start_speaker(&mut speaker)?;
        self.start_stream(speaker.ring, speaker::PLAY_SIZE, speaker::FORMAT)?;
        self.speaker = Some(speaker);
        Ok(())
    }

    // 最初の出力ストリームで、buffer の size byte を繰り返しコーデックへ送り始める
    fn start_stream(&mut self, buffer: usize, size: usize, format: u16) -> Result<(), &'static str> {
        let bdl = self.corb + 0x400;
        let gcap = self.read16(GCAP) as usize;
        if gcap >> 12 == 0 {
            return Err("no output stream");
        }
        let stream = STREAMS + (gcap >> 8 & 0xF) * 0x20;
        self.write32(stream + SD_CTL, SD_RESET);
        wait(|| self.read32(stream + SD_CTL) & SD_RESET != 0).ok_or("stream did not enter reset")?;
        self.write32(stream + SD_CTL, 0);
        wait(|| self.read32(stream + SD_CTL) & SD_RESET == 0).ok_or("stream did not leave reset")?;

        // BDL は2行以上の決まりなので、バッファを半分ずつ登録する
        for half in 0..2 {
            let row = (bdl + half * 16) as *mut u64;
            unsafe {
                write_volatile(row, (buffer + half * size / 2) as u64);
                write_volatile(row.add(1), (size / 2) as u64); // 下位 32bit = 長さ
            }
        }
        self.write32(stream + SD_BDPL, bdl as u32);
        self.write32(stream + SD_BDPU, 0);
        self.write32(stream + SD_CBL, size as u32);
        self.write16(stream + SD_LVI, 1);
        self.write16(stream + SD_FMT, format);
        self.write32(stream + SD_CTL, STREAM_TAG << 20);
        self.write32(stream + SD_CTL, STREAM_TAG << 20 | SD_RUN);
        self.stream = stream;
        Ok(())
    }

    // 1段につき 3dB 下げる。目盛りは、下位 7bit が 0dB の位置、bit16〜22 + 1 が1目盛りの大きさ（0.25dB 単位）。
    // 大きさを変えられないアンプ（端子の消音だけのアンプなど）は、無音のとき以外そのまま
    fn set_amps(&self, level: usize, max: usize) {
        for &(nid, steps) in &self.amps[..self.amp_count] {
            let down = if steps & AMP_STEPS == 0 { 0 } else { (max - level.min(max)) as u32 * 12 / ((steps >> 16 & 0x7F) + 1) };
            let gain = if level == 0 { AMP_MUTE } else { (steps & 0x7F).saturating_sub(down) };
            self.command(nid, SET_AMP | AMP_OUT | AMP_BOTH | gain);
        }
    }
}

impl AudioDevice for Hda {
    fn buffer(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.buffer as *mut u8, BUFFER_SIZE) }
    }

    fn position(&self) -> usize {
        match &self.speaker {
            Some(speaker) => self.feed(speaker),
            None => self.read32(self.stream + SD_LPIB) as usize,
        }
    }

    fn set_volume(&mut self, level: usize, max: usize) {
        match &self.speaker {
            Some(speaker) => speaker.set_volume(level, max),
            None => self.set_amps(level, max),
        }
    }
}
