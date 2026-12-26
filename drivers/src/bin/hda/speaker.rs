// コーデックのデジタル出力につながった、内蔵スピーカー（MacBook 12" など）。
// 44.1kHz・4ch でしか鳴らず、コーデックに音量を変えるアンプもない。そこで、カーネルが書いた音（48kHz・ステレオ）を
// 直して、別のバッファに書く（書き方は crates/resample の Player）。スピーカーとヘッドホンは同時に鳴らせないので、挿し込みを見て切り替える
use crate::*;
use core::cell::Cell;
use resample::Player;

pub const FORMAT: u16 = 0x4013; // 44.1kHz・16bit・4ch
const FRAME: usize = 8;         // 1サンプルは 16bit × 4ch = 8byte
const FRAMES: usize = 16384;    // バッファに入るサンプルの数（約0.37秒ぶん。書いておく 0.2秒より十分長く）
const PAGES: usize = FRAMES * FRAME / 4096;
const CHECK_MS: u64 = 250;      // 挿し込みを調べる間隔

const PROCESSING_NODE: u32 = 0x24; // CS4208 の、音を加工する部品
const GPIOS: u32 = 0x37;           // 使う GPIO
const GPIO_OUTPUTS: u32 = 0x31;    // そのうち、出力にするもの
const GPIO_AMP: u32 = 1 << 0;      // スピーカーのアンプの電源

const SET_COEF_INDEX: u32 = 0x5 << 16; // 加工する部品の設定の番号
const SET_COEF: u32 = 0x4 << 16;       // その値
const SET_PROCESSING: u32 = 0x703 << 8;
const SET_DIGITAL: u32 = 0x70D << 8;   // デジタル出力の設定（下位 8bit）
const SET_DIGITAL_HIGH: u32 = 0x70E << 8;
const SET_CHANNELS: u32 = 0x72D << 8;  // チャネルの数 - 1
const SET_VENDOR: u32 = 0x7F0 << 8;    // CS4208 独自の設定
const GET_FORMAT: u32 = 0xA << 16;
const GET_AMP: u32 = 0xB << 16;
const GET_DIGITAL: u32 = 0xF0D << 8;
const GET_PIN: u32 = 0xF07 << 8;
const DIGITAL_ON: u32 = 1 << 0;
const DIGITAL_NO_COPYRIGHT: u32 = 1 << 4;
const D3: u32 = 3; // SET_POWER: 電源を切る

// 1段 3dB ずつ下げた大きさ（65536 = そのまま）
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
    group: u32,
    pub pin: u32,
    pub converter: u32, // 届いた音を、デジタルのまま端子へ送る部品
    pub headphone: Option<(u32, u32)>, // ヘッドホンの端子と DAC
    pub ring: usize,    // コントローラが鳴らすバッファ
    seen: usize,        // 直したときの元の音を覚えておく所（カーネルのバッファと同じ大きさ）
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
        self.next_check.set(self.next_check.get().min(api::now()));
    }
}

pub const PLAY_SIZE: usize = FRAMES * FRAME;

impl Hda {
    // group の中から、デジタル出力につながった内蔵スピーカーを探す
    pub fn find_speaker(&self, group: u32) -> Option<Speaker> {
        let (pin, converter) = self.children(group).find_map(|pin| {
            let caps = self.parameter(pin, WIDGET_CAPS);
            if caps >> 20 & 0xF != KIND_PIN || caps & DIGITAL == 0 || self.parameter(pin, PIN_CAPS) & PIN_CAN_OUTPUT == 0 {
                return None;
            }
            let config = self.command(pin, GET_PIN_CONFIG)?;
            if config >> 30 != 2 || config >> 20 & 0xF != 1 { // 2 = 本体に固定されている、1 = スピーカー
                return None;
            }
            let converter = self.command(pin, GET_CONNECTIONS)? & 0xFF;
            let caps = self.parameter(converter, WIDGET_CAPS);
            (caps >> 20 & 0xF == KIND_DAC && caps & DIGITAL != 0).then_some((pin, converter))
        })?;
        Some(Speaker {
            group, pin, converter, headphone: None, ring: 0, seen: 0, player: Cell::new(Player::new()),
            volume: Cell::new((1, 1)), changed: Cell::new(false), plugged: Cell::new(false), next_check: Cell::new(0),
        })
    }

    // バッファを用意して、挿し込みに合うほうから鳴らす
    pub fn start_speaker(&self, speaker: &mut Speaker) -> Result<(), &'static str> {
        speaker.ring = api::alloc_dma_pages(PAGES).ok_or("out of memory")?;
        speaker.seen = api::alloc_dma_pages(BUFFER_PAGES).ok_or("out of memory")?;
        for (index, value) in [(0x33, 0x0001), (0x34, 0x1C01)] { // ヘッドホンの種類を見分ける機能
            self.command(PROCESSING_NODE, SET_PROCESSING | 1).ok_or("no answer")?;
            self.command(PROCESSING_NODE, SET_COEF_INDEX | index).ok_or("no answer")?;
            self.command(PROCESSING_NODE, SET_COEF | value).ok_or("no answer")?;
        }
        speaker.plugged.set(self.plugged(speaker).ok_or("no answer")?);
        self.switch(speaker).ok_or("no answer")
    }

    fn plugged(&self, speaker: &Speaker) -> Option<bool> {
        let Some((pin, _)) = speaker.headphone else {
            return Some(false);
        };
        Some(self.command(pin, GET_PIN_SENSE)? & 1 << 31 != 0)
    }

    fn switch(&self, speaker: &Speaker) -> Option<()> {
        let (name, pin, converter) = match speaker.headphone {
            Some((pin, dac)) if speaker.plugged.get() => {
                self.play_headphone(speaker, pin, dac)?;
                (&b"headphone "[..], pin, dac)
            }
            _ => {
                self.play_speaker(speaker)?;
                (&b"speaker "[..], speaker.pin, speaker.converter)
            }
        };
        api::log(&[
            Text(b"hda: "), Text(name), Hex(pin as u64), Text(b" control "), Hex(self.command(pin, GET_PIN)? as u64),
            Text(b", dac "), Hex(converter as u64), Text(b" power "), Hex(self.command(converter, GET_POWER)? as u64),
            Text(b" stream "), Hex(self.command(converter, GET_STREAM)? as u64),
            Text(b" format "), Hex(self.command(converter, GET_FORMAT)? as u64),
            Text(b" digital "), Hex(self.command(converter, GET_DIGITAL)? as u64),
            Text(b" amp "), Hex(self.command(converter, GET_AMP | AMP_OUT)? as u64),
            Text(b" gpio "), Hex(self.command(speaker.group, GET_GPIO_DATA)? as u64),
        ]);
        Some(())
    }

    fn play_speaker(&self, speaker: &Speaker) -> Option<()> {
        // ヘッドホンの DAC が同じストリームを受け取っていると、スピーカーが鳴らない
        if let Some((pin, dac)) = speaker.headphone {
            self.command(dac, SET_STREAM)?;
            self.power(dac, D3)?;
            self.command(pin, SET_PIN | PIN_OUTPUT | PIN_HEADPHONE)?; // 端子は、鳴らさない間も切らない（挿し込みを調べるため）
        }
        let converter = speaker.converter;
        let stream = SET_STREAM | STREAM_TAG << 4;
        self.power(converter, 0)?;
        self.command(converter, SET_DIGITAL)?; // 形式は、出力を止めている間に変える
        self.command(converter, SET_FORMAT | FORMAT as u32)?;
        self.command(converter, SET_DIGITAL | DIGITAL_ON)?;
        self.command(converter, SET_DIGITAL_HIGH | 1)?;
        self.command(converter, SET_DIGITAL | DIGITAL_ON | DIGITAL_NO_COPYRIGHT)?;
        self.command(converter, stream)?;
        self.command(PROCESSING_NODE, SET_PROCESSING | 1)?;
        self.power(converter, D3)?;
        self.command(converter, SET_DIGITAL | DIGITAL_NO_COPYRIGHT)?;
        self.command(converter, SET_VENDOR | 3)?;
        self.power(converter, 0)?;
        self.command(converter, SET_DIGITAL | DIGITAL_ON | DIGITAL_NO_COPYRIGHT)?;
        self.command(converter, stream)?;
        self.command(converter, SET_CHANNELS | 3)?;
        self.command(speaker.pin, SET_CONNECTION)?;
        self.command(speaker.pin, SET_PIN | PIN_OUTPUT)?;
        self.set_gpio(speaker, GPIOS, GPIO_OUTPUTS, GPIO_AMP)
    }

    fn play_headphone(&self, speaker: &Speaker, pin: u32, dac: u32) -> Option<()> {
        self.set_gpio(speaker, GPIO_AMP, GPIO_AMP, 0)?;
        self.command(speaker.pin, SET_PIN)?;
        // スピーカーへ送る部品が同じストリームを受け取っていると、ヘッドホンが鳴らない
        self.command(speaker.converter, SET_STREAM)?;
        self.command(speaker.converter, SET_DIGITAL)?;
        self.power(speaker.converter, D3)?;
        self.power(dac, 0)?;
        self.command(dac, SET_FORMAT | FORMAT as u32)?;
        self.command(dac, SET_STREAM | STREAM_TAG << 4)?; // 4ch のうち、先の2つ（左と右）を受け取る
        self.command(pin, SET_PIN | PIN_OUTPUT | PIN_HEADPHONE)?;
        let (level, max) = speaker.volume.get();
        self.set_amps(level, max);
        Some(())
    }

    // mask の GPIO を使い、そのうち outputs を出力にして、data を出す
    fn set_gpio(&self, speaker: &Speaker, mask: u32, outputs: u32, data: u32) -> Option<()> {
        self.command(speaker.group, SET_GPIO_DIRECTION | outputs)?;
        self.command(speaker.group, SET_GPIO_DATA | data)?;
        self.command(speaker.group, SET_GPIO_MASK | mask)?;
        Some(())
    }

    // 電源を state にして、実際に変わるまで少しだけ待つ（割り込みの中から呼ばれるので、長くは待たない）
    fn power(&self, nid: u32, state: u32) -> Option<()> {
        self.command(nid, SET_POWER | state)?;
        for _ in 0..50 {
            if self.command(nid, GET_POWER)? >> 4 & 0xF == state {
                break;
            }
        }
        Some(())
    }

    // 鳴らし終えた所を無音に戻し、続きの音を直して書く。カーネルのバッファの、どこまで鳴らし終えたかを返す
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
        let now = api::now();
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
            self.switch(speaker);
        } else if plugged && volume_changed {
            let (level, max) = speaker.volume.get();
            self.set_amps(level, max);
        }
    }
}
