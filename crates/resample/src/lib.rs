// 48kHz の音を 44.1kHz に直す。
// 44.1kHz の1サンプルは、48kHz の 160/147 サンプルにあたる。元のサンプルの間の値は、前後あわせて TAPS 個に
// 重みをつけて足して求める。重みは、間の位置（147 通り）ごとに表にしておく
#![cfg_attr(not(test), no_std)]

const PHASES: usize = 147; // 元のサンプルの間を、いくつに分けるか
const STEP: usize = 160;   // 1サンプル出すごとに進む量（PHASES で元の1サンプル）
pub const TAPS: usize = 32; // 1サンプル出すのに使う、元のサンプルの数
const SHIFT: u32 = 14;     // 重みの 1.0 は 1 << SHIFT
const CUTOFF: f64 = 0.86;  // 残す高さの上限（元の音に入る最も高い音 = 24kHz に対する割合）
const PI: f64 = core::f64::consts::PI;
const FRAME: usize = 4;    // 1サンプルは 16bit × 左右 = 4byte

// 輪っか状のバッファ（48kHz・16bit・ステレオ）を端から順に読んで、44.1kHz のサンプルを出す
#[derive(Clone, Copy)]
pub struct Resampler {
    at: usize,    // 次のサンプルに使う、最初の元のサンプルの番号
    phase: usize, // 間の位置
}

impl Resampler {
    pub const fn new() -> Self {
        Resampler { at: 0, phase: 0 }
    }

    // まだ使う最初の位置（source の先頭からの byte 数）。ここより前は、もう読まない
    pub fn position(&self) -> usize {
        self.at * FRAME
    }

    // 次のサンプル（左, 右）
    pub fn next(&mut self, source: &[u8]) -> [i16; 2] {
        let frames = source.len() / FRAME;
        let mut sum = [1i32 << (SHIFT - 1); 2]; // 四捨五入のぶん
        let mut at = self.at;
        for &weight in &WEIGHTS[self.phase] {
            let frame = &source[at * FRAME..][..FRAME];
            sum[0] += i16::from_le_bytes([frame[0], frame[1]]) as i32 * weight as i32;
            sum[1] += i16::from_le_bytes([frame[2], frame[3]]) as i32 * weight as i32;
            at += 1;
            if at == frames {
                at = 0;
            }
        }
        self.phase += STEP;
        self.at = (self.at + self.phase / PHASES) % frames;
        self.phase %= PHASES;
        sum.map(|sum| (sum >> SHIFT).clamp(i16::MIN as i32, i16::MAX as i32) as i16)
    }
}

impl Resampler {
    // count サンプル出したのと同じだけ進む（frames は元のバッファのサンプルの数）
    fn skip(&mut self, count: usize, frames: usize) {
        self.at = (self.at + self.before(count)) % frames;
        self.phase = (self.phase + STEP * count) % PHASES;
    }

    // これから count サンプル出すまでに進む、元のサンプルの数
    fn before(&self, count: usize) -> usize {
        (self.phase + STEP * count) / PHASES
    }
}

impl Default for Resampler {
    fn default() -> Self {
        Self::new()
    }
}

// 元のバッファ source を、機器が鳴らす輪っか状のバッファ ring（44.1kHz・4ch）に直して書く。
// 割り込みが遅れても音が途切れないように、AHEAD サンプル先まで書いておく。書いたあとで元の音や音量が変わったら、
// まだ鳴っていないうちに書き直すので、音が遅れることはない
#[derive(Clone, Copy)]
pub struct Player {
    start: Resampler, // 鳴っている位置の、元のバッファでの位置
    played: usize,    // 鳴っている位置（ring の中の番号）
    queued: usize,    // そこから先の、もう書いたサンプルの数
    gain: i32,
}

pub const AHEAD: usize = 44_100 / 5; // 200ms

impl Player {
    pub const fn new() -> Player {
        Player { start: Resampler::new(), played: 0, queued: 0, gain: 0 }
    }

    // 鳴らし終えた所を無音に戻し、続きを書く。played は鳴っている位置、gain は音量（65536 = そのまま）、
    // seen は source と同じ大きさで、書いたときの元の音を覚えておく所。元のバッファの、どこまで鳴らし終えたか（byte）を返す
    pub fn update(&mut self, played: usize, gain: i32, source: &[u8], seen: &mut [u8], ring: &mut [[i16; 4]]) -> usize {
        let frames = source.len() / FRAME;
        let passed = (played + ring.len() - self.played) % ring.len();
        for i in 0..passed {
            ring[(self.played + i) % ring.len()] = [0; 4];
        }
        self.played = played;
        self.start.skip(passed, frames);
        self.queued = self.queued.saturating_sub(passed);

        let changed = self.changed(source, seen);
        let changed = if core::mem::replace(&mut self.gain, gain) != gain { 0..self.queued } else { changed };
        self.write(changed.start..changed.end.min(self.queued), source, ring);
        self.write(self.queued..AHEAD, source, ring);
        self.queued = self.queued.max(AHEAD);
        self.start.position()
    }

    // 元の音が、前に見たときから変わった所に当たるサンプル（鳴っている位置から数える）
    fn changed(&self, source: &[u8], seen: &mut [u8]) -> core::ops::Range<usize> {
        let (source, _) = source.as_chunks::<FRAME>();
        let (seen, _) = seen.as_chunks_mut::<FRAME>();
        let count = self.start.before(AHEAD) + TAPS;
        let place = |i: usize| if self.start.at + i < source.len() { self.start.at + i } else { self.start.at + i - source.len() };
        let differs = |seen: &[[u8; FRAME]], i: usize| u32::from_ne_bytes(source[place(i)]) != u32::from_ne_bytes(seen[place(i)]);
        let Some(first) = (0..count).find(|&i| differs(seen, i)) else {
            return 0..0;
        };
        let last = (first..count).rev().find(|&i| differs(seen, i)).unwrap_or(first);
        for i in first..=last {
            seen[place(i)] = source[place(i)];
        }
        // 1サンプルは、元の TAPS 個から作る。端数のぶん、前後に1つずつ広げる
        let start = (first.saturating_sub(TAPS) * PHASES / STEP).saturating_sub(1);
        start..(last + 1) * PHASES / STEP + 2
    }

    fn write(&self, range: core::ops::Range<usize>, source: &[u8], ring: &mut [[i16; 4]]) {
        let mut from = self.start;
        from.skip(range.start, source.len() / FRAME);
        for i in range {
            let [left, right] = from.next(source).map(|sample| (sample as i64 * self.gain as i64 >> 16) as i16);
            ring[(self.played + i) % ring.len()] = [left, right, left, right];
        }
    }
}

impl Default for Player {
    fn default() -> Self {
        Self::new()
    }
}

static WEIGHTS: [[i16; TAPS]; PHASES] = {
    let mut table = [[0; TAPS]; PHASES];
    let mut phase = 0;
    while phase < PHASES {
        table[phase] = weights(phase);
        phase += 1;
    }
    table
};

// 間の位置 phase での重み。sinc に Blackman 窓をかけて、足すと 1.0 になるようにする
const fn weights(phase: usize) -> [i16; TAPS] {
    let mut exact = [0.0; TAPS];
    let mut sum = 0.0;
    let mut i = 0;
    while i < TAPS {
        let x = i as f64 - (TAPS / 2 - 1) as f64 - phase as f64 / PHASES as f64; // 求める位置からの距離（-16〜16）
        let angle = PI * x / (TAPS / 2) as f64;
        let window = 0.42 + 0.5 * cos(angle) + 0.08 * cos(2.0 * angle);
        let sinc = if x == 0.0 { 1.0 } else { sin(PI * CUTOFF * x) / (PI * CUTOFF * x) };
        exact[i] = sinc * window;
        sum += exact[i];
        i += 1;
    }
    let mut result = [0; TAPS];
    let mut left = 1 << SHIFT;
    i = 0;
    while i < TAPS {
        let value = exact[i] / sum * (1 << SHIFT) as f64;
        result[i] = (if value < 0.0 { value - 0.5 } else { value + 0.5 }) as i16;
        left -= result[i] as i32;
        i += 1;
    }
    result[TAPS / 2 - 1] += left as i16; // 丸めた誤差は、真ん中の重みで合わせる
    result
}

const fn cos(x: f64) -> f64 {
    sin(x + PI / 2.0)
}

const fn sin(x: f64) -> f64 {
    let turns = x / (2.0 * PI);
    let nearest = (if turns < 0.0 { turns - 0.5 } else { turns + 0.5 }) as i64;
    let x = x - nearest as f64 * 2.0 * PI; // -π〜π
    let (mut term, mut sum) = (x, x);
    let mut n = 1;
    while n < 14 {
        term = -term * x * x / ((2 * n) * (2 * n + 1)) as f64;
        sum += term;
        n += 1;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    // hz の音を 44.1kHz に直して、元の波を 44.1kHz で直接作ったものとの差を、音の大きさに対する dB で返す
    fn error(hz: f64) -> f64 {
        let frames = 48_000;
        let wave = |t: f64| (2.0 * PI * hz * t).sin() * 16000.0;
        let source: Vec<u8> = (0..frames).flat_map(|i| {
            let value = wave(i as f64 / 48_000.0) as i16;
            [value.to_le_bytes(), (-value).to_le_bytes()].concat()
        }).collect();
        let mut resampler = Resampler::new();
        let delay = (TAPS / 2 - 1) as f64 / 48_000.0;
        let (mut noise, mut signal) = (0.0, 0.0);
        for n in 0..40_000 {
            let [left, right] = resampler.next(&source);
            let expected = wave(n as f64 / 44_100.0 + delay);
            noise += (left as f64 - expected).powi(2);
            signal += expected.powi(2);
            assert!((left as i32 + right as i32).abs() <= 1);
        }
        10.0 * (noise / signal).log10()
    }

    #[test]
    fn keeps_audible_tones() {
        for (hz, limit) in [(100.0, -65.0), (1000.0, -65.0), (5000.0, -60.0), (10_000.0, -55.0), (15_000.0, -40.0)] {
            let error = error(hz);
            assert!(error < limit, "{hz}Hz: {error:.1}dB");
        }
    }

    #[test]
    fn consumes_160_frames_for_147() {
        let source = vec![0; 1000 * FRAME];
        let mut resampler = Resampler::new();
        (0..147).for_each(|_| _ = resampler.next(&source));
        assert_eq!(resampler.position(), 160 * FRAME);
        (0..147 * 6).for_each(|_| _ = resampler.next(&source)); // 端まで来たら先頭に戻る
        assert_eq!(resampler.position(), 120 * FRAME);
    }

    // カーネルのように元のバッファを書き換えながら進めても、鳴る音は、はじめから全部そろっていたときと同じになる
    #[test]
    fn plays_what_changed_after_it_was_written() {
        const SIZE: usize = 32 * 1024; // カーネルのバッファと同じ、0.68秒ぶん
        const RING: usize = 16384;
        const UNIT: i32 = 1 << 16;
        let sound = |n: usize| ((n * 7919 + n / 3 * 104_729) % 20_011) as i16 - 10_005;
        let mut source = vec![0u8; SIZE * FRAME];
        let mut seen = source.clone();
        let mut ring = vec![[0i16; 4]; RING];
        let mut player = Player::new();
        let mut heard: Vec<(i16, i32)> = vec![]; // 鳴ったサンプルと、そのときの音量
        let mut all = vec![0i16; 400_000]; // 元の音の全部（鳴らなかった所は 0）
        let (mut freed, mut end) = (0, 0); // カーネルが空けた所と、書いた所の終わり
        for turn in 0..1500 {
            // 遅れなし・少し遅れる・フェードなどで 190ms 止まる、の順に混ぜる
            let passed = match turn % 50 { 49 => 190 * 44, 20 => 12 * 44, _ => 44 };
            for i in heard.len()..heard.len() + passed {
                heard.push((ring[i % RING][0], player.gain));
            }
            let gain = if turn / 400 % 2 == 0 { UNIT } else { UNIT / 4 };
            let position = player.update(heard.len() % RING, gain, &source, &mut seen, &mut ring) / FRAME;
            let step = (position + SIZE - freed % SIZE) % SIZE;
            for i in freed..freed + step {
                source[i % SIZE * FRAME..][..FRAME].fill(0);
            }
            freed += step;
            end = end.max(freed + 960); // 途切れたら 20ms 先から
            if turn % 300 == 299 { // 止める
                for i in freed..end {
                    source[i % SIZE * FRAME..][..FRAME].fill(0);
                    all[i] = 0;
                }
                end = freed + 960;
            }
            // 少しずつ書くとき（ゲーム）と、たくさん溜めるとき（音楽）
            let room = if turn / 200 % 2 == 0 { 1500 } else { 25_000 };
            while turn % 10 == 0 && end < freed + room {
                let value = sound(end);
                source[end % SIZE * FRAME..][..FRAME].copy_from_slice(&[value.to_le_bytes(), value.to_le_bytes()].concat());
                all[end] = value;
                end += 1;
            }
        }
        let all: Vec<u8> = all.iter().flat_map(|value| [value.to_le_bytes(), value.to_le_bytes()].concat()).collect();
        let mut direct = Resampler::new();
        let mut late = 0;
        for (n, &(sample, gain)) in heard.iter().enumerate() {
            let expected = direct.next(&all)[0] as i64 * gain as i64 >> 16;
            // 音を止めたときは、次に書き直すまでの 1ms あまりだけ、前の音が鳴る（3回）
            if sample as i64 != expected {
                late += 1;
                assert!(late < 200, "{n}: {sample} {expected}");
            }
        }
        assert!(heard.iter().filter(|(sample, _)| *sample != 0).count() > heard.len() / 3);
    }

    #[test]
    fn does_not_overflow() {
        let source: Vec<u8> = (0..1000).flat_map(|i| {
            let value = if i / 3 % 2 == 0 { i16::MAX } else { i16::MIN };
            [value.to_le_bytes(), value.to_le_bytes()].concat()
        }).collect();
        let mut resampler = Resampler::new();
        (0..2000).for_each(|_| _ = resampler.next(&source));
        for weights in &WEIGHTS {
            let largest: i64 = weights.iter().map(|&weight| (weight as i64).abs() * 32768).sum();
            assert!(largest < i32::MAX as i64);
            assert_eq!(weights.iter().map(|&weight| weight as i32).sum::<i32>(), 1 << SHIFT);
        }
    }
}
