// Intel HD Audio（PC の内蔵音源）
//   コントローラ: バッファに置いた音を、決まった速さでコーデックへ送り続ける
//   コーデック: 届いた音をアナログの信号にして、端子へ出す。中は「ウィジェット」という部品がつながってできている
// コーデックへの命令は CORB という表に書き、返事は RIRB という表で受け取る
#![no_std]
#![no_main]

use driver::{AudioDevice, Pci, api};
use core::ptr::{read_volatile, write_volatile};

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
const SET_CONNECTION: u32 = 0x701 << 8;  // 何番目の入力を使うか
const SET_POWER: u32 = 0x705 << 8;       // 0 = 電源を入れる
const SET_STREAM: u32 = 0x706 << 8;      // 上位 4bit = 受け取るストリームの番号
const SET_PIN: u32 = 0x707 << 8;
const SET_EAPD: u32 = 0x70C << 8;        // 2 = 端子の先のアンプ（内蔵スピーカー用など）の電源を入れる
const SET_FORMAT: u32 = 0x2 << 16;
const SET_AMP: u32 = 0x3 << 16;          // 音量と消音

// GET_PARAMETER で調べられる項目
const VENDOR_ID: u32 = 0x00;        // 上位 16bit = メーカー、下位 16bit = 型番
const NODE_COUNT: u32 = 0x04;       // 子の部品（bit16〜23 = 最初の番号、bit0〜7 = 数）
const FUNCTION_TYPE: u32 = 0x05;    // 下位 8bit が 1 = 音声
const WIDGET_CAPS: u32 = 0x09;      // 部品の種類と機能
const PIN_CAPS: u32 = 0x0C;
const IN_AMP_CAPS: u32 = 0x0D;      // 下位 7bit = 0dB になる目盛り
const CONNECTION_COUNT: u32 = 0x0E; // 入力側につながっている部品の数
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

const PIN_CAN_HEADPHONE: u32 = 1 << 3; // PIN_CAPS: ヘッドホンを鳴らせる
const PIN_CAN_OUTPUT: u32 = 1 << 4;    // PIN_CAPS
const PIN_HAS_EAPD: u32 = 1 << 16;     // PIN_CAPS: 端子の先にアンプがある
const PIN_HEADPHONE: u32 = 1 << 7;     // SET_PIN: ヘッドホン用のアンプを使う
const PIN_OUTPUT: u32 = 1 << 6;        // SET_PIN: 音を出す
const AMP_OUT: u32 = 1 << 15;       // SET_AMP: 出口側
const AMP_IN: u32 = 1 << 14;        // SET_AMP: 入口側（bit8〜11 = 何番目の入力か）
const AMP_BOTH: u32 = 0b11 << 12;   // SET_AMP: 左右とも
const AMP_MUTE: u32 = 1 << 7;       // SET_AMP: 消音
const MAX_DEPTH: usize = 5;         // 端子から DAC まで、部品をいくつまでたどるか
const MAX_AMPS: usize = 8;

struct Hda {
    regs: usize,
    corb: usize,     // 命令の表
    rirb: usize,     // 返事の表
    answered: usize, // 最後に読んだ返事の行
    codec: u32,      // 命令を送る相手（コーデックの番号）
    buffer: usize,   // 鳴らし続けるバッファ
    stream: usize,   // 出力ストリームのレジスタの位置
    amps: [(u32, u32); MAX_AMPS], // 音量を変えるときに動かすアンプ（部品の番号, 出口側のアンプの目盛り）。DAC で音量、端子で消音
    amp_count: usize,
}

static mut DEVICE: Hda = Hda { regs: 0, corb: 0, rirb: 0, answered: 0, codec: 0, buffer: 0, stream: 0, amps: [(0, 0); MAX_AMPS], amp_count: 0 };

fn probe(pci: Pci) -> bool {
    let base = pci.bar0();
    if pci.read(0x10) & 1 != 0 || base == 0 {
        return false;
    }
    pci.enable();
    if pci.vendor() == 0x8086 {
        pci.write(0x44, pci.read(0x44) & !0b111); // Intel は、音を流す通信路を TC0 にしておかないと音が乱れることがある
    }
    let Some(regs) = api::map_mmio(base, REGS_SIZE) else {
        return false;
    };
    let device = unsafe { &mut *(&raw mut DEVICE) };
    if device.init(regs).is_none() {
        return false;
    }
    let mut name = [0u8; 32];
    let len = device.name(&mut name);
    api::register_audio(device, &name[..len]);
    true
}

// done が true を返すまで待つ。音量を変えるときは割り込みの中から呼ばれるので、時間ではなく回数で見切る
fn wait(mut done: impl FnMut() -> bool) -> Option<()> {
    (0..1_000_000).any(|_| done()).then_some(())
}

impl Hda {
    // コーデックの名前（Realtek ALC269 など）を buf に書いて、長さを返す
    fn name(&mut self, buf: &mut [u8; 32]) -> usize {
        let id = self.parameter(0, VENDOR_ID);
        let (vendor, model) = (id >> 16, id & 0xFFFF);
        let maker: &[u8] = match vendor {
            0x10EC => b"Realtek ALC",
            0x14F1 => b"Conexant ",
            0x111D | 0x8384 => b"IDT ",
            0x11D4 => b"Analog Devices ",
            0x1013 => b"Cirrus Logic ",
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

    fn init(&mut self, regs: usize) -> Option<()> {
        self.regs = regs;
        self.write32(GCTL, 0);
        wait(|| self.read32(GCTL) & CRST == 0)?;
        api::delay_us(1000);
        self.write32(GCTL, CRST);
        wait(|| self.read32(GCTL) & CRST != 0)?;
        api::delay_us(1000); // コーデックが名乗り出るのを待つ
        let codecs = self.read16(STATESTS);

        if self.buffer == 0 { // 前のコントローラで失敗していたら、そのとき借りたものを使う
            self.corb = api::alloc_dma()?; // CORB（1KB）・BDL・RIRB（2KB）を1ページに置く
            self.buffer = api::alloc_dma_pages(BUFFER_PAGES)?;
        }
        self.rirb = self.corb + 0x800;
        self.start_rings();

        for codec in 0..15 {
            if codecs & 1 << codec == 0 {
                continue;
            }
            self.codec = codec;
            if self.connect_outputs() == Some(true) {
                return self.start_stream();
            }
        }
        None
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
        self.answered = 0;

        self.write8(CORBCTL, RING_RUN);
        self.write8(RIRBCTL, RING_RUN | RIRB_NOTIFY);
    }

    // コーデックの部品 nid に命令を送って、返事を受け取る
    fn command(&mut self, nid: u32, verb: u32) -> Option<u32> {
        let row = (self.read16(CORBWP) as usize + 1) % RING_ROWS;
        unsafe { write_volatile((self.corb + row * 4) as *mut u32, self.codec << 28 | nid << 20 | verb) };
        self.write16(CORBWP, row as u16);

        wait(|| self.read16(RIRBWP) as usize % RING_ROWS != self.answered)?;
        self.answered = self.read16(RIRBWP) as usize % RING_ROWS;
        self.write8(RIRBSTS, RIRB_CLEAR); // 印を消さないと、次の命令を送ってくれないコントローラがある
        Some(unsafe { read_volatile((self.rirb + self.answered * 8) as *const u32) })
    }

    fn parameter(&mut self, nid: u32, id: u32) -> u32 {
        self.command(nid, GET_PARAMETER | id).unwrap_or(0)
    }

    // nid の子の部品の番号
    fn children(&mut self, nid: u32) -> core::ops::Range<u32> {
        let count = self.parameter(nid, NODE_COUNT);
        let first = count >> 16 & 0xFF;
        first..first + (count & 0xFF)
    }

    // 音を出せる端子（スピーカー・ヘッドホン・ライン出力）を全部、DAC とつなぐ。1つでもつなげたら true
    fn connect_outputs(&mut self) -> Option<bool> {
        let mut connected = false;
        for group in self.children(0) {
            if self.parameter(group, FUNCTION_TYPE) & 0xFF != 1 {
                continue;
            }
            self.command(group, SET_POWER)?;
            api::delay_us(10_000); // 電源が入るのを待つ
            for pin in self.children(group) {
                let caps = self.parameter(pin, WIDGET_CAPS);
                let pin_caps = self.parameter(pin, PIN_CAPS);
                if caps >> 20 & 0xF != KIND_PIN || caps & DIGITAL != 0 || pin_caps & PIN_CAN_OUTPUT == 0 {
                    continue;
                }
                let config = self.command(pin, GET_PIN_CONFIG)?;
                let wired = config >> 30 != 1;            // 1 = 基板の上で何にもつながっていない
                let analog_out = config >> 20 & 0xF <= 2; // 0 = ライン出力、1 = スピーカー、2 = ヘッドホン
                if !wired || !analog_out || self.route(group, pin, MAX_DEPTH).is_none() {
                    continue;
                }
                let headphone = if pin_caps & PIN_CAN_HEADPHONE != 0 { PIN_HEADPHONE } else { 0 };
                self.command(pin, SET_PIN | PIN_OUTPUT | headphone)?;
                if pin_caps & PIN_HAS_EAPD != 0 {
                    self.command(pin, SET_EAPD | 2)?;
                }
                connected = true;
            }
        }
        Some(connected)
    }

    // nid から入力側へたどって DAC を探す。見つけたら、通り道の電源を入れ、入力を選び、音量を上げる
    fn route(&mut self, group: u32, nid: u32, depth: usize) -> Option<u32> {
        let caps = self.parameter(nid, WIDGET_CAPS);
        let kind = caps >> 20 & 0xF;
        if kind == KIND_DAC {
            if caps & DIGITAL != 0 {
                return None;
            }
            self.command(nid, SET_FORMAT | FORMAT as u32)?;
            self.command(nid, SET_STREAM | STREAM_TAG << 4)?;
        } else {
            if depth == 0 || caps & HAS_CONNECTIONS == 0 {
                return None;
            }
            let count = self.parameter(nid, CONNECTION_COUNT);
            if count & 0x80 != 0 {
                return None; // 番号が 16bit の形式（部品が多いコーデック）は扱わない
            }
            let used = (0..count).find(|&index| {
                // 番号は一度に4つずつ返ってくる。上位 bit が立っているのは「前の番号からここまで全部」の形式で、扱わない
                let next = self.command(nid, GET_CONNECTIONS | index & !3).unwrap_or(0x80) >> (index % 4 * 8) & 0xFF;
                next & 0x80 == 0 && self.route(group, next, depth - 1).is_some()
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
        }
        self.command(nid, SET_POWER)?;
        if let Some(steps) = self.set_amp(group, nid, caps, AMP_OUT, false) {
            let known = self.amps[..self.amp_count].iter().any(|&(amp, _)| amp == nid);
            if (kind == KIND_DAC || kind == KIND_PIN) && !known && self.amp_count < MAX_AMPS {
                self.amps[self.amp_count] = (nid, steps);
                self.amp_count += 1;
            }
        }
        Some(nid)
    }

    // 部品 nid のアンプ（side = AMP_OUT か、AMP_IN と入力の番号）を、0dB にするか消音する。アンプがあれば、その目盛りを返す
    fn set_amp(&mut self, group: u32, nid: u32, caps: u32, side: u32, mute: bool) -> Option<u32> {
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

    // 最初の出力ストリームで、buffer を繰り返しコーデックへ送り始める
    fn start_stream(&mut self) -> Option<()> {
        let bdl = self.corb + 0x400;
        let gcap = self.read16(GCAP) as usize;
        if gcap >> 12 == 0 {
            return None; // 出力ストリームがない
        }
        let stream = STREAMS + (gcap >> 8 & 0xF) * 0x20;
        self.write32(stream + SD_CTL, SD_RESET);
        wait(|| self.read32(stream + SD_CTL) & SD_RESET != 0)?;
        self.write32(stream + SD_CTL, 0);
        wait(|| self.read32(stream + SD_CTL) & SD_RESET == 0)?;

        // BDL は2行以上の決まりなので、バッファを半分ずつ登録する
        for half in 0..2 {
            let row = (bdl + half * 16) as *mut u64;
            unsafe {
                write_volatile(row, (self.buffer + half * BUFFER_SIZE / 2) as u64);
                write_volatile(row.add(1), (BUFFER_SIZE / 2) as u64); // 下位 32bit = 長さ
            }
        }
        self.write32(stream + SD_BDPL, bdl as u32);
        self.write32(stream + SD_BDPU, 0);
        self.write32(stream + SD_CBL, BUFFER_SIZE as u32);
        self.write16(stream + SD_LVI, 1);
        self.write16(stream + SD_FMT, FORMAT);
        self.write32(stream + SD_CTL, STREAM_TAG << 20);
        self.write32(stream + SD_CTL, STREAM_TAG << 20 | SD_RUN);
        self.stream = stream;
        Some(())
    }
}

impl AudioDevice for Hda {
    fn buffer(&mut self) -> &mut [u8] {
        unsafe { core::slice::from_raw_parts_mut(self.buffer as *mut u8, BUFFER_SIZE) }
    }

    fn position(&self) -> usize {
        self.read32(self.stream + SD_LPIB) as usize
    }

    // 1段につき 3dB 下げる。目盛りは、下位 7bit が 0dB の位置、bit16〜22 + 1 が1目盛りの大きさ（0.25dB 単位）。
    // 0dB より上げられないアンプ（端子の消音だけのアンプなど）は、無音のとき以外そのまま
    fn set_volume(&mut self, level: usize, max: usize) {
        for i in 0..self.amp_count {
            let (nid, steps) = self.amps[i];
            let down = (max - level.min(max)) as u32 * 12 / ((steps >> 16 & 0x7F) + 1);
            let gain = if level == 0 { AMP_MUTE } else { (steps & 0x7F).saturating_sub(down) };
            self.command(nid, SET_AMP | AMP_OUT | AMP_BOTH | gain);
        }
    }
}
