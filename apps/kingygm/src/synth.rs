use alloc::vec::Vec;

use crate::bank::Region;
use crate::midi::Message;
use crate::{AUDIO_RATE, Bank, Song};

pub(crate) const VOICES: usize = 96; // 最大3レイヤーの同梱音色でも32音鳴らせる。
const TAIL: usize = 2 * AUDIO_RATE;
const CHECKPOINT_INTERVAL: usize = 5 * AUDIO_RATE;
const MAX_CHECKPOINTS: usize = 64;
const DELAY: usize = 4096;
const CHORUS: usize = 2048;
const DIFFUSER: usize = 512;
const PHASE_BITS: u32 = 24;
const ONE: u64 = 1 << PHASE_BITS;
const CONTROL_STEP: usize = 32;
const REVERB_LEVEL: f32 = 0.33;
const CHORUS_LEVEL: f32 = 0.52;
const DEFAULT_DRUM_ROOM: u8 = 35;

#[derive(Clone, Copy, Default)]
struct Mix {
    dry: [f32; 2],
    reverb: [f32; 2],
    chorus: [f32; 2],
    drum_room: [f32; 2],
}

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
        self.state.frame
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
            remaining -= self.mix_block(remaining, &mut []);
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
            written += self.mix_block(frames - written, &mut output[written..frames]);
        }
        frames
    }

    fn mix_block(&mut self, limit: usize, output: &mut [[i16; 2]]) -> usize {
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
        let mut size = limit.min(CONTROL_STEP - frame % CONTROL_STEP);
        if let Some(event) = self.song.events.get(self.state.event) {
            size = size.min(event.frame - frame);
        }
        if frame < self.song.end {
            size = size.min(self.song.end - frame);
        }
        let mut mix = [Mix::default(); CONTROL_STEP];
        self.state.mix(&self.bank, self.drum_room, &mut mix[..size]);
        for (offset, mixed) in mix[..size].iter().enumerate() {
            let sample = self.state.effects(frame + offset, mixed, self.drum_room > 0.0);
            if let Some(out) = output.get_mut(offset) {
                *out = sample.map(output_sample);
            }
        }
        self.state.frame += size;
        if self.state.frame.is_multiple_of(CHECKPOINT_INTERVAL) {
            self.save_checkpoint();
        }
        size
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
    modulation: f32,
    pressure: f32,
    reverb: f32,
    chorus: f32,
}

const CHANNEL: Channel = Channel {
    program: 0, volume: 100.0 / 127.0, expression: 1.0, pan: 0.0, sustain: false, bend: 0,
    bend_semitones: 2, bend_cents: 0, fine_tuning: 8192, coarse_tuning: 0, tuning: 0.0,
    rpn: [127; 2], modulation: 0.0, pressure: 0.0,
    reverb: 0.18, chorus: 0.0,
};

impl Channel {
    fn control(&mut self, control: u8, value: u8) {
        let ratio = f32::from(value) / 127.0;
        match control {
            1 => self.modulation = ratio,
            6 if self.rpn == [0, 0] => self.bend_semitones = value.min(24),
            6 if self.rpn == [0, 1] => self.fine_tuning = (u16::from(value) << 7) | (self.fine_tuning & 127),
            6 if self.rpn == [0, 2] => self.coarse_tuning = i16::from(value) - 64,
            7 => self.volume = ratio,
            10 => self.pan = ((f32::from(value) - 64.0) / 63.0).max(-1.0),
            11 => self.expression = ratio,
            38 if self.rpn == [0, 0] => self.bend_cents = value.min(99),
            38 if self.rpn == [0, 1] => self.fine_tuning = (self.fine_tuning & !127) | u16::from(value),
            64 => self.sustain = value >= 64,
            91 => self.reverb = ratio,
            93 => self.chorus = ratio,
            98 | 99 => self.rpn = [127; 2],
            100 => self.rpn[1] = value,
            101 => self.rpn[0] = value,
            121 => {
                self.sustain = false;
                self.expression = 1.0;
                self.bend = 0;
                self.rpn = [127; 2];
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
    chorus: Vec<[f32; 2]>,
    reverb: Reverb,
    drum_delay: Vec<[f32; 2]>,
    drum_damping: [f32; 2],
    master: Master,
    // 画面用。view で取り出すまでの分をためる（シークの保存・復元には含めない）
    hit: [u128; 16],
    peak: [f32; 16],
}

impl State {
    fn new() -> Option<Self> {
        Some(Self {
            frame: 0, event: 0, channels: [CHANNEL; 16], voices: [None; VOICES], active_limit: 0,
            chorus: silence(CHORUS)?, reverb: Reverb::new()?, drum_delay: silence(DELAY)?, drum_damping: [0.0; 2],
            master: Master::default(), hit: [0; 16], peak: [0.0; 16],
        })
    }

    fn reset(&mut self) {
        self.frame = 0;
        self.event = 0;
        self.reset_channels();
    }

    fn reset_channels(&mut self) {
        self.channels.fill(CHANNEL);
        self.voices.fill(None);
        self.active_limit = 0;
        self.chorus.fill([0.0; 2]);
        self.reverb.reset();
        self.drum_delay.fill([0.0; 2]);
        self.drum_damping = [0.0; 2];
        self.master = Master::default();
    }

    fn restore(&mut self, source: &Self) {
        self.frame = source.frame;
        self.event = source.event;
        self.channels = source.channels;
        self.voices = source.voices;
        self.active_limit = source.active_limit;
        self.chorus.copy_from_slice(&source.chorus);
        self.reverb.restore(&source.reverb);
        self.drum_delay.copy_from_slice(&source.drum_delay);
        self.drum_damping = source.drum_damping;
        self.master = source.master;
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
        // Keep the Brass Section's room out of the gap between short notes.
        let reverb_scale = if !drums && program == 61 { 0.5 } else { 1.0 };
        let ensemble = if drums { 0.0 } else { ensemble(program) };
        for index in bank.regions(program, drums) {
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
            self.voices[slot] = Some(Voice::new(index, region, self.event, channel, key, velocity, reverb_scale, ensemble));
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

    fn mix(&mut self, bank: &Bank, drum_room: f32, output: &mut [Mix]) {
        let lfo = triangle(self.frame / CONTROL_STEP * CONTROL_STEP, AUDIO_RATE / 5);
        let mut level = [0.0f32; 16];
        for slot in &mut self.voices[..self.active_limit] {
            let Some(voice) = slot else { continue };
            let channel = &self.channels[voice.channel as usize];
            let region = bank.region(voice.region);
            if !voice.mix(bank, region, channel, lfo, drum_room, output) {
                *slot = None;
                continue;
            }
            level[voice.channel as usize] +=
                voice.level * voice.velocity * voice.velocity * channel.volume * channel.expression * region.gain;
        }
        for (peak, level) in self.peak.iter_mut().zip(level) {
            *peak = peak.max(level);
        }
        while self.active_limit > 0 && self.voices[self.active_limit - 1].is_none() {
            self.active_limit -= 1;
        }
    }

    fn effects(&mut self, frame: usize, mix: &Mix, drum_room: bool) -> [f32; 2] {
        let index = frame % DELAY;
        let phase = triangle(frame, 2 * AUDIO_RATE);
        self.chorus[frame % CHORUS] = mix.chorus;
        // 逆向きに揺れる2つの音を左右で組み替え、音程を保ったまま厚みと広がりを出す。
        let chorus = [
            self.chorus_tap(frame, 740.0 + phase * 62.0, 0) + self.chorus_tap(frame, 1130.0 - phase * 58.0, 1),
            self.chorus_tap(frame, 970.0 - phase * 74.0, 1) + self.chorus_tap(frame, 1390.0 + phase * 66.0, 0),
        ];
        let reverb = self.reverb.process(frame, phase, mix.reverb);
        let room = if drum_room { self.drum_room(index, mix.drum_room) } else { [0.0; 2] };
        self.master.process(frame, core::array::from_fn(|side| {
            mix.dry[side] + reverb[side] * REVERB_LEVEL + chorus[side] * CHORUS_LEVEL + room[side]
        }))
    }

    fn drum_room(&mut self, index: usize, send: [f32; 2]) -> [f32; 2] {
        let delay = |frames| self.drum_delay[(index + DELAY - frames) % DELAY];
        let [near_l, near_r] = delay(487);
        let [cross_l, cross_r] = delay(839);
        let [far_l, far_r] = delay(1499);
        let [late_l, late_r] = delay(2237);
        let late = [far_l * 0.65 + late_r * 0.35, far_r * 0.65 + late_l * 0.35];
        for (damped, late) in self.drum_damping.iter_mut().zip(late) {
            *damped += (late - *damped) * 0.28;
            if damped.abs() < 1e-8 {
                *damped = 0.0;
            }
        }
        let [tail_l, tail_r] = self.drum_damping;
        self.drum_delay[index] = [send[0] + 0.54 * tail_r, send[1] + 0.54 * tail_l];
        [
            0.56 * near_l + 0.29 * cross_r + 0.61 * tail_l,
            0.56 * near_r + 0.29 * cross_l + 0.61 * tail_r,
        ]
    }

    fn chorus_tap(&self, frame: usize, delay: f32, side: usize) -> f32 {
        read_between(delay, |frames| self.chorus[(frame + CHORUS - frames) % CHORUS][side])
    }
}

/// 反射を細かく散らしてから、4本の遅延を互いに混ぜて響かせる残響。
struct Reverb {
    diffusers: Vec<[f32; 4]>,
    lines: Vec<[f32; 4]>,
    damping: [f32; 4],
    low: [f32; 2],
}

impl Reverb {
    const DIFFUSION: [usize; 4] = [211, 241, 347, 379];
    const LENGTHS: [usize; 4] = [1433, 1777, 2137, 2539];
    // 1.4 秒で 60dB 下がる。
    const DECAY: [f32; 4] = [0.863, 0.833, 0.803, 0.770];

    fn new() -> Option<Self> {
        Some(Self { diffusers: silence(DIFFUSER)?, lines: silence(DELAY)?, damping: [0.0; 4], low: [0.0; 2] })
    }

    fn reset(&mut self) {
        self.diffusers.fill([0.0; 4]);
        self.lines.fill([0.0; 4]);
        self.damping = [0.0; 4];
        self.low = [0.0; 2];
    }

    fn restore(&mut self, source: &Self) {
        self.diffusers.copy_from_slice(&source.diffusers);
        self.lines.copy_from_slice(&source.lines);
        self.damping = source.damping;
        self.low = source.low;
    }

    fn process(&mut self, frame: usize, phase: f32, send: [f32; 2]) -> [f32; 2] {
        let mut input = [0.0; 2];
        let mut diffused = [0.0; 4];
        for side in 0..2 {
            // 低音は響かせず、輪郭を保つ（約 180Hz）。
            self.low[side] = audible(self.low[side] + (send[side] - self.low[side]) * 0.0233);
            input[side] = send[side] - self.low[side];
            for stage in [side, side + 2] {
                let past = self.diffusers[(frame + DIFFUSER - Self::DIFFUSION[stage]) % DIFFUSER][stage];
                diffused[stage] = audible(input[side] + past * 0.6);
                input[side] = past - diffused[stage] * 0.6;
            }
        }
        self.diffusers[frame % DIFFUSER] = diffused;

        for line in 0..4 {
            // 長い2本をわずかに揺らし、特定の音程だけが鳴り残らないようにする。
            let sway = [0.0, 0.0, 9.0, -11.0][line] * phase;
            let past = read_between(Self::LENGTHS[line] as f32 + sway, |frames| {
                self.lines[(frame + DELAY - frames) % DELAY][line]
            });
            self.damping[line] = audible(self.damping[line] + (past - self.damping[line]) * 0.45);
        }
        let [a, b, c, d] = core::array::from_fn(|line| self.damping[line] * Self::DECAY[line] * 0.5);
        self.lines[frame % DELAY] = [
            input[0] + a + b + c + d, input[1] + a - b + c - d,
            input[0] + a + b - c - d, input[1] + a - b - c + d,
        ];
        let [a, b, c, d] = self.damping;
        [a + c, b + d]
    }
}

/// 全体の音色と音量を整える最終段。
#[derive(Clone, Copy, Default)]
struct Master {
    rumble: [f32; 2],
    low: [f32; 2],
    warmth: [f32; 2],
    high: [f32; 2],
    presence: [[f32; 2]; 2],
    level: f32,
}

impl Master {
    // 3.2kHz を中心に 3.2dB 下げて、耳に痛い帯域を抑える（双二次フィルター、Q 0.8）。
    const PRESENCE: [f32; 5] = [0.927862, -1.399396, 0.603968, -1.399396, 0.531830];

    fn process(&mut self, frame: usize, mut sound: [f32; 2]) -> [f32; 2] {
        for (side, value) in sound.iter_mut().enumerate() {
            // 聴こえない超低音（約 25Hz 以下）は、音量の余裕を減らすだけなので除く。
            self.rumble[side] += (*value - self.rumble[side]) * 0.00327;
            let input = *value - self.rumble[side];
            self.low[side] += (input - self.low[side]) * 0.0170; // 約 130Hz
            let low = self.low[side];
            // 低音に倍音を足し、小さなスピーカーでも太く聴こえるようにする。
            let bent = low * low.abs() / (0.15 + low.abs());
            self.warmth[side] += (bent - self.warmth[side]) * 0.0633; // 約 500Hz
            self.high[side] += (input - self.high[side]) * 0.544; // 約 6kHz
            let shaped = input + low * LOW_BOOST + self.warmth[side] * WARMTH + (input - self.high[side]) * AIR;

            let [b0, b1, b2, a1, a2] = Self::PRESENCE;
            let state = &mut self.presence[side];
            let output = b0 * shaped + state[0];
            state[0] = b1 * shaped - a1 * output + state[1];
            state[1] = b2 * shaped - a2 * output;
            *value = output;
        }
        // 音量の大きいところだけをなだらかに抑え、全体をまとめる。
        let level = sound[0].abs().max(sound[1].abs());
        let speed = if level > self.level { 0.004 } else { 0.00012 }; // 約 5ms、170ms
        self.level += (level - self.level) * speed;
        let gain = MAKEUP * KNEE / (KNEE + (self.level - THRESHOLD).max(0.0));
        if frame.is_multiple_of(CONTROL_STEP) {
            self.settle();
        }
        sound.map(|value| value * gain)
    }

    fn settle(&mut self) {
        for side in 0..2 {
            for state in [&mut self.rumble, &mut self.low, &mut self.warmth, &mut self.high] {
                state[side] = audible(state[side]);
            }
            self.presence[side] = self.presence[side].map(audible);
        }
        self.level = audible(self.level);
    }
}

const LOW_BOOST: f32 = 0.50;
const WARMTH: f32 = 0.35;
const AIR: f32 = 1.0;
const THRESHOLD: f32 = 0.80;
const KNEE: f32 = 1.8;
const MAKEUP: f32 = 0.90;

fn silence<T: Copy + Default>(length: usize) -> Option<Vec<T>> {
    let mut buffer = Vec::new();
    buffer.try_reserve_exact(length).ok()?;
    buffer.resize(length, T::default());
    Some(buffer)
}

/// 聴こえない音を打ち切り、極小の浮動小数点がフィードバックし続けないようにする。
fn audible(value: f32) -> f32 {
    if value.abs() >= 1e-8 { value } else { 0.0 }
}

/// 整数でない位置の遅延を、前後の音から線形補間する。
fn read_between(delay: f32, read: impl Fn(usize) -> f32) -> f32 {
    let whole = delay as usize;
    let near = read(whole);
    near + (read(whole + 1) - near) * (delay - whole as f32)
}

/// 重ねて鳴らすと心地よい音色に、控えめなコーラスを足す量。
fn ensemble(program: u8) -> f32 {
    match program {
        4 | 5 => 0.55,             // エレクトリックピアノ
        16..=20 => 0.30,           // オルガン
        24..=28 => 0.40,           // ギター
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
    filtered: f32,
    velocity: f32,
    reverb_scale: f32,
    ensemble: f32,
    pitch: f32,
    last_tuning: f32,
    step: f32,
    channel: u8,
    key: u8,
    held: bool,
}

#[derive(Clone, Copy)]
struct Release {
    left: u32,
    factor: f32,
}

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
    fn new(index: usize, region: &Region, serial: usize, channel: u8, key: u8, velocity: u8, reverb_scale: f32, ensemble: f32) -> Self {
        let pitch_key = if region.fixed_key <= 127 { region.fixed_key } else { key };
        let velocity = if region.fixed_velocity <= 127 { region.fixed_velocity } else { velocity };
        Self {
            region: index, serial, phase: 0, age: 0, released: None, level: 0.0, filtered: 0.0,
            velocity: f32::from(velocity) / 127.0, reverb_scale, ensemble,
            pitch: f32::from(region.pitch) + f32::from(pitch_key) * f32::from(region.scale),
            last_tuning: f32::INFINITY, step: 0.0,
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

    fn mix(&mut self, bank: &Bank, region: &Region, channel: &Channel, lfo: f32, drum_room: f32, output: &mut [Mix]) -> bool {
        let sample = bank.sample(region.sample);
        let pcm = &bank.pcm[sample.offset..sample.offset + sample.count];
        let looping = region.mode == 1 || (region.mode == 3 && self.released.is_none());
        let loop_start = u64::from(region.loop_start) << PHASE_BITS;
        let loop_end = u64::from(region.loop_end) << PHASE_BITS;
        let loop_length = loop_end.saturating_sub(loop_start);

        if self.last_tuning != channel.tuning {
            self.last_tuning = channel.tuning;
            self.step = pitch_ratio(self.pitch + channel.tuning) * ONE as f32;
        }
        let vibrato = lfo * (f32::from(region.modulation) + f32::from(region.vibrato)
            + 50.0 * channel.modulation + 25.0 * channel.pressure);
        let ratio = if vibrato.abs() <= 120.0 {
            let exponent = vibrato * (core::f32::consts::LN_2 / 1200.0);
            1.0 + exponent + 0.5 * exponent * exponent
        } else {
            pitch_ratio(vibrato)
        };
        let step = (self.step * ratio).max(1.0) as u64;
        let filter = region.filter * (0.70 + 0.30 * self.velocity);
        let gain = self.velocity * self.velocity * channel.volume * channel.expression * region.gain;
        let pan = (channel.pan + region.pan).clamp(-1.0, 1.0);
        let left_gain = gain * (1.0 - pan).min(1.0);
        let right_gain = gain * (1.0 + pan).min(1.0);
        let reverb = (region.reverb + channel.reverb).min(1.0) * self.reverb_scale;
        let chorus = (region.chorus + channel.chorus + self.ensemble).min(1.0);
        let room_send = if self.channel == 9 {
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
        let attack = 1.0 / region.attack as f32;
        let decay = (region.sustain - 1.0) / region.decay as f32;

        for mix in output {
            if let Some(release) = &mut self.released {
                if release.left == 0 || self.level == 0.0 {
                    return false;
                }
                self.level *= release.factor;
                release.left -= 1;
            } else {
                self.age = self.age.saturating_add(1);
                if self.age <= region.delay {
                    continue;
                }
                let age = self.age - region.delay;
                self.level = if age <= region.attack {
                    age as f32 * attack
                } else {
                    let elapsed = (age - region.attack).saturating_sub(region.hold).min(region.decay);
                    1.0 + decay * elapsed as f32
                };
            }

            if looping && self.phase >= loop_end {
                self.phase -= loop_length;
                if self.phase >= loop_end {
                    self.phase = loop_start + (self.phase - loop_start) % loop_length;
                }
            }
            let index = (self.phase >> PHASE_BITS) as usize;
            let Some(&point) = pcm.get(index) else { return false };
            let next = if looping && index + 1 == region.loop_end as usize { region.loop_start as usize } else { index + 1 };
            let a = f32::from(point);
            let b = f32::from(pcm.get(next).copied().unwrap_or(0));
            let part = (self.phase & (ONE - 1)) as u32 as f32 * (1.0 / ONE as f32);
            self.phase += step;
            let input = (a + (b - a) * part) * (1.0 / 32768.0);
            self.filtered += (input - self.filtered) * filter;
            let value = self.filtered * self.level;
            let left = value * left_gain;
            let right = value * right_gain;
            mix.dry[0] += left;
            mix.dry[1] += right;
            mix.reverb[0] += left * reverb;
            mix.reverb[1] += right * reverb;
            mix.chorus[0] += left * chorus;
            mix.chorus[1] += right * chorus;
            if room_send > 0.0 {
                mix.drum_room[0] += left * room_send;
                mix.drum_room[1] += right * room_send;
            }
        }
        true
    }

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

fn triangle(frame: usize, period: usize) -> f32 {
    1.0 - 4.0 * ((frame % period) as f32 / period as f32 - 0.5).abs()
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
}
