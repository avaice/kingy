use alloc::vec::Vec;

use crate::AUDIO_RATE;

/// まとめて計算する長さ。遅延の長さはどれもこれより長いので、1つのブロックの中で書いた音は読まない。
pub(crate) const BLOCK: usize = 32;
pub(crate) type Line = [f32; BLOCK];
pub(crate) type Stereo = [Line; 2];

const DELAY: usize = 4096;
const CHORUS: usize = 2048;
const DIFFUSER: usize = 512;
const REVERB_LEVEL: f32 = 0.33;
const CHORUS_LEVEL: f32 = 0.52;
// 聴こえない大きさの一定の値。残響の中の値が極小の浮動小数点になって遅くなるのを防ぐ。
const FLOOR: f32 = 1e-9;

pub(crate) struct Mix {
    pub(crate) dry: Stereo,
    pub(crate) reverb: Stereo,
    pub(crate) chorus: Stereo,
    pub(crate) drum_room: Stereo,
}

impl Mix {
    pub(crate) const SILENT: Self = {
        let silent = [[0.0; BLOCK]; 2];
        Self { dry: silent, reverb: silent, chorus: silent, drum_room: silent }
    };
}

pub(crate) struct Effects {
    chorus: Ring<2>,
    reverb: Reverb,
    drum_room: DrumRoom,
    master: Master,
}

impl Effects {
    pub(crate) fn new() -> Option<Self> {
        Some(Self {
            chorus: Ring::new(CHORUS)?, reverb: Reverb::new()?, drum_room: DrumRoom::new()?, master: Master::default(),
        })
    }

    pub(crate) fn reset(&mut self) {
        self.chorus.0.fill([0.0; 2]);
        self.reverb.reset();
        self.drum_room.reset();
        self.master = Master::default();
    }

    pub(crate) fn restore(&mut self, source: &Self) {
        self.chorus.0.copy_from_slice(&source.chorus.0);
        self.reverb.restore(&source.reverb);
        self.drum_room.restore(&source.drum_room);
        self.master = source.master;
    }

    /// `frame` から `size` フレーム分に効果をかけ、`mix.dry` に仕上がった音を入れる。
    pub(crate) fn process(&mut self, frame: usize, size: usize, mix: &mut Mix, drum_room: bool) {
        let sway = Sway::new(frame);
        self.chorus.write(frame, size, &mix.chorus);
        let [left, right] = &mut mix.dry;
        // 逆向きに揺れる2つの音を左右で組み替え、音程を保ったまま厚みと広がりを出す。
        self.chorus.tap(frame, size, sway.delay(740.0, 62.0), 0, CHORUS_LEVEL, left);
        self.chorus.tap(frame, size, sway.delay(1130.0, -58.0), 1, CHORUS_LEVEL, left);
        self.chorus.tap(frame, size, sway.delay(970.0, -74.0), 1, CHORUS_LEVEL, right);
        self.chorus.tap(frame, size, sway.delay(1390.0, 66.0), 0, CHORUS_LEVEL, right);
        self.reverb.process(frame, size, &sway, &mix.reverb, &mut mix.dry);
        if drum_room {
            self.drum_room.process(frame, size, &mix.drum_room, &mut mix.dry);
        }
        self.master.process(size, &mut mix.dry);
    }
}

/// 2秒周期でゆっくり揺れる遅延。
struct Sway {
    phase: f32,
    slope: f32,
}

impl Sway {
    fn new(frame: usize) -> Self {
        const PERIOD: usize = 2 * AUDIO_RATE;
        let rising = frame % PERIOD < PERIOD / 2;
        let slope = 4.0 / PERIOD as f32;
        Self { phase: triangle(frame, PERIOD), slope: if rising { slope } else { -slope } }
    }

    /// 遅延の長さと1フレームあたりの変化を、下位16ビットを小数とする固定小数点で返す。
    fn delay(&self, length: f32, depth: f32) -> (u32, i32) {
        (((length + depth * self.phase) * 65536.0) as i32 as u32, (depth * self.slope * 65536.0) as i32)
    }
}

/// 長さが2のべき乗の、過去の音の置き場。
struct Ring<const CHANNELS: usize>(Vec<[f32; CHANNELS]>);

impl<const CHANNELS: usize> Ring<CHANNELS> {
    fn new(length: usize) -> Option<Self> {
        let mut buffer = Vec::new();
        buffer.try_reserve_exact(length).ok()?;
        buffer.resize(length, [0.0; CHANNELS]);
        Some(Self(buffer))
    }

    fn write(&mut self, frame: usize, size: usize, input: &[Line; CHANNELS]) {
        let start = frame % self.0.len();
        for (offset, slot) in self.0[start..start + size].iter_mut().enumerate() {
            *slot = core::array::from_fn(|channel| input[channel][offset]);
        }
    }

    fn read(&self, frame: usize, delay: usize) -> [Line; CHANNELS] {
        let mask = self.0.len() - 1;
        let mut output = [[0.0; BLOCK]; CHANNELS];
        for offset in 0..BLOCK {
            let past = &self.0[frame.wrapping_add(offset).wrapping_sub(delay) & mask];
            for channel in 0..CHANNELS {
                output[channel][offset] = past[channel];
            }
        }
        output
    }

    /// 整数でない位置の音を前後から補間し、`level` 倍して足す。
    fn tap(&self, frame: usize, size: usize, (delay, slope): (u32, i32), channel: usize, level: f32, output: &mut Line) {
        let mask = self.0.len() - 1;
        let mut position = ((frame & mask) as u32).wrapping_shl(16).wrapping_sub(delay);
        let step = 65536u32.wrapping_sub(slope as u32);
        for output in &mut output[..size] {
            let index = (position >> 16) as usize;
            let past = self.0[index & mask][channel];
            let next = self.0[(index + 1) & mask][channel];
            let part = (position & 0xffff) as i32 as f32 * (1.0 / 65536.0);
            *output += (past + (next - past) * part) * level;
            position = position.wrapping_add(step);
        }
    }
}

/// 反射を細かく散らしてから、4本の遅延を互いに混ぜて響かせる残響。
struct Reverb {
    diffusers: [Ring<2>; 2],
    lines: Ring<4>,
    damping: [f32; 4],
    low: [f32; 2],
}

impl Reverb {
    const DIFFUSION: [[usize; 2]; 2] = [[211, 241], [347, 379]];
    const LENGTHS: [usize; 4] = [1433, 1777, 2137, 2539];
    // 1.4 秒で 60dB 下がる速さの半分ずつを、4本に分けて戻す。
    const DECAY: [f32; 4] = [0.4315, 0.4165, 0.4015, 0.385];

    fn new() -> Option<Self> {
        Some(Self {
            diffusers: [Ring::new(DIFFUSER)?, Ring::new(DIFFUSER)?], lines: Ring::new(DELAY)?,
            damping: [0.0; 4], low: [0.0; 2],
        })
    }

    fn reset(&mut self) {
        for diffuser in &mut self.diffusers {
            diffuser.0.fill([0.0; 2]);
        }
        self.lines.0.fill([0.0; 4]);
        self.damping = [0.0; 4];
        self.low = [0.0; 2];
    }

    fn restore(&mut self, source: &Self) {
        for (diffuser, source) in self.diffusers.iter_mut().zip(&source.diffusers) {
            diffuser.0.copy_from_slice(&source.0);
        }
        self.lines.0.copy_from_slice(&source.lines.0);
        self.damping = source.damping;
        self.low = source.low;
    }

    fn process(&mut self, frame: usize, size: usize, sway: &Sway, send: &Stereo, output: &mut Stereo) {
        let mut input = *send;
        for (input, low) in input.iter_mut().zip(&mut self.low) {
            // 低音は響かせず、輪郭を保つ（約 180Hz）。
            for value in &mut input[..size] {
                *low += (*value - *low) * 0.0233;
                *value += FLOOR - *low;
            }
            *low = audible(*low);
        }
        for (diffuser, delays) in self.diffusers.iter_mut().zip(Self::DIFFUSION) {
            let mut diffused = [[0.0; BLOCK]; 2];
            for side in 0..2 {
                let past = diffuser.read(frame, delays[side])[side];
                for offset in 0..BLOCK {
                    diffused[side][offset] = input[side][offset] + past[offset] * 0.6;
                    input[side][offset] = past[offset] - diffused[side][offset] * 0.6;
                }
            }
            diffuser.write(frame, size, &diffused);
        }

        // 長い2本をわずかに揺らし、特定の音程だけが鳴り残らないようにする。
        let mut past = [[0.0; BLOCK]; 4];
        for (line, past) in past.iter_mut().enumerate() {
            let depth = [0.0, 0.0, 9.0, -11.0][line];
            self.lines.tap(frame, size, sway.delay(Self::LENGTHS[line] as f32, depth), line, 1.0, past);
        }
        for (past, damping) in past.iter_mut().zip(&mut self.damping) {
            for value in &mut past[..size] {
                *damping += (*value - *damping) * 0.45;
                *value = *damping;
            }
        }
        for offset in 0..BLOCK {
            output[0][offset] += (past[0][offset] + past[2][offset]) * REVERB_LEVEL;
            output[1][offset] += (past[1][offset] + past[3][offset]) * REVERB_LEVEL;
        }
        let mut lines = [[0.0; BLOCK]; 4];
        for offset in 0..BLOCK {
            let [a, b, c, d] = core::array::from_fn(|line| past[line][offset] * Self::DECAY[line]);
            let (sum, difference, across, back) = (a + b, a - b, c + d, c - d);
            lines[0][offset] = input[0][offset] + sum + across;
            lines[1][offset] = input[1][offset] + difference + back;
            lines[2][offset] = input[0][offset] + sum - across;
            lines[3][offset] = input[1][offset] + difference - back;
        }
        self.lines.write(frame, size, &lines);
    }
}

struct DrumRoom {
    delay: Ring<2>,
    damping: [f32; 2],
}

impl DrumRoom {
    fn new() -> Option<Self> {
        Some(Self { delay: Ring::new(DELAY)?, damping: [0.0; 2] })
    }

    fn reset(&mut self) {
        self.delay.0.fill([0.0; 2]);
        self.damping = [0.0; 2];
    }

    fn restore(&mut self, source: &Self) {
        self.delay.0.copy_from_slice(&source.delay.0);
        self.damping = source.damping;
    }

    fn process(&mut self, frame: usize, size: usize, send: &Stereo, output: &mut Stereo) {
        let [near, cross, far, late] = [487, 839, 1499, 2237].map(|delay| self.delay.read(frame, delay));
        let mut tail = [[0.0; BLOCK]; 2];
        for side in 0..2 {
            let damping = &mut self.damping[side];
            for offset in 0..size {
                let late = far[side][offset] * 0.65 + late[1 - side][offset] * 0.35;
                *damping += (late - *damping) * 0.28;
                tail[side][offset] = *damping;
            }
        }
        let mut input = [[0.0; BLOCK]; 2];
        for side in 0..2 {
            for offset in 0..BLOCK {
                output[side][offset] +=
                    0.56 * near[side][offset] + 0.29 * cross[1 - side][offset] + 0.61 * tail[side][offset];
                input[side][offset] = send[side][offset] + 0.54 * tail[1 - side][offset] + FLOOR;
            }
        }
        self.delay.write(frame, size, &input);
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
    gain: f32,
}

impl Master {
    // 3.2kHz を中心に 3.2dB 下げて、耳に痛い帯域を抑える（双二次フィルター、Q 0.8）。
    const PRESENCE: [f32; 5] = [0.927862, -1.399396, 0.603968, -1.399396, 0.531830];
    const LOW_BOOST: f32 = 0.50;
    const WARMTH: f32 = 0.35;
    const AIR: f32 = 1.0;
    const THRESHOLD: f32 = 0.80;
    const KNEE: f32 = 1.8;
    const MAKEUP: f32 = 0.90;

    fn process(&mut self, size: usize, sound: &mut Stereo) {
        for (side, sound) in sound.iter_mut().enumerate() {
            // 聴こえない超低音（約 25Hz 以下）は、音量の余裕を減らすだけなので除く。
            let (mut rumble, mut low) = (self.rumble[side], self.low[side]);
            let mut lows = [0.0; BLOCK];
            for (value, output) in sound[..size].iter_mut().zip(&mut lows) {
                rumble += (*value - rumble) * 0.00327;
                *value -= rumble;
                low += (*value - low) * 0.0170; // 約 130Hz
                *output = low;
            }
            // 低音に倍音を足し、小さなスピーカーでも太く聴こえるようにする。
            let mut bent = [0.0; BLOCK];
            for (bent, low) in bent.iter_mut().zip(&lows) {
                *bent = low * low.abs() / (0.15 + low.abs());
            }
            let (mut warmth, mut high) = (self.warmth[side], self.high[side]);
            let [b0, b1, b2, a1, a2] = Self::PRESENCE;
            let [mut first, mut second] = self.presence[side];
            for offset in 0..size {
                let input = sound[offset];
                warmth += (bent[offset] - warmth) * 0.0633; // 約 500Hz
                high += (input - high) * 0.544; // 約 6kHz
                let shaped = input + lows[offset] * Self::LOW_BOOST + warmth * Self::WARMTH + (input - high) * Self::AIR;
                let output = b0 * shaped + first;
                first = b1 * shaped - a1 * output + second;
                second = b2 * shaped - a2 * output;
                sound[offset] = output;
            }
            self.rumble[side] = audible(rumble);
            self.low[side] = audible(low);
            self.warmth[side] = audible(warmth);
            self.high[side] = audible(high);
            self.presence[side] = [audible(first), audible(second)];
        }
        // 音量の大きいところだけをなだらかに抑え、全体をまとめる。
        let [left, right] = sound;
        let mut level = self.level;
        for (left, right) in left[..size].iter().zip(&right[..size]) {
            let peak = left.abs().max(right.abs());
            let speed = if peak > level { 0.004 } else { 0.00012 }; // 約 5ms、170ms
            level += (peak - level) * speed;
        }
        self.level = audible(level);
        let gain = Self::MAKEUP * Self::KNEE / (Self::KNEE + (self.level - Self::THRESHOLD).max(0.0));
        let ramp = ramp(if self.gain == 0.0 { gain } else { self.gain }, gain, size);
        self.gain = gain;
        for side in [left, right] {
            for (value, gain) in side.iter_mut().zip(&ramp) {
                *value *= gain;
            }
        }
    }
}

/// `from` の次から `size` フレームかけて `to` に着く直線。
pub(crate) fn ramp(from: f32, to: f32, size: usize) -> Line {
    const STEPS: Line = {
        let mut steps = [0.0; BLOCK];
        let mut index = 0;
        while index < BLOCK {
            steps[index] = (index + 1) as f32;
            index += 1;
        }
        steps
    };
    let step = (to - from) / size as f32;
    let mut line = STEPS;
    for value in &mut line {
        *value = from + *value * step;
    }
    line
}

/// 聴こえない音を打ち切り、極小の浮動小数点がフィードバックし続けないようにする。
pub(crate) fn audible(value: f32) -> f32 {
    if value.abs() >= 1e-8 { value } else { 0.0 }
}

pub(crate) fn triangle(frame: usize, period: usize) -> f32 {
    1.0 - 4.0 * ((frame % period) as f32 / period as f32 - 0.5).abs()
}
