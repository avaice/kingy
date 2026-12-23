//! MP3・AAC（ADTS・MP4）のファイルを、少しずつ読みながら 48kHz のステレオにする
#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod frames;
pub mod mp3;
mod resample;

use alloc::boxed::Box;
use alloc::vec::Vec;
use frames::{Format, Frames};
use mp3::Header;
pub use mp4::Source;
use resample::Resampler;

pub const RATE: usize = 48_000;

enum Decoder {
    Mp3(mp3::Decoder),
    Aac(aac::Decoder),
}

/// 開いたファイル。位置と長さは、48kHz のサンプル数で表す
pub struct Music {
    source: Box<dyn Source>,
    frames: Frames,
    decoder: Decoder,
    resampler: Resampler,
    pcm: Vec<[i16; 2]>, // 復号した音
    start: usize,       // pcm の先頭の、ファイルの中での位置（元のサンプル数）
    next: usize,        // 次に復号するフレーム
    frame: Vec<u8>,
}

impl Music {
    /// 対応していないか、壊れているときは None
    pub fn open(source: Box<dyn Source>) -> Option<Self> {
        let frames = Frames::open(&*source)?;
        let (decoder, rate) = match &frames.format {
            Format::Mp3(header) => (Decoder::Mp3(mp3::Decoder::new()), header.rate),
            Format::Aac(config) => {
                let decoder = aac::Decoder::new(config).ok()?;
                let rate = decoder.sample_rate();
                if !(1_000..=192_000).contains(&rate) {
                    return None;
                }
                (Decoder::Aac(decoder), rate)
            }
        };
        let resampler = Resampler::new(rate as usize);
        let music = Self { source, frames, decoder, resampler, pcm: Vec::new(), start: 0, next: 0, frame: Vec::new() };
        (music.length() > 0).then_some(music)
    }

    pub fn kind(&self) -> &'static str {
        match self.decoder {
            Decoder::Mp3(_) => "mp3",
            Decoder::Aac(_) => "aac",
        }
    }

    /// 長さ。ファイルを最後まで調べるまでは見積もり
    pub fn length(&self) -> usize {
        self.resampler.output_len(self.frames.length())
    }

    /// 最後の操作で、ファイルを読めなかった
    pub fn failed(&self) -> bool {
        self.frames.failed
    }

    /// ファイルの続きを少し調べる。最後まで調べ終わっているか、読めなければ true
    pub fn scan(&mut self) -> bool {
        self.frames.scan(&*self.source)
    }

    /// at から鳴らせるように、ファイルを少し調べる。鳴らせるなら true
    pub fn seek(&mut self, at: usize) -> bool {
        let sample = self.resampler.input_range(at, 1).end + self.frames.skip;
        (0..16).any(|_| self.frames.ready(sample) || self.scan())
    }

    /// at からの音を out に書く。ファイルを読めなければ false（読めるようになれば、同じ at から続けられる）
    pub fn render(&mut self, at: usize, out: &mut [[i16; 2]]) -> bool {
        self.frames.failed = false;
        let samples = self.frames.samples;
        let range = self.resampler.input_range(at, out.len());
        let (first, end) = (range.start + self.frames.skip, range.end + self.frames.skip);
        let first = first.saturating_sub(resample::TAPS / 2);
        if first < self.start || first > self.start + self.pcm.len() {
            // 続きではないので、前のフレームの影響がなくなる所まで戻って始める
            self.pcm.clear();
            match &mut self.decoder {
                Decoder::Mp3(decoder) => decoder.reset(),
                Decoder::Aac(decoder) => decoder.reset(),
            }
            self.next = self.frames.lead(first / samples);
            self.start = self.next * samples;
        }
        while self.start + self.pcm.len() < end + resample::TAPS / 2 {
            self.pcm.drain(..first.saturating_sub(self.start).min(self.pcm.len()));
            self.start = self.next * samples - self.pcm.len();
            while !self.frames.ready(self.next * samples) && !self.frames.scan(&*self.source) {}
            if !self.frames.read(&*self.source, self.next, &mut self.frame) {
                if self.frames.failed {
                    return false;
                }
                break;
            }
            self.decode();
            self.next += 1;
        }
        let limit = self.frames.length();
        self.resampler.run(at, out, |index| {
            // 曲の前後は無音
            let index = usize::try_from(index).ok().filter(|&index| index < limit)? + self.frames.skip;
            self.pcm.get(index.checked_sub(self.start)?).copied()
        });
        true
    }

    fn decode(&mut self) {
        let end = self.pcm.len() + self.frames.samples;
        match &mut self.decoder {
            Decoder::Mp3(decoder) => {
                if let Some(header) = Header::parse(&self.frame) {
                    decoder.decode(&header, &self.frame, &mut self.pcm);
                }
            }
            Decoder::Aac(decoder) => {
                let mut samples = Vec::new();
                if decoder.decode(&self.frame, &mut samples).is_ok() {
                    self.pcm.extend(samples.chunks_exact(decoder.channels()).map(to_stereo));
                }
            }
        }
        self.pcm.resize(end, [0; 2]); // 壊れたフレームは無音にする
    }
}

/// AAC のチャンネル（中央・左・右・後ろ…・低音）を左右に混ぜる。低音は混ぜない
fn to_stereo(sample: &[i16]) -> [i16; 2] {
    const SIDE: f32 = core::f32::consts::FRAC_1_SQRT_2;
    let (center, left, right, back) = match *sample {
        [both] => return [both, both],
        [left, right] => return [left, right],
        [center, left, right] => (center, left, right, &[][..]),
        [center, left, right, ref back @ .., _] if back.len() >= 2 && sample.len() > 5 => (center, left, right, back),
        [center, left, right, ref back @ ..] => (center, left, right, back),
        [] => return [0; 2],
    };
    let sides = back.len().div_ceil(2); // 後ろが 1 つなら、左右の両方に混ぜる
    let scale = 1.0 / (1.0 + SIDE * (1 + sides) as f32); // 割れないようにする
    let mix = |front: i16, side: usize| {
        let back: f32 = (0..sides).map(|pair| back[(2 * pair + side).min(back.len() - 1)] as f32).sum();
        ((front as f32 + SIDE * (center as f32 + back)) * scale) as i16
    };
    [mix(left, 0), mix(right, 1)]
}
