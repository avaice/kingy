//! Apple Lossless（ALAC）の復号
use crate::bits::Bits;
use alloc::vec::Vec;

const MAX_FRAME: usize = 1 << 14; // 1 フレームのサンプル数の上限（ふつうは 4096）
const MEAN_BITS: u32 = 9; // 平均の、小数の部分

pub struct Decoder {
    pub rate: u32,
    pub channels: usize,
    pub frame_len: usize,
    depth: u32, // 1 サンプルのビット数
    rice: Rice,
    parts: [Vec<i32>; 2], // 復号中のチャンネル
}

/// 差分の符号の、値の大きさに合わせて長さを変える決まり
#[derive(Clone, Copy)]
struct Rice {
    rate: u32,    // 平均が新しい値に近づく速さ
    initial: u32, // 平均の最初の値
    limit: u32,   // 下位のビット数の上限
}

/// 前のサンプルから次のサンプルを予測する式
#[derive(Default)]
struct Predictor {
    twice: bool, // 差分を 2 回取ってある
    shift: u32,
    rice: u32,
    count: usize,
    weights: [i16; 32],
}

fn extend(value: i32, bits: u32) -> i32 {
    value << (32 - bits) >> (32 - bits)
}

impl Decoder {
    /// config は ALACSpecificConfig
    pub fn new(config: &[u8]) -> Option<Self> {
        let &[a, b, c, d, version, depth, rate, initial, limit, channels, ..] = config else { return None };
        let frame_len = u32::from_be_bytes([a, b, c, d]) as usize;
        if version != 0
            || !(1..=MAX_FRAME).contains(&frame_len)
            || !matches!(depth, 16 | 20 | 24 | 32)
            || !(1..=8).contains(&channels)
            || !(1..=24).contains(&limit)
        {
            return None;
        }
        Some(Self {
            rate: u32::from_be_bytes(*config.get(20..)?.first_chunk()?),
            channels: channels as usize,
            frame_len,
            depth: depth as u32,
            rice: Rice { rate: rate as u32, initial: initial as u32, limit: limit as u32 },
            parts: [Vec::new(), Vec::new()],
        })
    }

    /// 1 フレームを復号して、16bit のサンプルを out に入れる。壊れていれば None
    pub fn decode(&mut self, frame: &[u8], out: &mut Vec<i16>) -> Option<()> {
        out.clear();
        let mut bits = Bits::new(frame);
        let mut channel = 0;
        while bits.pos + 3 <= frame.len() * 8 {
            match bits.read(3) {
                // 1 チャンネル・低音のチャンネル
                0 | 3 => channel = self.element(&mut bits, frame, channel, 1, out)?,
                1 => channel = self.element(&mut bits, frame, channel, 2, out)?,
                // 音以外のデータ
                4 => {
                    bits.read(4);
                    let align = bits.flag();
                    let mut count = bits.read(8) as usize;
                    if count == 255 {
                        count += bits.read(8) as usize;
                    }
                    if align {
                        bits.pos = bits.pos.next_multiple_of(8);
                    }
                    bits.pos += count * 8;
                }
                6 => {
                    let mut count = bits.read(4) as usize;
                    if count == 15 {
                        count += bits.read(8) as usize;
                        count -= 1;
                    }
                    bits.pos += count * 8;
                }
                7 => break,
                _ => return None,
            }
        }
        (channel == self.channels).then_some(())
    }

    /// 1 つか 2 つのチャンネルを、out の channel 番目から入れる。次のチャンネルの番号を返す
    fn element(
        &mut self,
        bits: &mut Bits,
        frame: &[u8],
        channel: usize,
        count: usize,
        out: &mut Vec<i16>,
    ) -> Option<usize> {
        bits.read(4 + 12);
        let partial = bits.flag();
        let mut low_bits = bits.read(2) * 8; // 圧縮せずに、別に置いてある下位のビット数
        let raw = bits.flag();
        let len = if partial { bits.read(32) as usize } else { self.frame_len };
        if len > self.frame_len || channel + count > self.channels {
            return None;
        }
        if channel == 0 {
            out.resize(len * self.channels, 0);
        } else if out.len() != len * self.channels {
            return None;
        }
        for part in &mut self.parts[..count] {
            part.clear();
            part.resize(len, 0);
        }
        let (mut mix_shift, mut mix) = (0, 0);
        let mut low = Bits::new(frame);
        if raw {
            low_bits = 0;
            for i in 0..len {
                for part in &mut self.parts[..count] {
                    part[i] = extend(bits.read(self.depth as usize) as i32, self.depth);
                }
            }
        } else {
            // 左右を混ぜると、1 ビット増える
            let width =
                (self.depth + count as u32 - 1).checked_sub(low_bits).filter(|width| (1..=32).contains(width))?;
            (mix_shift, mix) = (bits.read(8), bits.read(8) as i8 as i32);
            let mut predictors = [Predictor::default(), Predictor::default()];
            for predictor in &mut predictors[..count] {
                predictor.twice = bits.read(4) != 0;
                predictor.shift = bits.read(4);
                predictor.rice = bits.read(3);
                predictor.count = bits.read(5) as usize;
                for weight in &mut predictor.weights[..predictor.count] {
                    *weight = bits.read(16) as i16;
                }
            }
            low.pos = bits.pos;
            bits.pos += low_bits as usize * len * count;
            for (part, predictor) in self.parts.iter_mut().zip(&mut predictors[..count]) {
                let rice = Rice { rate: self.rice.rate * predictor.rice / 4, ..self.rice };
                rice.read(bits, frame.len() * 8, width, part)?;
                predictor.run(part, width);
            }
        }
        if bits.pos > frame.len() * 8 || mix_shift > 31 {
            return None;
        }
        for i in 0..len {
            let mut values = [self.parts[0][i], if count == 2 { self.parts[1][i] } else { 0 }];
            if count == 2 && mix != 0 {
                let [sum, difference] = values;
                let left = sum.wrapping_add(difference).wrapping_sub(mix.wrapping_mul(difference) >> mix_shift);
                values = [left, left.wrapping_sub(difference)];
            }
            for (offset, value) in values[..count].iter().enumerate() {
                let value = value << low_bits | low.read(low_bits as usize) as i32;
                out[i * self.channels + channel + offset] = (value >> (self.depth - 16)) as i16;
            }
        }
        Some(channel + count)
    }
}

impl Rice {
    /// out と同じ数の差分を読む。width は 1 つの値の最大のビット数
    fn read(&self, bits: &mut Bits, end: usize, width: u32, out: &mut [i32]) -> Option<()> {
        let mut mean = self.initial;
        let mut after_zeros = 0; // 0 が続いた直後の値は 0 でないので、1 小さくしてある
        let mut i = 0;
        while i < out.len() {
            if bits.pos > end {
                return None;
            }
            let size = ((mean >> MEAN_BITS) + 3).ilog2().min(self.limit);
            let value = code(bits, size, (1 << size) - 1, width).wrapping_add(after_zeros);
            // 0, -1, 1, -2, 2, …
            out[i] = (value >> 1) as i32 ^ -((value & 1) as i32);
            i += 1;
            mean = if value.wrapping_sub(after_zeros) > 0xFFFF {
                0xFFFF
            } else {
                self.rate.wrapping_mul(value).wrapping_add(mean).wrapping_sub((self.rate * mean) >> MEAN_BITS)
            };
            after_zeros = 0;
            if mean < 128 && i < out.len() {
                // 小さい値が続いたので、次は 0 が続く数
                let size = mean.leading_zeros() - 24 + ((mean + 16) >> 6);
                let count = code(bits, size, ((1 << size) - 1) & ((1 << self.limit) - 1), 16);
                i = i.checked_add(count as usize).filter(|&i| i <= out.len())?;
                after_zeros = (count < 0xFFFF) as u32;
                mean = 0;
            }
        }
        Some(())
    }
}

/// 1 が続く数 × scale に、下位の size ビットを足した値。1 が 9 つ続けば、そのままの width ビット
fn code(bits: &mut Bits, size: u32, scale: u32, width: u32) -> u32 {
    let ones = bits.peek().leading_ones();
    if ones >= 9 {
        bits.pos += 9;
        return bits.read(width as usize);
    }
    bits.pos += ones as usize + 1;
    let low = bits.peek() as u64 >> (32 - size);
    // 下位が 0 のときは、1 ビット短い
    bits.pos += size as usize - (low < 2) as usize;
    ones * scale + (low as u32).saturating_sub(1)
}

impl Predictor {
    /// 差分を、元の値に戻す
    fn run(&mut self, data: &mut [i32], width: u32) {
        let sum = |data: &mut [i32]| {
            for i in 1..data.len() {
                data[i] = extend(data[i].wrapping_add(data[i - 1]), width);
            }
        };
        if self.twice {
            sum(data);
        }
        match self.count {
            0 => return,
            31 => return sum(data),
            _ => {}
        }
        let count = self.count;
        let warm = data.len().min(count + 1);
        sum(&mut data[..warm]);
        let weights = &mut self.weights[..count];
        let half = 1 << self.shift >> 1;
        for i in count + 1..data.len() {
            let (past, rest) = data[i - count - 1..].split_at_mut(count + 1);
            let base = past[0];
            let past = &past[1..]; // 古い順。weights は新しい順
            let guess = weights.iter().zip(past.iter().rev()).fold(half, |guess: i32, (&weight, &value)| {
                guess.wrapping_add((weight as i32).wrapping_mul(value.wrapping_sub(base)))
            });
            let mut error = rest[0];
            rest[0] = extend(error.wrapping_add(base).wrapping_add(guess >> self.shift), width);
            // 予測が外れた向きに合わせて、式を直す
            let sign = error.signum();
            for (order, (weight, &value)) in weights.iter_mut().rev().zip(past).enumerate() {
                if error.signum() != sign || sign == 0 {
                    break;
                }
                let gap = base.wrapping_sub(value);
                let step = gap.signum() * sign;
                *weight = weight.wrapping_sub(step as i16);
                error = error.wrapping_sub((order as i32 + 1).wrapping_mul(gap.wrapping_mul(step) >> self.shift));
            }
        }
    }
}
