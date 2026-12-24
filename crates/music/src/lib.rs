//! MP3・AAC（ADTS・MP4）・ALAC（MP4）のファイルを、少しずつ読みながら 48kHz のステレオにする
#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod alac;
mod bits;
mod frames;
pub mod mp3;
mod resample;
mod stream;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::Cell;
use frames::{Format, Frames};
use mp3::Header;
pub use mp4::Source;
use resample::Resampler;

pub const RATE: usize = 48_000;
const PROBE: usize = 8; // 開くときに復号してみるフレームの数

enum Decoder {
    Mp3(mp3::Decoder),
    Aac(aac::Decoder),
    Alac(alac::Decoder),
}

impl Decoder {
    /// 前のフレームから続く状態を消す
    fn reset(&mut self) {
        match self {
            Self::Mp3(decoder) => decoder.reset(),
            Self::Aac(decoder) => decoder.reset(),
            Self::Alac(_) => {}
        }
    }
}

/// 開けなかった理由
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// ファイルを読めなかった
    Read,
    /// 対応していないか、壊れている
    Format,
}

/// 読めなかったことを覚えておく
struct Watched<'a>(&'a dyn Source, Cell<bool>);

impl Source for Watched<'_> {
    fn len(&self) -> u64 {
        self.0.len()
    }

    fn read_at(&self, at: u64, buf: &mut [u8]) -> usize {
        let count = self.0.read_at(at, buf);
        if count == 0 && !buf.is_empty() && at < self.len() {
            self.1.set(true);
        }
        count
    }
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
    shift: isize,
}

impl Music {
    pub fn open(source: Box<dyn Source>) -> Result<Self, Error> {
        let watched = Watched(&*source, Cell::new(false));
        let opened = Self::prepare(&watched);
        if watched.1.get() {
            return Err(Error::Read);
        }
        let (frames, decoder, rate) = opened.ok_or(Error::Format)?;
        let resampler = Resampler::new(rate as usize);
        let music = Self {
            source,
            frames,
            decoder,
            resampler,
            pcm: Vec::new(),
            start: 0,
            next: 0,
            frame: Vec::new(),
            shift: 0,
        };
        if music.length() > 0 { Ok(music) } else { Err(Error::Format) }
    }

    /// フレームの場所と、デコーダーと、元の周波数
    fn prepare(source: &dyn Source) -> Option<(Frames, Decoder, u32)> {
        let mut frames = Frames::open(source)?;
        let (decoder, rate) = match &frames.format {
            Format::Mp3(header) => (Decoder::Mp3(mp3::Decoder::new()), header.rate),
            Format::Aac(config) => {
                let mut decoder = aac::Decoder::new(config).ok()?;
                // HE-AAC かどうかは、復号して初めて分かることがある
                let (mut frame, mut samples) = (Vec::new(), Vec::new());
                for index in 0..PROBE {
                    if decoder.frame_len() > 1024 || !frames.read(source, index, &mut frame) {
                        break;
                    }
                    let _ = decoder.decode(&frame, &mut samples);
                }
                decoder.reset();
                let (rate, samples) = (decoder.sample_rate(), decoder.frame_len());
                frames.set_rate(rate, samples);
                (Decoder::Aac(decoder), rate)
            }
            Format::Alac(config) => {
                let decoder = alac::Decoder::new(config)?;
                let (rate, samples) = (decoder.rate, decoder.frame_len);
                frames.set_rate(rate, samples);
                (Decoder::Alac(decoder), rate)
            }
        };
        (1_000..=192_000).contains(&rate).then_some((frames, decoder, rate))
    }

    pub fn kind(&self) -> &'static str {
        match self.decoder {
            Decoder::Mp3(_) => "mp3",
            Decoder::Aac(_) => "aac",
            Decoder::Alac(_) => "alac",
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
        let done = self.frames.scan(&*self.source);
        if let Some(frames) = self.frames.merge() {
            self.next = self.next.saturating_add_signed(frames);
            let samples = frames * self.frames.samples as isize;
            self.start = self.start.saturating_add_signed(samples);
            self.shift += self.resampler.output_len(samples.unsigned_abs()) as isize * samples.signum();
        }
        done
    }

    /// まだ調べていない所へ移動した後、scan で本当の位置が分かったときに、鳴らしている位置に足す数
    pub fn take_shift(&mut self) -> isize {
        core::mem::take(&mut self.shift)
    }

    /// at から鳴らせるように、ファイルを少し調べる。鳴らせるなら true
    pub fn seek(&mut self, at: usize) -> bool {
        let sample = self.resampler.input_range(at, 1).end + self.frames.skip;
        let jumped = self.frames.jumped();
        let ready = self.frames.seek(&*self.source, sample);
        if self.frames.jumped() != jumped {
            // フレームの番号の付け方が変わったので、続きからは鳴らせない
            self.pcm.clear();
            self.start = usize::MAX;
        }
        ready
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
            self.decoder.reset();
            self.next = self.frames.lead(first / samples);
            self.start = self.next * samples;
        }
        while self.start + self.pcm.len() < end + resample::TAPS / 2 {
            self.pcm.drain(..first.saturating_sub(self.start).min(self.pcm.len()));
            self.start = self.next * samples - self.pcm.len();
            while !self.frames.ready(self.next * samples) && !self.frames.advance(&*self.source, self.next) {}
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
                if let Some(header) = Header::parse(&self.frame, self.frame.len()) {
                    decoder.decode(&header, &self.frame, &mut self.pcm);
                }
            }
            Decoder::Aac(decoder) => {
                let mut samples = Vec::new();
                if decoder.decode(&self.frame, &mut samples).is_ok() {
                    self.pcm.extend(samples.chunks_exact(decoder.channels()).map(to_stereo));
                }
            }
            Decoder::Alac(decoder) => {
                let mut samples = Vec::new();
                if decoder.decode(&self.frame, &mut samples).is_some() {
                    self.pcm.extend(samples.chunks_exact(decoder.channels).map(to_stereo));
                }
            }
        }
        self.pcm.resize(end, [0; 2]); // 壊れたフレームは無音にする
    }
}

/// AAC・ALAC のチャンネル（中央・左・右・後ろ…・低音）を左右に混ぜる。低音は混ぜない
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
