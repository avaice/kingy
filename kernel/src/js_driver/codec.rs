// HD Audio バス。コーデックの構成、出力経路、切り替え手順は JS から受け取る。
use crate::{audio, log, memory, paging, pci, timer};
use core::{
    cell::Cell,
    ptr::{read_volatile, write_volatile},
};
use driver::{Pci, abi::AudioOps};
use resample::Player;
const GCAP: usize = 0x00; // 16bit。bit8〜11 = 入力ストリームの数、bit12〜15 = 出力ストリームの数
const GCTL: usize = 0x08; // 32bit。bit0 を 0 にするとリセット、1 にすると動き出す
const STATESTS: usize = 0x0E; // 16bit。つながっているコーデックの番号の bit が立つ
const CORBLBASE: usize = 0x40; // 32bit。CORB の番地
const CORBUBASE: usize = 0x44;
const CORBWP: usize = 0x48; // 16bit。最後に命令を書いた行
const CORBRP: usize = 0x4A; // 16bit。コントローラが最後に送った行
const CORBCTL: usize = 0x4C; // 8bit
const CORBSIZE: usize = 0x4E; // 8bit
const RIRBLBASE: usize = 0x50; // 32bit。RIRB の番地
const RIRBUBASE: usize = 0x54;
const RIRBWP: usize = 0x58; // 16bit。コントローラが最後に返事を書いた行
const RINTCNT: usize = 0x5A; // 16bit。返事がいくつ届いたら RIRBSTS に印をつけるか
const RIRBCTL: usize = 0x5C; // 8bit
const RIRBSTS: usize = 0x5D; // 8bit
const RIRBSIZE: usize = 0x5E; // 8bit
const STREAMS: usize = 0x80; // ストリームのレジスタ（0x20 ずつ。入力用、出力用の順に並ぶ）
const REGS_SIZE: usize = 0x4000;

// ストリームのレジスタ（ストリームごとの先頭からの位置）
const SD_CTL: usize = 0x00; // 32bit。上位 8bit は状態
const SD_LPIB: usize = 0x04; // 32bit。いま鳴らしている位置（バッファの先頭からの byte 数）
const SD_CBL: usize = 0x08; // 32bit。バッファ全体の長さ
const SD_LVI: usize = 0x0C; // 16bit。BDL の最後の行
const SD_FMT: usize = 0x12; // 16bit。音の形式
const SD_BDPL: usize = 0x18; // 32bit。BDL（バッファの番地と長さの表）の番地
const SD_BDPU: usize = 0x1C;

const CRST: u32 = 1 << 0; // GCTL: 0 = リセット中
const POINTER_RESET: u16 = 1 << 15; // CORBRP・RIRBWP: 行を 0 に戻す
const RING_RUN: u8 = 1 << 1; // CORBCTL・RIRBCTL: 表を使い始める
const RIRB_NOTIFY: u8 = 1 << 0; // RIRBCTL: 返事が届いたら RIRBSTS に印をつける
const RIRB_CLEAR: u8 = 0b101; // RIRBSTS: 印を消す
const SD_RESET: u32 = 1 << 0;
const SD_RUN: u32 = 1 << 1;

const RING_ROWS: usize = 256; // CORB は1行 4byte、RIRB は1行 8byte
const RING_SIZE_256: u8 = 2; // CORBSIZE・RIRBSIZE: 256行
const STREAM_TAG: u32 = 1; // ストリームの番号（コントローラとコーデックで合わせる。0 は「使わない」）
const FORMAT: u16 = 0x0011; // 48kHz・16bit・2ch
const BUFFER_PAGES: usize = 32; // 約0.68秒ぶん
const BUFFER_SIZE: usize = BUFFER_PAGES * 4096;

// コーデックへの命令（下位に値を足して送る）

const MAX_AMPS: usize = 8;
const AMP_STEPS: u32 = 0x7f00;
const AMP_MUTE: u32 = 128;
const AMP_OUT: u32 = 1 << 15;
const AMP_BOTH: u32 = 3 << 12;
const SET_AMP: u32 = 3 << 16;
const GET_PIN_SENSE: u32 = 0xf0900;
const GET_POWER: u32 = 0xf0500;
const SET_POWER: u32 = 0x70500;
struct Hda {
    regs: usize,
    corb: usize,
    rirb: usize,
    answered: Cell<usize>,
    codec: u32,
    buffer: usize,
    stream: usize,
    amps: [(u32, u32); MAX_AMPS],
    amp_count: usize,
    speaker: Option<Speaker>,
    programs: [[(u32, u32); 32]; 2],
    lengths: [usize; 2],
    name: [u8; 32],
    card: Pci,
}
static mut DEVICE: Option<Hda> = None;
fn device() -> Option<&'static mut Hda> {
    unsafe { (*(&raw mut DEVICE)).as_mut() }
}
fn wait(mut done: impl FnMut() -> bool) -> Option<()> {
    (0..1_000_000).any(|_| done()).then_some(())
}

impl Hda {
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

    fn init(&mut self, regs: usize) -> Result<u16, &'static str> {
        self.regs = regs;
        self.amp_count = 0;
        self.write32(GCTL, 0);
        wait(|| self.read32(GCTL) & CRST == 0).ok_or("controller did not enter reset")?;
        timer::delay_us(1000);
        self.write32(GCTL, CRST);
        wait(|| self.read32(GCTL) & CRST != 0).ok_or("controller did not leave reset")?;
        timer::delay_us(1000); // コーデックが名乗り出るのを待つ
        let codecs = self.read16(STATESTS);
        if codecs & 0x7FFF == 0 {
            return Err("no codec");
        }

        if self.buffer == 0 {
            // 前のコントローラで失敗していたら、そのとき借りたものを使う
            self.corb = memory::alloc().ok_or("out of memory")?; // CORB（1KB）・BDL・RIRB（2KB）を1ページに置く
            self.buffer = memory::alloc_contiguous(BUFFER_PAGES).ok_or("out of memory")?;
        }
        self.rirb = self.corb + 0x800;
        self.start_rings();

        Ok(codecs)
    }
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
        unsafe {
            write_volatile(
                (self.corb + row * 4) as *mut u32,
                self.codec << 28 | nid << 20 | verb,
            )
        };
        self.write16(CORBWP, row as u16);

        wait(|| self.read16(RIRBWP) as usize % RING_ROWS != self.answered.get())?;
        let answered = self.read16(RIRBWP) as usize % RING_ROWS;
        self.answered.set(answered);
        self.write8(RIRBSTS, RIRB_CLEAR); // 印を消さないと、次の命令を送ってくれないコントローラがある
        Some(unsafe { read_volatile((self.rirb + answered * 8) as *const u32) })
    }

    fn start_stream(
        &mut self,
        buffer: usize,
        size: usize,
        format: u16,
    ) -> Result<(), &'static str> {
        let bdl = self.corb + 0x400;
        let gcap = self.read16(GCAP) as usize;
        if gcap >> 12 == 0 {
            return Err("no output stream");
        }
        let stream = STREAMS + (gcap >> 8 & 0xF) * 0x20;
        self.write32(stream + SD_CTL, SD_RESET);
        wait(|| self.read32(stream + SD_CTL) & SD_RESET != 0)
            .ok_or("stream did not enter reset")?;
        self.write32(stream + SD_CTL, 0);
        wait(|| self.read32(stream + SD_CTL) & SD_RESET == 0)
            .ok_or("stream did not leave reset")?;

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
            let down = if steps & AMP_STEPS == 0 {
                0
            } else {
                (max - level.min(max)) as u32 * 12 / ((steps >> 16 & 0x7F) + 1)
            };
            let gain = if level == 0 {
                AMP_MUTE
            } else {
                (steps & 0x7F).saturating_sub(down)
            };
            self.command(nid, SET_AMP | AMP_OUT | AMP_BOTH | gain);
        }
    }
}

impl Hda {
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

const PLAY_FORMAT: u16 = 0x4013;
const FRAME: usize = 8; // 1サンプルは 16bit × 4ch = 8byte
const FRAMES: usize = 16384; // バッファに入るサンプルの数（約0.37秒ぶん。書いておく 0.2秒より十分長く）
const PAGES: usize = FRAMES * FRAME / 4096;
const CHECK_MS: u64 = 250; // 挿し込みを調べる間隔

const GAINS: [i32; 32] = {
    let mut gains = [65536; 32];
    let mut i = 1;
    while i < gains.len() {
        gains[i] = (gains[i - 1] as i64 * 46396 / 65536) as i32; // 10^(-3/20)
        i += 1;
    }
    gains
};

pub struct Speaker {
    pub headphone: Option<u32>, // ヘッドホンの端子と DAC
    pub ring: usize,            // コントローラが鳴らすバッファ
    seen: usize, // 直したときの元の音を覚えておく所（カーネルのバッファと同じ大きさ）
    player: Cell<Player>,
    volume: Cell<(usize, usize)>, // 音量（段, 段の数）
    changed: Cell<bool>,          // 音量を、まだヘッドホンのアンプに伝えていない
    plugged: Cell<bool>,
    next_check: Cell<u64>,
}

impl Speaker {
    fn gain(&self) -> i32 {
        let (level, max) = self.volume.get();
        match level {
            _ if self.plugged.get() => GAINS[0], // ヘッドホンの音量は、コーデックのアンプで変える
            0 => 0,
            _ => GAINS[(max - level.min(max)).min(GAINS.len() - 1)],
        }
    }

    // 割り込みの中からも呼ばれるので、覚えるだけにする（コーデックへの命令は feed が送る）
    pub fn set_volume(&self, level: usize, max: usize) {
        self.volume.set((level, max));
        self.changed.set(true);
        self.next_check
            .set(self.next_check.get().min(timer::ticks()));
    }
}

pub const PLAY_SIZE: usize = FRAMES * FRAME;

impl Hda {
    fn plugged(&self, s: &Speaker) -> Option<bool> {
        match s.headphone {
            None => Some(false),
            Some(pin) => Some(self.command(pin, GET_PIN_SENSE)? & (1 << 31) != 0),
        }
    }
    fn switch(&self, s: &Speaker) -> Option<()> {
        let side = s.plugged.get() as usize;
        for &(nid, verb) in &self.programs[side][..self.lengths[side]] {
            self.command(nid, verb)?;
            if verb & 0xfff00 == SET_POWER {
                for _ in 0..50 {
                    if (self.command(nid, GET_POWER)? >> 4) & 15 == verb & 15 {
                        break;
                    }
                }
            }
        }
        if side == 1 {
            let (level, max) = s.volume.get();
            self.set_amps(level, max);
        }
        Some(())
    }
    pub fn feed(&self, speaker: &Speaker) -> usize {
        self.watch_jack(speaker);
        let played = self.read32(self.stream + SD_LPIB) as usize / FRAME % FRAMES;
        let (source, seen, ring) = unsafe {
            (
                core::slice::from_raw_parts(self.buffer as *const u8, BUFFER_SIZE),
                core::slice::from_raw_parts_mut(speaker.seen as *mut u8, BUFFER_SIZE),
                core::slice::from_raw_parts_mut(speaker.ring as *mut [i16; FRAME / 2], FRAMES),
            )
        };
        let mut player = speaker.player.get();
        let position = player.update(played, speaker.gain(), source, seen, ring);
        speaker.player.set(player);
        position
    }

    // CHECK_MS ごとに挿し込みを調べて、変わっていたら切り替える。変わった音量も、ここでヘッドホンのアンプに伝える
    fn watch_jack(&self, speaker: &Speaker) {
        let now = timer::ticks();
        if now < speaker.next_check.get() {
            return;
        }
        speaker.next_check.set(now + CHECK_MS);
        let Some(plugged) = self.plugged(speaker) else {
            speaker.next_check.set(u64::MAX); // 返事をしないコーデックを、割り込みの中で待ち続けない
            return;
        };
        let volume_changed = speaker.changed.take();
        if speaker.plugged.replace(plugged) != plugged {
            let _ = self.switch(speaker);
        } else if plugged && volume_changed {
            let (level, max) = speaker.volume.get();
            self.set_amps(level, max);
        }
    }
}

pub fn setup([op, i, a, b, _, _]: [u64; 6]) -> Option<u64> {
    if op == 60 {
        if let Some(old) = device() {
            if old.stream != 0 {
                return None;
            }
            old.write32(GCTL, 0);
            old.card.disable_bus_master();
        }
        let card = pci::function(i as usize)?;
        if card.class() != driver::class::HD_AUDIO || card.read(0x10) & 1 != 0 {
            return None;
        }
        let regs = paging::map_mmio(card.bar0(), REGS_SIZE)?;
        card.enable();
        if a != 0 {
            card.write(0x44, card.read(0x44) & !7);
        }
        if let Some(pcie) = card.capability(0x10).filter(|&n| n <= 0xf4) {
            let ctrl = card.read(pcie + 8) & 0xffff;
            card.write(pcie + 8, ctrl & !(1 << 11));
        }
        unsafe {
            DEVICE = Some(Hda {
                regs,
                corb: 0,
                rirb: 0,
                answered: Cell::new(0),
                codec: 0,
                buffer: 0,
                stream: 0,
                amps: [(0, 0); MAX_AMPS],
                amp_count: 0,
                speaker: None,
                programs: [[(0, 0); 32]; 2],
                lengths: [0; 2],
                name: [0; 32],
                card,
            })
        };
        return Some(device()?.init(regs).ok()? as u64);
    }
    let h = device()?;
    if h.stream != 0 || h.buffer == 0 || h.corb == 0 {
        return None;
    }
    match op {
        61 if i < 15 => {
            h.codec = i as u32;
            h.amp_count = 0;
            h.lengths = [0; 2];
            h.name = [0; 32];
        }
        62 if i < 256 && a < 1 << 20 => return h.command(i as u32, a as u32).map(u64::from),
        63 if i < 256 && h.amp_count < MAX_AMPS => {
            h.amps[h.amp_count] = (i as u32, a as u32);
            h.amp_count += 1;
        }
        64 if i < 2 && a < 256 && b < 1 << 20 => {
            let side = i as usize;
            *h.programs[side].get_mut(h.lengths[side])? = (a as u32, b as u32);
            h.lengths[side] += 1;
        }
        65 if i < 32 && (32..=126).contains(&a) => h.name[i as usize] = a as u8,
        66 if i == 0 => h.start_stream(h.buffer, BUFFER_SIZE, FORMAT).ok()?,
        66 if i == 1 && a <= 256 && h.lengths[0] > 0 => {
            let s = Speaker {
                headphone: (a < 256).then_some(a as u32),
                ring: memory::alloc_contiguous(PAGES)?,
                seen: memory::alloc_contiguous(BUFFER_PAGES)?,
                player: Cell::new(Player::new()),
                volume: Cell::new((1, 1)),
                changed: Cell::new(false),
                plugged: Cell::new(false),
                next_check: Cell::new(0),
            };
            s.plugged.set(h.plugged(&s)?);
            h.switch(&s)?;
            h.start_stream(s.ring, PLAY_SIZE, PLAY_FORMAT).ok()?;
            h.speaker = Some(s);
        }
        67 if i <= 1000 => timer::delay_us(i),
        _ => return None,
    }
    Some(0)
}

pub fn finish(success: bool) {
    let Some(h) = device() else { return };
    if !success || h.stream == 0 {
        h.write32(GCTL, 0);
        h.card.disable_bus_master();
        log::text(b"hda: no usable codec");
        return;
    }
    let name = &h.name[..h.name.iter().position(|&n| n == 0).unwrap_or(h.name.len())];
    use log::Part::{Number, Text};
    log::line(&[
        Text(b"hda: playing on codec "),
        Number(h.codec as u64),
        Text(b" ("),
        Text(name),
        Text(b")"),
    ]);
    super::profiles::audio(h.card);
    audio::register(&OPS, name);
}
static OPS: AudioOps = AudioOps::new(buffer, position, volume);
extern "C" fn buffer(len: &mut usize) -> *mut u8 {
    *len = BUFFER_SIZE;
    device().unwrap().buffer as *mut u8
}
extern "C" fn position() -> usize {
    device().unwrap().position()
}
extern "C" fn volume(level: usize, max: usize) {
    device().unwrap().set_volume(level, max)
}
