//! 周波数の係数 → 音。IMDCT（ISO/IEC 11172-3 2.4.3.4.10）と、32 帯域の合成フィルター
use super::tables::WINDOW;
use alloc::boxed::Box;
use core::f64::consts::PI;

const BANDS: usize = 32;
const LINES: usize = 18; // 1 帯域の係数の数

pub struct Tables {
    long: [[[f32; LINES]; 36]; 4], // 窓を掛けた 36 点の IMDCT。[ブロックの種類][出力][係数]（種類 2 は使わない）
    short: [[f32; 6]; 12],
    cos: [[f32; BANDS / 2]; BANDS], // 32 点の DCT-II の左半分
    window: [f32; 512],
}

impl Tables {
    pub fn new() -> Box<Self> {
        let mut tables = Box::new(Self {
            long: [[[0.0; LINES]; 36]; 4],
            short: [[0.0; 6]; 12],
            cos: [[0.0; BANDS / 2]; BANDS],
            window: [0.0; 512],
        });
        let sin = |i: usize, n: usize| libm::sin(PI / n as f64 * (i as f64 + 0.5));
        for (kind, rows) in tables.long.iter_mut().enumerate() {
            for (i, row) in rows.iter_mut().enumerate() {
                let window = match (kind, i) {
                    (1, 18..24) | (3, 12..18) => 1.0,
                    (1, 24..30) => sin(i - 18, 12),
                    (3, 6..12) => sin(i - 6, 12),
                    (1, 30..) | (3, ..6) => 0.0,
                    _ => sin(i, 36),
                };
                for (k, value) in row.iter_mut().enumerate() {
                    *value = (window * libm::cos(PI / 72.0 * ((2 * i + 19) * (2 * k + 1)) as f64)) as f32;
                }
            }
        }
        for (i, row) in tables.short.iter_mut().enumerate() {
            for (k, value) in row.iter_mut().enumerate() {
                *value = (sin(i, 12) * libm::cos(PI / 24.0 * ((2 * i + 7) * (2 * k + 1)) as f64)) as f32;
            }
        }
        for (n, row) in tables.cos.iter_mut().enumerate() {
            for (k, value) in row.iter_mut().enumerate() {
                *value = libm::cos(PI / 64.0 * (n * (2 * k + 1)) as f64) as f32;
            }
        }
        for (i, &value) in WINDOW.iter().enumerate() {
            let value = value as f32 / 65536.0;
            tables.window[i] = value;
            if i > 0 {
                tables.window[512 - i] = if i % 64 == 0 { value } else { -value };
            }
        }
        tables
    }
}

/// 1 チャンネルぶんの、前のグラニュールから続く状態
pub struct Channel {
    overlap: [[f32; LINES]; BANDS],
    fifo: [f32; 1024],
    at: usize, // fifo の先頭
}

impl Channel {
    pub fn new() -> Self {
        Self { overlap: [[0.0; LINES]; BANDS], fifo: [0.0; 1024], at: 0 }
    }

    /// 係数 576 個から、音を 576 個作る（1.0 が最大）。先頭の long_bands 帯域は、kind が 2 でも長いブロック
    pub fn run(&mut self, tables: &Tables, lines: &[f32; 576], kind: usize, long_bands: usize, out: &mut [f32; 576]) {
        let mut slots = [[0.0; BANDS]; LINES];
        for (band, lines) in lines.as_chunks::<LINES>().0.iter().enumerate() {
            let overlap = &mut self.overlap[band];
            let mut wave = [0.0; 36];
            let kind = if band < long_bands { 0 } else { kind };
            if lines.iter().all(|&x| x == 0.0) {
                // 無音
            } else if kind == 2 {
                for window in 0..3 {
                    for (i, row) in tables.short.iter().enumerate() {
                        wave[6 + 6 * window + i] += (0..6).map(|k| row[k] * lines[3 * k + window]).sum::<f32>();
                    }
                }
            } else {
                for (value, row) in wave.iter_mut().zip(&tables.long[kind]) {
                    *value = row.iter().zip(lines).map(|(a, b)| a * b).sum();
                }
            }
            for i in 0..LINES {
                let value = wave[i] + overlap[i];
                slots[i][band] = if band & i & 1 != 0 { -value } else { value };
                overlap[i] = wave[LINES + i];
            }
        }
        for (slot, out) in slots.iter().zip(out.as_chunks_mut::<BANDS>().0) {
            self.synthesize(tables, slot, out);
        }
    }

    fn synthesize(&mut self, tables: &Tables, slot: &[f32; BANDS], out: &mut [f32; BANDS]) {
        // V[i] = Σ cos((16 + i)(2k + 1)π / 64) S[k] は、32 点の DCT-II の値を並べ替えたもの
        let mut halves = [[0.0; BANDS / 2]; 2];
        for k in 0..BANDS / 2 {
            let (a, b) = (slot[k], slot[BANDS - 1 - k]);
            halves[0][k] = a + b;
            halves[1][k] = a - b;
        }
        let mut dct = [0.0; BANDS + 1];
        for (n, row) in tables.cos.iter().enumerate() {
            dct[n] = row.iter().zip(&halves[n % 2]).map(|(a, b)| a * b).sum();
        }
        self.at = (self.at + 1024 - 64) % 1024;
        for (i, value) in self.fifo[self.at..self.at + 64].iter_mut().enumerate() {
            *value = match 16 + i {
                n @ ..=32 => dct[n],
                n @ 33..=64 => -dct[64 - n],
                n => -dct[n - 64],
            };
        }
        out.fill(0.0);
        for (i, window) in tables.window.as_chunks::<BANDS>().0.iter().enumerate() {
            let start = (self.at + i / 2 * 128 + i % 2 * 96) % 1024;
            for ((out, value), window) in out.iter_mut().zip(&self.fifo[start..start + BANDS]).zip(window) {
                *out += value * window;
            }
        }
    }
}
