//! 48kHz への変換。前後のサンプルに窓付きの sinc を掛けて足す
use crate::RATE;
use alloc::vec::Vec;
use core::f64::consts::PI;
use core::ops::Range;

pub const TAPS: usize = 32;
const MAX_PHASES: usize = 1024;

pub struct Resampler {
    rate: usize,
    phases: usize,
    filter: Vec<[f32; TAPS]>, // [サンプルの間の位置][前後のサンプル]
}

impl Resampler {
    pub fn new(rate: usize) -> Self {
        let gcd = |mut a: usize, mut b: usize| {
            while b != 0 {
                (a, b) = (b, a % b);
            }
            a
        };
        let phases = (RATE / gcd(RATE, rate)).min(MAX_PHASES);
        // 下げるときは、48kHz で表せない高い音を落とす
        let cutoff = (RATE as f64 / rate as f64).min(1.0);
        let filter = (0..phases)
            .map(|phase| {
                let mut taps = [0.0; TAPS];
                let mut sum = 0.0;
                for (i, tap) in taps.iter_mut().enumerate() {
                    let x = i as f64 - (TAPS / 2 - 1) as f64 - phase as f64 / phases as f64;
                    let sinc = if x == 0.0 { 1.0 } else { libm::sin(PI * x * cutoff) / (PI * x * cutoff) };
                    let edge = 2.0 * x / TAPS as f64;
                    *tap = sinc * bessel(8.0 * libm::sqrt((1.0 - edge * edge).max(0.0)));
                    sum += *tap;
                }
                taps.map(|tap| (tap / sum) as f32)
            })
            .collect();
        Self { rate, phases, filter }
    }

    /// 元のサンプル数 → 48kHz のサンプル数
    pub fn output_len(&self, len: usize) -> usize {
        (len as u64 * RATE as u64 / self.rate as u64) as usize
    }

    /// at から len 個を作るのに使う、元のサンプルの範囲（前後に TAPS / 2 個ずつ足して使う）
    pub fn input_range(&self, at: usize, len: usize) -> Range<usize> {
        let index = |at: usize| (at as u64 * self.rate as u64 / RATE as u64) as usize;
        index(at)..index(at + len.saturating_sub(1)) + 1
    }

    pub fn run(&self, at: usize, out: &mut [[i16; 2]], sample: impl Fn(i64) -> Option<[i16; 2]>) {
        let Range { start, end } = self.input_range(at, out.len());
        let first = start as i64 - (TAPS / 2 - 1) as i64;
        let input: Vec<_> = (first..(end + TAPS / 2) as i64).map(|index| sample(index).unwrap_or([0; 2])).collect();
        for (offset, out) in out.iter_mut().enumerate() {
            let position = (at + offset) as u64 * self.rate as u64;
            let index = (position / RATE as u64) as usize - start;
            let phase = (position % RATE as u64) as usize * self.phases / RATE;
            if self.rate == RATE {
                *out = input[index + TAPS / 2 - 1];
                continue;
            }
            let mut sum = [0.0; 2];
            for (tap, sample) in self.filter[phase].iter().zip(&input[index..index + TAPS]) {
                sum[0] += tap * sample[0] as f32;
                sum[1] += tap * sample[1] as f32;
            }
            *out = sum.map(|value| (if value < 0.0 { value - 0.5 } else { value + 0.5 }) as i16);
        }
    }
}

/// 第 1 種変形ベッセル関数 I0（カイザー窓に使う）
fn bessel(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..32 {
        term *= (x / (2 * k) as f64) * (x / (2 * k) as f64);
        sum += term;
    }
    sum
}
