//! MP3（MPEG-1・2・2.5 Audio Layer III）の復号（ISO/IEC 11172-3・13818-3）
mod bits;
mod header;
mod huffman;
mod synth;
mod tables;

use alloc::boxed::Box;
use alloc::vec::Vec;
use bits::Bits;
pub use header::Header;
use huffman::Table;
use tables::{BIG_VALUES, LONG_BANDS, PRETAB, QUADS, SCALE_BITS, SCALE_COUNTS, SHORT_BANDS};

/// フレームが音のデータを前のフレームに置ける、最大の byte 数
pub const RESERVOIR: usize = 511;
const LONG: usize = 3; // Band の window で、長いブロックを表す
const MAX_BANDS: usize = 39;
const ROOT_HALF: f32 = core::f32::consts::FRAC_1_SQRT_2;

/// 係数の帯域。短いブロックでは、窓ごとに 1 つ
#[derive(Clone, Copy, Default)]
struct Band {
    start: usize,
    width: usize,
    window: usize, // 短いブロックの窓の番号か LONG
    index: usize,  // scalefactor 帯域の番号
}

#[derive(Clone, Copy, Default)]
struct Granule {
    bits: usize,
    big_values: usize,
    gain: i32,
    compress: usize,
    kind: usize, // ブロックの種類（2 が短い）
    mixed: bool,
    tables: [usize; 3],
    window_gain: [i32; 3],
    regions: [usize; 2], // 表が切り替わる係数の位置
    preflag: bool,
    scale: i32, // scalefactor 1 が、1/4 の何倍か
    quads: usize,
}

struct Part {
    lines: [f32; 576],
    end: usize, // これより後ろの係数は 0
    scales: [u8; MAX_BANDS],
    limits: [u8; MAX_BANDS], // intensity stereo で「位置なし」を表す値（MPEG-2）
}

pub struct Decoder {
    codes: Vec<Table>,
    power: Box<[f32; 8207]>, // x^(4/3)
    alias: [[f32; 2]; 8],
    tables: Box<synth::Tables>,
    channels: Box<[synth::Channel; 2]>,
    parts: Box<[Part; 2]>,
    reservoir: Vec<u8>,
}

impl Decoder {
    pub fn new() -> Self {
        let mut power = Box::new([0.0; 8207]);
        for (x, value) in power.iter_mut().enumerate() {
            *value = (x as f64 * libm::cbrt(x as f64)) as f32;
        }
        let part = || Part { lines: [0.0; 576], end: 0, scales: [0; MAX_BANDS], limits: [0; MAX_BANDS] };
        Self {
            codes: huffman::tables(),
            power,
            alias: [-0.6, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037].map(|c: f64| {
                let length = libm::sqrt(1.0 + c * c);
                [(1.0 / length) as f32, (c / length) as f32]
            }),
            tables: synth::Tables::new(),
            channels: Box::new([synth::Channel::new(), synth::Channel::new()]),
            parts: Box::new([part(), part()]),
            reservoir: Vec::new(),
        }
    }

    /// 前のフレームから続く状態を消す（シークのあと）
    pub fn reset(&mut self) {
        *self.channels = [synth::Channel::new(), synth::Channel::new()];
        self.reservoir.clear();
    }

    /// 1 フレームを復号して out の後ろに足す。壊れている所は無音にして、長さは変えない
    pub fn decode(&mut self, header: &Header, frame: &[u8], out: &mut Vec<[i16; 2]>) {
        let start = header.data_start().min(frame.len());
        let mut side = Bits::new(&frame[start.saturating_sub(header.side_size())..start]);
        let back = side.read(if header.lsf { 8 } else { 9 }) as usize;
        side.read(match (header.lsf, header.channels) {
            (false, 1) => 5,
            (false, _) => 3,
            (true, channels) => channels,
        });
        let mut shared = [0; 2]; // 前のグラニュールと同じ scalefactor を使う帯域
        if !header.lsf {
            for shared in &mut shared[..header.channels] {
                *shared = side.read(4);
            }
        }
        // 音のデータは、前のフレームの余りから始まる
        let main = self.reservoir.len().checked_sub(back);
        let held = core::mem::take(&mut self.reservoir);
        let mut data = held;
        data.drain(..main.unwrap_or(0));
        data.extend_from_slice(&frame[start..]);
        let mut bits = Bits::new(&data);

        for granule in 0..header.samples() / 576 {
            let mut infos = [Granule::default(); 2];
            for (channel, info) in infos[..header.channels].iter_mut().enumerate() {
                *info = Granule::parse(header, channel, &mut side);
            }
            for (channel, info) in infos[..header.channels].iter().enumerate() {
                let end = bits.pos + info.bits;
                let part = &mut self.parts[channel];
                part.lines.fill(0.0);
                part.end = 0;
                if main.is_some() && info.big_values <= 288 && end <= data.len() * 8 {
                    let (bands, count) = bands(header, info);
                    if header.lsf {
                        part.scales_lsf(info, &mut bits, header.intensity && channel == 1);
                    } else {
                        part.scales(info, &mut bits, if granule == 0 { 0 } else { shared[channel] });
                    }
                    part.lines(info, &bands[..count], &mut bits, end, &self.codes, &self.power);
                }
                bits.pos = end;
            }
            if header.channels == 2 && (header.mid_side || header.intensity) {
                let (bands, count) = bands(header, &infos[1]);
                stereo(header, &infos[1], &bands[..count], &mut self.parts);
            }
            let mut pcm = [[0.0; 576]; 2];
            for (channel, info) in infos[..header.channels].iter().enumerate() {
                let lines = &mut self.parts[channel].lines;
                if info.kind == 2 {
                    reorder(lines, header, info);
                }
                // 長いブロックの、隣の帯域との折り返しを打ち消す
                let edges = if info.kind != 2 { 31 } else { info.mixed as usize };
                for edge in (1..=edges).map(|band| band * 18) {
                    for (i, [cs, ca]) in self.alias.iter().enumerate() {
                        let (a, b) = (lines[edge - 1 - i], lines[edge + i]);
                        lines[edge - 1 - i] = a * cs - b * ca;
                        lines[edge + i] = b * cs + a * ca;
                    }
                }
                let long_bands = if info.mixed { 2 } else { 0 };
                self.channels[channel].run(&self.tables, lines, info.kind, long_bands, &mut pcm[channel]);
            }
            let right = header.channels - 1; // モノラルは、左右に同じ音を出す
            out.extend((0..576).map(|i| [pcm[0][i], pcm[right][i]].map(to_i16)));
        }
        let keep = data.len().saturating_sub(RESERVOIR);
        data.drain(..keep);
        self.reservoir = data;
    }
}

fn to_i16(value: f32) -> i16 {
    let value = value * 32768.0;
    (if value < 0.0 { value - 0.5 } else { value + 0.5 }) as i16 // as は範囲に収める
}

impl Granule {
    fn parse(header: &Header, channel: usize, side: &mut Bits) -> Self {
        let mut info = Self {
            bits: side.read(12) as usize,
            big_values: side.read(9) as usize,
            gain: side.read(8) as i32 - 210,
            compress: side.read(if header.lsf { 9 } else { 4 }) as usize,
            ..Self::default()
        };
        let long = &LONG_BANDS[header.rate_index];
        if side.flag() {
            info.kind = side.read(2) as usize;
            info.mixed = side.flag();
            for table in &mut info.tables[..2] {
                *table = side.read(5) as usize;
            }
            info.window_gain = [(); 3].map(|_| side.read(3) as i32 * 8);
            info.regions =
                [if info.kind == 2 { 3 * SHORT_BANDS[header.rate_index][3] as usize } else { long[8] as usize }, 576];
        } else {
            info.tables = [(); 3].map(|_| side.read(5) as usize);
            let first = side.read(4) as usize + 1;
            let second = first + side.read(3) as usize + 1;
            info.regions = [first, second].map(|band| long[band.min(22)] as usize);
        }
        info.preflag =
            if header.lsf { info.compress >= 500 && !(header.intensity && channel == 1) } else { side.flag() };
        info.scale = if side.flag() { 4 } else { 2 };
        info.quads = side.read(1) as usize;
        info
    }
}

/// 係数の帯域を、データに入っている順に並べる
fn bands(header: &Header, info: &Granule) -> ([Band; MAX_BANDS], usize) {
    let mut bands = [Band::default(); MAX_BANDS];
    let mut count = 0;
    let mut add = |band| {
        bands[count] = band;
        count += 1;
    };
    let long = match (info.kind, info.mixed) {
        (2, false) => 0,
        (2, true) => 8 - 2 * header.lsf as usize,
        _ => 22,
    };
    for (index, edges) in LONG_BANDS[header.rate_index].windows(2).take(long).enumerate() {
        let (start, end) = (edges[0] as usize, edges[1] as usize);
        add(Band { start, width: end - start, window: LONG, index });
    }
    if info.kind == 2 {
        for (index, edges) in SHORT_BANDS[header.rate_index].windows(2).enumerate().skip(if info.mixed { 3 } else { 0 })
        {
            let (start, end) = (edges[0] as usize, edges[1] as usize);
            for window in 0..3 {
                add(Band { start: 3 * start + window * (end - start), width: end - start, window, index });
            }
        }
    }
    (bands, count)
}

impl Part {
    fn scales(&mut self, info: &Granule, bits: &mut Bits, shared: u32) {
        let [low, high] = SCALE_BITS[info.compress].map(usize::from);
        if info.kind == 2 {
            self.scales.fill(0);
            let (low_count, count) = if info.mixed { (17, 35) } else { (18, 36) };
            for (i, scale) in self.scales[..count].iter_mut().enumerate() {
                *scale = bits.read(if i < low_count { low } else { high }) as u8;
            }
            return;
        }
        for (group, range) in [0..6, 6..11, 11..16, 16..21].into_iter().enumerate() {
            if shared >> (3 - group) & 1 == 0 {
                self.scales[range].fill_with(|| bits.read(if group < 2 { low } else { high }) as u8);
            }
        }
        self.scales[21..].fill(0);
    }

    fn scales_lsf(&mut self, info: &Granule, bits: &mut Bits, intensity: bool) {
        let c = info.compress;
        let (kind, sizes) = if intensity {
            match c / 2 {
                c @ ..180 => (3, [c / 36, c % 36 / 6, c % 6, 0]),
                c @ 180..244 => (4, [(c - 180) >> 4, (c - 180) >> 2 & 3, (c - 180) & 3, 0]),
                c => (5, [(c - 244) / 3, (c - 244) % 3, 0, 0]),
            }
        } else {
            match c {
                ..400 => (0, [(c >> 4) / 5, (c >> 4) % 5, c >> 2 & 3, c & 3]),
                400..500 => (1, [((c - 400) >> 2) / 5, ((c - 400) >> 2) % 5, c & 3, 0]),
                _ => (2, [(c - 500) / 3, (c - 500) % 3, 0, 0]),
            }
        };
        let block = if info.kind != 2 { 0 } else { 1 + info.mixed as usize };
        self.scales.fill(0);
        self.limits.fill(0);
        let mut at = 0;
        for (&count, size) in SCALE_COUNTS[kind][block].iter().zip(sizes) {
            for i in at..at + count as usize {
                self.scales[i] = bits.read(size) as u8;
                self.limits[i] = if size == 0 { u8::MAX } else { (1 << size) - 1 };
            }
            at += count as usize;
        }
    }

    /// 係数を読んで、大きさを戻す
    fn lines(
        &mut self,
        info: &Granule,
        bands: &[Band],
        bits: &mut Bits,
        end: usize,
        codes: &[Table],
        power: &[f32; 8207],
    ) {
        let mut values = [0i16; 576];
        let big = info.big_values * 2;
        let mut at = 0;
        for (&table, stop) in info.tables.iter().zip([info.regions[0].min(big), info.regions[1].min(big), big]) {
            let Some((table, extra)) = BIG_VALUES[table] else {
                at = at.max(stop);
                continue;
            };
            while at < stop && bits.pos < end {
                let pair = codes[table as usize].read(bits);
                for (value, size) in values[at..at + 2].iter_mut().zip([pair >> 4, pair & 15]) {
                    let size = size + if size == 15 { bits.read(extra as usize) as usize } else { 0 };
                    if size > 0 {
                        *value = if bits.flag() { -(size as i16) } else { size as i16 };
                    }
                }
                at += 2;
            }
        }
        while at + 4 <= 576 && bits.pos < end {
            let quad = if info.quads == 0 { codes[QUADS].read(bits) } else { 15 - bits.read(4) as usize };
            let mut read = [0; 4];
            for (i, value) in read.iter_mut().enumerate() {
                if quad >> (3 - i) & 1 != 0 {
                    *value = if bits.flag() { -1 } else { 1 };
                }
            }
            if bits.pos > end {
                break; // 端数のビットを読んだだけ
            }
            values[at..at + 4].copy_from_slice(&read);
            at += 4;
        }
        self.end = values.iter().rposition(|&value| value != 0).map_or(0, |last| last + 1);
        for (band, &scale) in bands.iter().zip(&self.scales) {
            if band.start >= self.end {
                break;
            }
            let pretab = if info.preflag && band.window == LONG { PRETAB[band.index] } else { 0 };
            let gain =
                info.gain - info.scale * (scale + pretab) as i32 - info.window_gain.get(band.window).unwrap_or(&0);
            let gain = libm::exp2f(gain as f32 * 0.25);
            for i in band.start..band.start + band.width {
                let size = power[values[i].unsigned_abs() as usize] * gain;
                self.lines[i] = if values[i] < 0 { -size } else { size };
            }
        }
    }
}

/// M/S と intensity を左右に戻す
fn stereo(header: &Header, info: &Granule, bands: &[Band], parts: &mut [Part; 2]) {
    let [left, right] = parts;
    // intensity なのは、窓ごとに、右の係数が最後まで 0 の帯域
    let mut empty = [header.intensity; 4];
    let last = |band: &Band| band.index == if band.window == LONG { 21 } else { 12 };
    for (at, band) in bands.iter().enumerate().rev() {
        let range = band.start..band.start + band.width;
        if band.window == LONG && info.kind == 2 {
            empty[LONG] &= empty[0] && empty[1] && empty[2];
        }
        empty[band.window] = empty[band.window] && right.lines[range.clone()].iter().all(|&x| x == 0.0);
        // いちばん上の帯域には値がなく、1 つ下のものを使う
        let from = if last(band) { at - if band.window == LONG { 1 } else { 3 } } else { at };
        let position = right.scales[from];
        let limit = if header.lsf { right.limits[from] } else { 7 };
        if empty[band.window] && position != limit {
            let [l, r] = intensity(header.lsf, info.compress & 1 != 0, position);
            for i in range {
                right.lines[i] = left.lines[i] * r;
                left.lines[i] *= l;
            }
        } else if header.mid_side {
            for (l, r) in left.lines[range.clone()].iter_mut().zip(&mut right.lines[range]) {
                (*l, *r) = ((*l + *r) * ROOT_HALF, (*l - *r) * ROOT_HALF);
            }
        }
    }
}

/// intensity の位置 → 左右の大きさ
fn intensity(lsf: bool, wide: bool, position: u8) -> [f32; 2] {
    if lsf {
        let size = libm::exp2f(position.div_ceil(2) as f32 * if wide { -0.5 } else { -0.25 });
        return if position % 2 == 1 { [size, 1.0] } else { [1.0, size] };
    }
    if position >= 6 {
        return [1.0, 0.0];
    }
    let ratio = libm::tanf(position as f32 * core::f32::consts::PI / 12.0);
    [ratio / (1.0 + ratio), 1.0 / (1.0 + ratio)]
}

/// 短いブロックの係数を、窓ごとの並びから周波数の順にする
fn reorder(lines: &mut [f32; 576], header: &Header, info: &Granule) {
    let source = *lines;
    for band in SHORT_BANDS[header.rate_index].windows(2).skip(if info.mixed { 3 } else { 0 }) {
        let (start, width) = (3 * band[0] as usize, (band[1] - band[0]) as usize);
        for i in 0..width {
            for window in 0..3 {
                lines[start + 3 * i + window] = source[start + window * width + i];
            }
        }
    }
}
