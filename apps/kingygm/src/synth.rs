use alloc::vec::Vec;

use crate::bank::{Filter, Region};
use crate::effects::{BLOCK, Effects, Line, Mix, Stereo, audible, ramp, triangle};
use crate::midi::Message;
use crate::{AUDIO_RATE, Bank, Song};

pub(crate) const VOICES: usize = 96; // 最大3レイヤーの同梱音色でも32音鳴らせる。
const TAIL: usize = 2 * AUDIO_RATE;
const CHECKPOINT_INTERVAL: usize = 5 * AUDIO_RATE;
const MAX_CHECKPOINTS: usize = 64;
const PHASE_BITS: u32 = 32;
const NEAR_BITS: u32 = 20;
// キックが鳴った瞬間にベースを下げる量と、元に戻るまでの長さ。
const DUCK_DEPTH: f32 = 0.40;
const DUCK_FRAMES: f32 = 0.13 * AUDIO_RATE as f32;
// ベースの残響に足す量。残響とコーラスには、低音の締まりを保つよう約 150Hz より上だけを送る。
const BASS_REVERB: f32 = 0.60;
const BASS_LOW: f32 = 0.0195;
const DEFAULT_DRUM_ROOM: u8 = 35;

pub struct Playback {
    bank: Bank,
    song: Song,
    state: State,
    checkpoints: Vec<State>,
    drum_room: f32,
}

impl Playback {
    pub fn new(bank: Bank, song: Song) -> Option<Self> {
        Self::with_drum_room(bank, song, DEFAULT_DRUM_ROOM)
    }

    /// Sets the amount of extra room reverb on the drums, from 0 to 100 percent.
    pub fn with_drum_room(bank: Bank, song: Song, amount: u8) -> Option<Self> {
        let drum_room = f32::from(amount.min(100)) / 100.0;
        Some(Self { bank, song, state: State::new()?, checkpoints: Vec::new(), drum_room })
    }

    pub fn length(&self) -> usize {
        self.song.end + TAIL
    }

    pub fn position(&self) -> usize {
        self.state.frame - self.state.ready
    }

    /// 曲の中で音を鳴らすチャンネルを、ビット 0〜15 で返す。
    pub fn used_channels(&self) -> u16 {
        self.song.events.iter().fold(0, |used, event| match event.message {
            Message::NoteOn(channel, ..) => used | 1 << channel,
            _ => used,
        })
    }

    /// 前回の呼び出しから今までの、チャンネルごとの状態を返す。
    /// 短い音も見逃さないよう、鳴った鍵とレベルは前回からの分をまとめる。
    pub fn view(&mut self) -> View {
        let state = &mut self.state;
        let mut held = [0u128; 16];
        let mut voices = 0;
        for voice in state.voices.iter().flatten() {
            voices += 1;
            if voice.held {
                held[voice.channel as usize] |= 1 << voice.key;
            }
        }
        let byte = |ratio: f32| (ratio * 127.0 + 0.5).clamp(0.0, 127.0) as u8;
        let channels = core::array::from_fn(|index| {
            let channel = &state.channels[index];
            // 音量は振幅なので、見た目が耳に近くなるよう平方根で持ち上げる。
            let level = isqrt((state.peak[index].min(1.0) * 65025.0) as u32) as u8;
            ChannelView {
                program: channel.program,
                volume: byte(channel.volume),
                expression: byte(channel.expression),
                pan: (channel.pan * 63.0 + 0.5f32.copysign(channel.pan)) as i8,
                reverb: byte(channel.reverb),
                chorus: byte(channel.chorus),
                modulation: byte(channel.modulation),
                bend: channel.bend,
                sustain: channel.sustain,
                held: held[index],
                hit: state.hit[index],
                level,
            }
        });
        state.hit = [0; 16];
        state.peak = [0.0; 16];
        View { channels, voices }
    }

    // バッファの書き込みとキー入力の間に呼べるよう、一度に進める量を制限する。
    pub fn seek(&mut self, frame: usize, budget: usize) -> bool {
        let target = frame.min(self.length());
        let index = self.checkpoints.partition_point(|state| state.frame <= target);
        let checkpoint = index.checked_sub(1).map(|index| &self.checkpoints[index]);
        if let Some(checkpoint) = checkpoint
            && (target < self.position() || self.position() < checkpoint.frame)
        {
            self.state.restore(checkpoint);
        } else if target < self.position() {
            self.state.reset();
        }
        let mut remaining = (target - self.position()).min(budget);
        while remaining != 0 {
            remaining -= self.advance(remaining).len();
        }
        let reached = self.position() == target;
        if reached {
            self.state.hit = [0; 16];
            self.state.peak = [0.0; 16];
        }
        reached
    }

    pub fn render(&mut self, output: &mut [[i16; 2]]) -> usize {
        let frames = output.len().min(self.length() - self.position());
        let mut written = 0;
        while written < frames {
            let ready = self.advance(frames - written);
            let output = &mut output[written..written + ready.len()];
            for (offset, output) in ready.clone().zip(output) {
                *output = [self.state.block[0][offset], self.state.block[1][offset]].map(output_sample);
            }
            written += ready.len();
        }
        frames
    }

    /// 最大 `limit` フレーム進み、その分の音が `state.block` のどこにあるかを返す。
    fn advance(&mut self, limit: usize) -> core::ops::Range<usize> {
        if self.state.ready == 0 {
            self.mix_block();
        }
        let start = self.state.size - self.state.ready;
        let count = self.state.ready.min(limit);
        self.state.ready -= count;
        start..start + count
    }

    // 呼び出し側の区切り方によらず、いつも同じ所で区切って計算する。
    fn mix_block(&mut self) {
        let frame = self.state.frame;
        while let Some(event) = self.song.events.get(self.state.event).filter(|event| event.frame == frame) {
            self.state.message(&self.bank, &event.message);
            self.state.event += 1;
        }
        if frame == self.song.end {
            for voice in self.state.voices.iter_mut().flatten() {
                voice.release(self.bank.region(voice.region));
            }
        }
        // MIDIイベントと周期的な変調の境界で区切り、ブロック内で係数を共有する。
        let mut size = BLOCK - frame % BLOCK;
        if let Some(event) = self.song.events.get(self.state.event) {
            size = size.min(event.frame - frame);
        }
        if frame < self.song.end {
            size = size.min(self.song.end - frame);
        }
        self.state.mix(&self.bank, self.drum_room, size);
        self.state.frame += size;
        if self.state.frame.is_multiple_of(CHECKPOINT_INTERVAL) {
            self.save_checkpoint();
        }
        self.state.size = size;
        self.state.ready = size;
    }

    fn save_checkpoint(&mut self) {
        let Err(index) = self.checkpoints.binary_search_by_key(&self.state.frame, |state| state.frame) else {
            return;
        };
        let Some(mut snapshot) = State::new() else {
            return;
        };
        snapshot.restore(&self.state);
        if self.checkpoints.len() == MAX_CHECKPOINTS {
            self.checkpoints.remove(0);
            self.checkpoints.insert(index.saturating_sub(1), snapshot);
        } else if self.checkpoints.try_reserve(1).is_ok() {
            self.checkpoints.insert(index, snapshot);
        }
    }
}

/// 画面に出すための、1チャンネルの状態。
#[derive(Clone, Copy, Default)]
pub struct ChannelView {
    pub program: u8,
    pub volume: u8,     // 0〜127
    pub expression: u8, // 0〜127
    pub pan: i8,        // -63（左）〜63（右）
    pub reverb: u8,     // 0〜127
    pub chorus: u8,     // 0〜127
    pub modulation: u8, // 0〜127
    pub bend: i16,      // -8192〜8191
    pub sustain: bool,
    pub held: u128,     // いま押さえている鍵（ビット k = 鍵 k）
    pub hit: u128,      // 前回からの間に鳴らした鍵
    pub level: u8,      // 前回からの間のいちばん大きい音量（0〜255）
}

pub struct View {
    pub channels: [ChannelView; 16],
    pub voices: u8, // 鳴っている発音枠の数
}

#[derive(Clone, Copy)]
struct Channel {
    program: u8,
    volume: f32,
    expression: f32,
    pan: f32,
    sustain: bool,
    bend: i16,
    bend_semitones: u8,
    bend_cents: u8,
    fine_tuning: u16,
    coarse_tuning: i16,
    tuning: f32,
    rpn: [u8; 2],
    nrpn: [u8; 2],
    modulation: f32,
    pressure: f32,
    reverb: f32,
    chorus: f32,
    chorus_off: bool, // 曲が CC93 で 0 を指定した
    cutoff: u8,
    resonance: u8,
    sound: Option<Sound>,
}

/// NRPN で選ばれている、音色の調整。
#[derive(Clone, Copy)]
enum Sound {
    Cutoff,
    Resonance,
}

const CHANNEL: Channel = Channel {
    program: 0, volume: 100.0 / 127.0, expression: 1.0, pan: 0.0, sustain: false, bend: 0,
    bend_semitones: 2, bend_cents: 0, fine_tuning: 8192, coarse_tuning: 0, tuning: 0.0,
    rpn: [127; 2], nrpn: [127; 2], modulation: 0.0, pressure: 0.0,
    reverb: 0.18, chorus: 0.0, chorus_off: false, cutoff: 64, resonance: 64, sound: None,
};

impl Channel {
    fn control(&mut self, control: u8, value: u8) {
        let ratio = f32::from(value) / 127.0;
        match control {
            1 => self.modulation = ratio,
            6 if let Some(sound) = self.sound => match sound {
                Sound::Cutoff => self.cutoff = value,
                Sound::Resonance => self.resonance = value,
            },
            6 if self.rpn == [0, 0] => self.bend_semitones = value.min(24),
            6 if self.rpn == [0, 1] => self.fine_tuning = (u16::from(value) << 7) | (self.fine_tuning & 127),
            6 if self.rpn == [0, 2] => self.coarse_tuning = i16::from(value) - 64,
            7 => self.volume = ratio,
            10 => self.pan = ((f32::from(value) - 64.0) / 63.0).max(-1.0),
            11 => self.expression = ratio,
            38 if self.rpn == [0, 0] => self.bend_cents = value.min(99),
            38 if self.rpn == [0, 1] => self.fine_tuning = (self.fine_tuning & !127) | u16::from(value),
            64 => self.sustain = value >= 64,
            71 => self.resonance = value,
            74 => self.cutoff = value,
            91 => self.reverb = ratio,
            93 => {
                self.chorus = ratio;
                self.chorus_off = value == 0;
            }
            98 | 99 => {
                self.rpn = [127; 2];
                self.nrpn[usize::from(99 - control)] = value;
                // XG と GS で共通の番号。
                self.sound = match self.nrpn {
                    [1, 32] => Some(Sound::Cutoff),
                    [1, 33] => Some(Sound::Resonance),
                    _ => None,
                };
            }
            100 | 101 => {
                self.rpn[usize::from(101 - control)] = value;
                self.nrpn = [127; 2];
                self.sound = None;
            }
            121 => {
                self.sustain = false;
                self.expression = 1.0;
                self.bend = 0;
                self.rpn = [127; 2];
                self.nrpn = [127; 2];
                self.sound = None;
                self.modulation = 0.0;
                self.pressure = 0.0;
            }
            _ => {}
        }
        self.update_tuning();
    }

    fn update_tuning(&mut self) {
        let bend_range = u16::from(self.bend_semitones) * 100 + u16::from(self.bend_cents);
        self.tuning = f32::from(self.bend) * f32::from(bend_range) / 8192.0
            + (f32::from(self.fine_tuning) - 8192.0) * (100.0 / 8192.0)
            + f32::from(self.coarse_tuning) * 100.0;
    }
}

struct State {
    frame: usize,
    event: usize,
    channels: [Channel; 16],
    voices: [Option<Voice>; VOICES],
    active_limit: usize,
    effects: Effects,
    duck: f32,
    // 計算を終えた音。最後の `ready` フレームは、まだ取り出していない。
    block: Stereo,
    size: usize,
    ready: usize,
    // 画面用。view で取り出すまでの分をためる（シークの保存・復元には含めない）
    hit: [u128; 16],
    peak: [f32; 16],
}

impl State {
    fn new() -> Option<Self> {
        Some(Self {
            frame: 0, event: 0, channels: [CHANNEL; 16], voices: [None; VOICES], active_limit: 0,
            effects: Effects::new()?, duck: 0.0, block: [[0.0; BLOCK]; 2], size: 0, ready: 0, hit: [0; 16], peak: [0.0; 16],
        })
    }

    fn reset(&mut self) {
        self.frame = 0;
        self.event = 0;
        self.ready = 0;
        self.reset_channels();
    }

    fn reset_channels(&mut self) {
        self.channels.fill(CHANNEL);
        self.voices.fill(None);
        self.active_limit = 0;
        self.effects.reset();
        self.duck = 0.0;
    }

    fn restore(&mut self, source: &Self) {
        self.frame = source.frame;
        self.event = source.event;
        self.channels = source.channels;
        self.voices = source.voices;
        self.active_limit = source.active_limit;
        self.effects.restore(&source.effects);
        self.duck = source.duck;
        self.ready = 0;
    }

    fn message(&mut self, bank: &Bank, message: &Message) {
        match *message {
            Message::NoteOn(channel, key, velocity) => self.note_on(bank, channel, key, velocity),
            Message::NoteOff(channel, key) => self.note_off(bank, channel, key),
            Message::Program(channel, program) => self.channels[channel as usize].program = program,
            Message::Pitch(channel, value) => {
                let channel = &mut self.channels[channel as usize];
                channel.bend = value;
                channel.update_tuning();
            }
            Message::Pressure(channel, value) => self.channels[channel as usize].pressure = f32::from(value) / 127.0,
            Message::Control(channel, control, value) => self.control(bank, channel, control, value),
            Message::Reset => self.reset_channels(),
            Message::Tempo(_) => {}
        }
    }

    fn note_on(&mut self, bank: &Bank, channel: u8, key: u8, velocity: u8) {
        let program = self.channels[channel as usize].program;
        let drums = channel == 9;
        if drums && is_kick(key) {
            // 小さく鳴らしているキックでは、ベースもあまり下げない。
            let Channel { volume, expression, .. } = self.channels[channel as usize];
            let loudness = (volume * expression / CHANNEL.volume).min(1.0);
            self.duck = self.duck.max(DUCK_DEPTH * loudness * f32::from(velocity) / 127.0);
        }
        // Keep the Brass Section's room out of the gap between short notes.
        let reverb_scale = if !drums && program == 61 { 0.5 } else { 1.0 };
        let ensemble = if drums { 0.0 } else { ensemble(program) };
        let bass = !drums && matches!(program, 32..=39);
        for index in if drums { bank.drums(program) } else { bank.regions(program) } {
            let region = bank.region(index);
            if !(region.keys.0..=region.keys.1).contains(&key)
                || !(region.velocities.0..=region.velocities.1).contains(&velocity)
            {
                continue;
            }
            self.hit[channel as usize] |= 1 << key;
            if region.exclusive != 0 {
                for voice in self.voices.iter_mut().flatten() {
                    if voice.channel == channel && voice.serial != self.event
                        && bank.region(voice.region).exclusive == region.exclusive
                    {
                        voice.choke();
                    }
                }
            }
            let slot = self.voices.iter().position(Option::is_none).unwrap_or_else(|| {
                // 発音中の音より余韻を優先して、古い発音枠を譲ってもらう。
                self.voices.iter().enumerate().min_by_key(|(_, voice)| {
                    let voice = voice.unwrap();
                    (voice.released.is_none(), voice.serial)
                }).unwrap().0
            });
            self.voices[slot] = Some(Voice::new(index, region, self.event, channel, key, velocity, reverb_scale, ensemble, bass));
            self.active_limit = self.active_limit.max(slot + 1);
        }
    }

    fn note_off(&mut self, bank: &Bank, channel: u8, key: u8) {
        let serial = self.voices.iter().flatten()
            .filter(|voice| voice.channel == channel && voice.key == key && voice.held)
            .map(|voice| voice.serial).min();
        let Some(serial) = serial else { return };
        for voice in self.voices.iter_mut().flatten().filter(|voice| voice.serial == serial) {
            voice.held = false;
            let region = bank.region(voice.region);
            if !self.channels[channel as usize].sustain && (channel != 9 || region.mode != 0) {
                voice.release(region);
            }
        }
    }

    fn control(&mut self, bank: &Bank, channel: u8, control: u8, value: u8) {
        let channel_state = &mut self.channels[channel as usize];
        channel_state.control(control, value);
        match control {
            120 => {
                for slot in &mut self.voices {
                    if slot.is_some_and(|voice| voice.channel == channel) {
                        *slot = None;
                    }
                }
            }
            64 | 121 | 123..=127 => {
                for voice in self.voices.iter_mut().flatten().filter(|voice| voice.channel == channel) {
                    if control >= 123 {
                        voice.held = false;
                    }
                    let region = bank.region(voice.region);
                    if !channel_state.sustain && !voice.held && (channel != 9 || region.mode != 0 || control >= 123) {
                        voice.release(region);
                    }
                }
            }
            _ => {}
        }
    }

    fn mix(&mut self, bank: &Bank, drum_room: f32, size: usize) {
        let lfo = triangle(self.frame / BLOCK * BLOCK, AUDIO_RATE / 5);
        self.duck = (self.duck - size as f32 * (DUCK_DEPTH / DUCK_FRAMES)).max(0.0);
        let mut mix = Mix::SILENT;
        let mut level = [0.0f32; 16];
        for slot in &mut self.voices[..self.active_limit] {
            let Some(voice) = slot else { continue };
            let channel = &self.channels[voice.channel as usize];
            let region = bank.region(voice.region);
            let playing = voice.mix(bank, region, channel, lfo, drum_room, self.duck, size, &mut mix);
            level[voice.channel as usize] +=
                voice.level * voice.velocity * voice.velocity * channel.volume * channel.expression * region.gain;
            if !playing {
                *slot = None;
            }
        }
        for (peak, level) in self.peak.iter_mut().zip(level) {
            *peak = peak.max(level);
        }
        while self.active_limit > 0 && self.voices[self.active_limit - 1].is_none() {
            self.active_limit -= 1;
        }
        self.effects.process(self.frame, size, &mut mix, drum_room > 0.0);
        self.block = mix.dry;
    }
}

fn is_kick(key: u8) -> bool {
    matches!(key, 35 | 36)
}

/// 重ねて鳴らすと心地よい音色に、控えめなコーラスを足す量。
fn ensemble(program: u8) -> f32 {
    match program {
        4 | 5 => 0.55,             // エレクトリックピアノ
        16..=20 => 0.30,           // オルガン
        24..=28 => 0.40,           // ギター
        32 => 0.45,                // ウッドベース
        33..=39 => 0.90,           // エレキベース・シンセベース
        44 | 50..=54 => 0.40,       // ストリングス・声
        61..=63 => 0.45,           // ブラス
        80..=103 => 0.60,          // シンセ
        _ => 0.0,
    }
}

#[derive(Clone, Copy)]
struct Voice {
    region: usize,
    serial: usize,
    phase: u64,
    age: u32,
    released: Option<Release>,
    level: f32,
    amplitude: f32,
    tone: f32,
    filtered: [f32; 2],
    resonator: Option<Resonator>,
    motion: f32,
    velocity: f32,
    reverb_scale: f32,
    ensemble: f32,
    bass: bool,
    low: [f32; 2],
    punch: f32,
    pitch: f32,
    last_tuning: f32,
    step: u64,
    channel: u8,
    key: u8,
    held: bool,
}

#[derive(Clone, Copy)]
struct Release {
    left: u32,
    factor: f32,
}

const SAMPLE_SCALE: f32 = 1.0 / (32768.0 * 16384.0);
// キックとスネアの鳴り始めを強める量と、その長さ。
const PUNCH: f32 = 0.45;
const PUNCH_FRAMES: f32 = 0.025 * AUDIO_RATE as f32;

impl Release {
    // SoundFont のリリースは、設定した時間で 100dB 下がる速さで dB 単位に直線的に下げる。
    // 80dB 下がったら聴こえないので打ち切る。
    fn new(total: u32) -> Self {
        let total = total.max(96) as f32;
        // 1 フレームあたりの減り方は 1 に近いので、指数関数は 3 次の項まで展開すれば足りる。
        let x = -5.0 * core::f32::consts::LN_10 / total;
        Self { left: (total * 0.8) as u32, factor: 1.0 + x * (1.0 + x * (0.5 + x / 6.0)) }
    }
}

impl Voice {
    fn new(index: usize, region: &Region, serial: usize, channel: u8, key: u8, velocity: u8, reverb_scale: f32, ensemble: f32, bass: bool) -> Self {
        let pitch_key = if region.fixed_key <= 127 { region.fixed_key } else { key };
        let velocity = if region.fixed_velocity <= 127 { region.fixed_velocity } else { velocity };
        Self {
            region: index, serial, phase: 0, age: 0, released: None, level: 0.0, amplitude: 0.0, tone: 0.0, filtered: [0.0; 2], resonator: None, motion: 0.0,
            velocity: f32::from(velocity) / 127.0, reverb_scale, ensemble, bass, low: [0.0; 2],
            punch: if channel == 9 && (is_kick(key) || matches!(key, 38 | 40)) { PUNCH } else { 0.0 },
            pitch: f32::from(region.pitch) + f32::from(pitch_key) * f32::from(region.scale),
            last_tuning: f32::INFINITY, step: 0,
            channel, key, held: true,
        }
    }

    fn release(&mut self, region: &Region) {
        if self.released.is_none() {
            self.released = Some(Release::new(region.release.min(TAIL as u32)));
        }
    }

    fn choke(&mut self) {
        self.released = Some(Release::new(96));
    }

    /// `size` フレーム分の音を `mix` に足す。鳴り終わったら false を返す。
    #[allow(clippy::too_many_arguments)]
    fn mix(
        &mut self, bank: &Bank, region: &Region, channel: &Channel, lfo: f32, drum_room: f32, duck: f32, size: usize,
        mix: &mut Mix,
    ) -> bool {
        self.age = self.age.saturating_add(size as u32);
        if self.released.is_none() && self.age <= region.delay {
            return true;
        }
        if self.last_tuning != channel.tuning {
            self.last_tuning = channel.tuning;
            self.step = (pitch_ratio(self.pitch + channel.tuning) * (1u64 << PHASE_BITS) as f32).max(65536.0) as u64;
        }
        let depth = f32::from(region.modulation) + f32::from(region.vibrato)
            + 50.0 * channel.modulation + 25.0 * channel.pressure;
        let step = if depth == 0.0 {
            self.step
        } else {
            let exponent = lfo * depth * (core::f32::consts::LN_2 / 1200.0);
            let ratio = if exponent.abs() <= 0.07 {
                1.0 + exponent + 0.5 * exponent * exponent
            } else {
                pitch_ratio(lfo * depth)
            };
            // 比を固定小数点にして掛け、64ビットの浮動小数点の変換を避ける。
            (self.step >> 16) * u64::from((ratio * 65536.0) as i32 as u32)
        };
        let mut sound = [0.0; BLOCK];
        let playing = self.resample(bank, region, step, &mut sound[..size]);
        let fading = self.envelope(region, size);
        self.filter(bank.filter(region.filter), region, channel, &mut sound[..size]);

        let punch = 1.0 + self.punch * (1.0 - self.age as f32 * (1.0 / PUNCH_FRAMES)).max(0.0);
        let duck = if self.bass { 1.0 - duck } else { 1.0 };
        let gain = self.velocity * self.velocity * channel.volume * channel.expression * region.gain;
        let amplitude = self.level * gain * punch * duck * SAMPLE_SCALE;
        for (value, amplitude) in sound.iter_mut().zip(&ramp(self.amplitude, amplitude, size)) {
            *value *= amplitude;
        }
        self.amplitude = amplitude;

        let pan = (channel.pan + region.pan).clamp(-1.0, 1.0);
        let sides = [(1.0 - pan).min(1.0), (1.0 + pan).min(1.0)];
        // 曲が 0 を指定したときは、ベースに響きを足さない。
        let extra = if self.bass && channel.reverb > 0.0 { BASS_REVERB } else { 0.0 };
        let ensemble = if self.bass && channel.chorus_off { 0.0 } else { self.ensemble };
        let reverb = (region.reverb + channel.reverb + extra).min(1.0) * self.reverb_scale;
        let chorus = (region.chorus + channel.chorus + ensemble).min(1.0);
        let room = if self.channel == 9 {
            let weight = match self.key {
                35 | 36 => 0.12, // キックの低音は短く保つ
                38..=40 => 1.0,
                42 | 44 | 46 => 0.24,
                49 | 51 | 52 | 55 | 57 | 59 => 0.32,
                _ => 0.65,
            };
            weight * drum_room * (channel.reverb * 1.5).min(1.0)
        } else {
            0.0
        };
        add(&mut mix.dry, &sound, sides);
        if self.bass {
            let [mut first, mut second] = self.low;
            for value in &mut sound[..size] {
                first += (*value - first) * BASS_LOW;
                *value -= first;
                second += (*value - second) * BASS_LOW;
                *value -= second;
            }
            self.low = [audible(first), audible(second)];
        }
        for (bus, send) in [(&mut mix.reverb, reverb), (&mut mix.chorus, chorus), (&mut mix.drum_room, room)] {
            if send > 0.0 {
                add(bus, &sound, sides.map(|side| side * send));
            }
        }
        playing && fading
    }

    /// 録音を音程に合わせた速さで読む。値は `SAMPLE_SCALE` 倍すると -1〜1 になる。録音が終わったら false を返す。
    fn resample(&mut self, bank: &Bank, region: &Region, step: u64, output: &mut [f32]) -> bool {
        let sample = bank.sample(region.sample);
        let pcm = &bank.pcm[sample.offset..sample.offset + sample.count];
        let looping = region.mode == 1 || (region.mode == 3 && self.released.is_none());
        let end = if looping { region.loop_end as usize } else { sample.count };
        let mut phase = self.phase;
        let last = phase + step * output.len() as u64;
        let first = (phase >> PHASE_BITS) as usize;
        let window = (last >> PHASE_BITS) as usize + 2 - first;
        // ブロックの中に終わりが来なければ、32ビットの位置だけで読む。
        if first + window <= end && window <= 1 << (32 - NEAR_BITS) {
            let position = phase as u32 >> (32 - NEAR_BITS);
            read(&pcm[first..first + window], position, (step >> (PHASE_BITS - NEAR_BITS)) as u32, output);
            self.phase = last;
            return true;
        }
        let loop_start = u64::from(region.loop_start) << PHASE_BITS;
        let loop_end = u64::from(region.loop_end) << PHASE_BITS;
        for output in output {
            if looping && phase >= loop_end {
                phase = loop_start + (phase - loop_start) % (loop_end - loop_start);
            }
            let index = (phase >> PHASE_BITS) as usize;
            let Some(&near) = pcm.get(index) else {
                return false;
            };
            let next = if looping && index + 1 == end { region.loop_start as usize } else { index + 1 };
            *output = blend(phase as u32 >> 18, near, pcm.get(next).copied().unwrap_or(0));
            phase += step;
        }
        self.phase = phase;
        true
    }

    /// 音量とフィルターの動きを `size` フレーム進める。消えたら false を返す。
    fn envelope(&mut self, region: &Region, size: usize) -> bool {
        if let Some(release) = &mut self.released {
            self.level *= power(release.factor, size);
            release.left = release.left.saturating_sub(size as u32);
            if release.left == 0 || self.level == 0.0 {
                self.level = 0.0;
                return false;
            }
            return true;
        }
        let age = self.age - region.delay;
        self.level = if age <= region.attack {
            age as f32 / region.attack as f32
        } else {
            let elapsed = (age - region.attack).saturating_sub(region.hold).min(region.decay);
            1.0 + (region.sustain - 1.0) * (elapsed as f32 / region.decay as f32)
        };
        true
    }

    fn filter(&mut self, filter: &Filter, region: &Region, channel: &Channel, sound: &mut [f32]) {
        let frames = sound.len() as f32;
        let turn = |value: u8| f32::from(value) - 64.0;
        if !filter.moving {
            let brightness = if channel.cutoff == 64 {
                region.brightness
            } else {
                brightness(f32::from(filter.cutoff) + 75.0 * turn(channel.cutoff))
            };
            soften(brightness * (0.70 + 0.30 * self.velocity), &mut self.tone, sound);
            if channel.resonance <= 64 && self.resonator.is_none() {
                return;
            }
        }
        self.motion = if self.released.is_some() {
            (self.motion - frames * filter.release).max(0.0)
        } else {
            let age = (self.age - region.delay) as f32;
            let attack = age * filter.attack;
            if attack < 1.0 {
                attack
            } else {
                (1.0 - (age - filter.peak).max(0.0) * filter.decay).max(filter.sustain)
            }
        };
        // 弱く弾いた音は暗くする。カットオフが変化しない音色では、上の soften と同じくらいにする。
        let softness = if filter.moving { 2400.0 } else { 600.0 };
        let cutoff = f32::from(filter.cutoff) + f32::from(filter.depth) * self.motion
            - softness * (1.0 - self.velocity) + 75.0 * turn(channel.cutoff);
        let resonance = f32::from(filter.resonance) + 3.0 * turn(channel.resonance);
        let resonator = match self.resonator {
            Some(resonator) if resonator.cutoff == cutoff && resonator.resonance == resonance => resonator,
            _ => *self.resonator.insert(Resonator::new(cutoff, resonance, filter.moving)),
        };
        resonator.process(&mut self.filtered, sound);
    }
}

/// 録音を `position` から `step` ずつ進んで読む。どちらも下位 `NEAR_BITS` ビットが小数。
fn read(pcm: &[i16], mut position: u32, step: u32, output: &mut [f32]) {
    for output in output {
        let index = (position >> NEAR_BITS) as usize;
        if index + 1 < pcm.len() {
            *output = blend((position << (32 - NEAR_BITS)) >> 18, pcm[index], pcm[index + 1]);
        }
        position += step;
    }
}

/// 隣り合う値を、14ビットの `part` の割合で混ぜる。
fn blend(part: u32, near: i16, next: i16) -> f32 {
    ((i32::from(near) << 14) + (i32::from(next) - i32::from(near)) * part as i32) as f32
}

/// `soften` の係数。`cutoff` はセント。
fn brightness(cutoff: f32) -> f32 {
    // e の累乗を、セントで表した2の累乗に直す。
    let angle = pitch_ratio(cutoff.min(13_500.0)) * (8.1758 * 2.0 * core::f32::consts::PI / AUDIO_RATE as f32);
    1.0 - pitch_ratio(-angle * (1200.0 / core::f32::consts::LN_2))
}

fn soften(coefficient: f32, state: &mut f32, sound: &mut [f32]) {
    let mut filtered = *state;
    for value in sound {
        filtered += (*value - filtered) * coefficient;
        *value = filtered;
    }
    *state = filtered;
}

/// レゾナンスのあるフィルター（双二次）の係数と、その元になった値。
#[derive(Clone, Copy)]
struct Resonator {
    cutoff: f32,
    resonance: f32,
    lowpass: bool,
    input: [f32; 3],
    a: f32,
    b: f32,
}

impl Resonator {
    /// `cutoff` はセント、`resonance` は 0.1dB 単位。`lowpass` でなければ、`cutoff` の近くを強めるだけにする。
    fn new(cutoff: f32, resonance: f32, lowpass: bool) -> Self {
        // 20dB は 10 倍、つまり 3986 セントの比にあたる。
        let boost = resonance.clamp(0.0, 240.0) * (3986.314 / 200.0);
        let damping = core::f32::consts::SQRT_2 / pitch_ratio(boost);
        // レゾナンスで大きくなりすぎないよう、強めた量の4分の1だけ全体を下げる。
        let gain = pitch_ratio(-0.25 * boost);
        let angle = 8.1758 * core::f32::consts::PI / AUDIO_RATE as f32;
        let warp = tangent(pitch_ratio(cutoff.clamp(1500.0, 13_300.0)) * angle);
        let square = warp * warp;
        let scale = 1.0 / (1.0 + warp * damping + square);
        let input = if lowpass {
            [square, 2.0 * square, square]
        } else {
            // 強める量が 0 なら、分母と同じになって音を変えない。
            let width = core::f32::consts::SQRT_2 * warp;
            [1.0 + width + square, 2.0 * (square - 1.0), 1.0 - width + square]
        };
        Self {
            cutoff, resonance, lowpass, input: input.map(|value| value * scale * gain),
            a: 2.0 * (square - 1.0) * scale, b: (1.0 - warp * damping + square) * scale,
        }
    }

    fn process(&self, state: &mut [f32; 2], sound: &mut [f32]) {
        let Self { input: [near, middle, far], a, b, .. } = *self;
        let [mut first, mut second] = *state;
        if self.lowpass {
            // 入力の係数が 1:2:1 なので、掛け算を減らせる。
            for value in sound {
                let scaled = *value * near;
                let output = scaled + first;
                first = scaled + scaled - a * output + second;
                second = scaled - b * output;
                *value = output;
            }
        } else {
            for value in sound {
                let output = near * *value + first;
                first = middle * *value - a * output + second;
                second = far * *value - b * output;
                *value = output;
            }
        }
        *state = [first, second];
    }
}

fn add(bus: &mut Stereo, sound: &Line, gains: [f32; 2]) {
    for (bus, gain) in bus.iter_mut().zip(gains) {
        for (bus, value) in bus.iter_mut().zip(sound) {
            *bus += value * gain;
        }
    }
}

fn power(base: f32, mut exponent: usize) -> f32 {
    let (mut result, mut square) = (1.0, base);
    while exponent != 0 {
        if exponent & 1 != 0 {
            result *= square;
        }
        square *= square;
        exponent >>= 1;
    }
    result
}

/// 0〜1.3 の範囲で使う正接の近似。
fn tangent(x: f32) -> f32 {
    let square = x * x;
    x * (15.0 - square) / (15.0 - 6.0 * square)
}

fn isqrt(value: u32) -> u32 {
    let mut root = 0;
    for bit in (0..16).rev() {
        let next = root | 1 << bit;
        if next * next <= value {
            root = next;
        }
    }
    root
}

fn pitch_ratio(cents: f32) -> f32 {
    // f32 の仮数に収まる範囲で、半音間は線形補間する。
    const SEMITONES: [f32; 13] = [
        1.0, 1.0594631, 1.122462, 1.1892071, 1.2599211, 1.3348398, 1.4142135,
        1.4983071, 1.587401, 1.6817929, 1.7817974, 1.8877486, 2.0,
    ];
    let octaves = (cents / 1200.0 + 32.0).clamp(0.0, 63.0);
    let whole = octaves as usize;
    let semitones = (octaves - whole as f32) * 12.0;
    let index = semitones as usize;
    let fraction = semitones - index as f32;
    let scale = f32::from_bits(((whole + 95) as u32) << 23);
    scale * (SEMITONES[index] + fraction * (SEMITONES[index + 1] - SEMITONES[index]))
}

fn output_sample(value: f32) -> i16 {
    let level = value * 0.52;
    let excess = (level.abs() - 0.80).max(0.0);
    let limited = level.abs().min(0.80) + 0.20 * excess / (excess + 0.20);
    (limited.copysign(level) * 32767.0) as i16
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use crate::midi::TimedEvent;
    use crate::BUILTIN_BANK;

    use super::*;

    #[test]
    fn registered_tuning_parameters_apply_to_active_channel() {
        let mut channel = CHANNEL;
        channel.control(101, 0);
        channel.control(100, 1);
        channel.control(6, 96);
        assert_eq!(channel.tuning, 50.0);
        channel.control(100, 2);
        channel.control(6, 65);
        channel.bend = -4096;
        channel.update_tuning();
        assert_eq!(channel.tuning, 50.0);
        channel.control(121, 0);
        assert_eq!(channel.tuning, 150.0);
    }

    #[test]
    fn seek_restores_held_notes_controllers_and_effects() {
        let rate = AUDIO_RATE;
        let mut playback = Playback::new(Bank::parse(BUILTIN_BANK).unwrap(), Song {
            events: vec![
                TimedEvent { frame: 0, message: Message::Program(0, 48) },
                TimedEvent { frame: 0, message: Message::NoteOn(0, 60, 105) },
                TimedEvent { frame: rate, message: Message::Control(0, 64, 127) },
                TimedEvent { frame: 2 * rate, message: Message::NoteOff(0, 60) },
                TimedEvent { frame: 3 * rate, message: Message::Pitch(0, 4096) },
                TimedEvent { frame: 4 * rate, message: Message::Control(0, 10, 127) },
                TimedEvent { frame: 4 * rate, message: Message::Control(0, 93, 100) },
                TimedEvent { frame: 5 * rate - 9000, message: Message::Program(1, 38) },
                TimedEvent { frame: 5 * rate - 9000, message: Message::NoteOn(1, 36, 110) },
                TimedEvent { frame: 5 * rate - 2000, message: Message::NoteOn(9, 36, 110) },
                TimedEvent { frame: 5 * rate - 1400, message: Message::NoteOn(9, 40, 110) },
                TimedEvent { frame: 5 * rate + 1278, message: Message::Pitch(0, -4096) },
                TimedEvent { frame: 6 * rate, message: Message::Control(0, 64, 0) },
            ],
            end: 7 * rate,
        }).unwrap();

        let target = 5 * rate + 999;
        assert!(playback.seek(target, target));
        let mut first = [[0; 2]; 2048];
        assert_eq!(playback.render(&mut first), first.len());
        assert!(first.iter().any(|frame| frame[0] != frame[1]));
        assert!(!playback.seek(target, 300));
        assert!(playback.seek(target, 700));
        let mut after_seek = [[0; 2]; 2048];
        for chunk in after_seek.chunks_mut(113) {
            playback.render(chunk);
        }
        assert_eq!(first, after_seek);
    }

    fn play(messages: Vec<Message>, frames: usize) -> (Playback, Vec<[i16; 2]>) {
        let events = messages.into_iter().map(|message| TimedEvent { frame: 0, message }).collect();
        let song = Song { events, end: AUDIO_RATE };
        let mut playback = Playback::new(Bank::parse(BUILTIN_BANK).unwrap(), song).unwrap();
        let mut sound = vec![[0; 2]; frames];
        playback.render(&mut sound);
        (playback, sound)
    }

    /// 音の明るさ。隣り合う値の差は、高い音ほど大きい。
    fn measure(program: u8, velocity: u8, control: u8, value: u8) -> f64 {
        let (_, sound) = play(vec![
            Message::Program(0, program), Message::Control(0, control, value), Message::NoteOn(0, 60, velocity),
        ], AUDIO_RATE / 2);
        let power = |value: i32| f64::from(value) * f64::from(value);
        let change: f64 = sound.windows(2).map(|pair| power(i32::from(pair[1][0]) - i32::from(pair[0][0]))).sum();
        change / sound.iter().map(|frame| power(frame[0].into())).sum::<f64>()
    }

    #[test]
    fn cutoff_controller_darkens_and_brightens() {
        let [dark, normal, bright] = [20, 64, 100].map(|cutoff| measure(81, 100, 74, cutoff));
        assert!(dark * 2.0 < normal && normal < bright, "{dark} {normal} {bright}");
    }

    #[test]
    fn filter_controllers_change_soft_notes_smoothly() {
        for program in [2, 6, 11, 33, 56, 59, 82] {
            let normal = measure(program, 40, 74, 64);
            for control in [71, 74] {
                let ratio = measure(program, 40, control, 65) / normal;
                assert!((0.95..1.08).contains(&ratio), "{program} CC{control} {ratio}");
            }
            let raised = measure(program, 40, 74, 80);
            assert!(raised > normal * 0.98, "{program} {raised} {normal}");
        }
    }

    #[test]
    fn kick_makes_room_in_the_bass() {
        let bass = |drum, volume| {
            let (playback, _) = play(vec![
                Message::Program(0, 33), Message::NoteOn(0, 36, 100),
                Message::Control(9, 7, volume), Message::NoteOn(9, drum, 127),
            ], 960);
            playback.state.voices.iter().flatten().find(|voice| voice.channel == 0).unwrap().amplitude
        };
        let (kick, muted, hat) = (bass(36, 100), bass(36, 0), bass(42, 100));
        assert!(kick < hat * 0.75, "{kick} {hat}");
        assert_eq!(muted, hat);
    }

    #[test]
    fn bass_effects_turn_off_with_zero_sends() {
        // 左右の差の大きさ。
        let width = |sends: &[(u8, u8)]| {
            let mut messages = vec![Message::Program(0, 33)];
            messages.extend(sends.iter().map(|&(control, value)| Message::Control(0, control, value)));
            messages.push(Message::NoteOn(0, 36, 100));
            let (_, sound) = play(messages, AUDIO_RATE / 2);
            sound.iter().map(|&[left, right]| (f64::from(left) - f64::from(right)).powi(2)).sum::<f64>()
        };
        let wet = width(&[]);
        let [no_reverb, no_chorus, dry] = [&[(91, 0)][..], &[(93, 0)], &[(91, 0), (93, 0)]].map(width);
        assert!(no_reverb != wet && no_chorus < wet * 0.5 && dry < wet * 0.01, "{wet} {no_reverb} {no_chorus} {dry}");
    }

    #[test]
    fn drum_kits_follow_program_changes() {
        let bank = Bank::parse(BUILTIN_BANK).unwrap();
        assert_ne!(bank.drums(25), bank.drums(0));
        assert_eq!(bank.drums(27), bank.drums(24));
        assert_eq!(bank.drums(56), bank.drums(0));
    }
}
