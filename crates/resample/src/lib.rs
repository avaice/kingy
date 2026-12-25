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

impl Default for Resampler {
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
