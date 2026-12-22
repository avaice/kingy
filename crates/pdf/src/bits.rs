//! 1 画素 1 ビットの絵と、ビットの読み取り。CCITT と JBIG2 が使う
use alloc::vec;
use alloc::vec::Vec;

pub struct Bits<'a> {
    pub data: &'a [u8],
    pub at: usize, // ビットの場所
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Bits<'a> {
        Bits { data, at: 0 }
    }

    /// 次の n ビット（24 まで）。読み進めない。終わりの後は 0
    pub fn peek(&self, n: usize) -> u32 {
        let from = self.at / 8;
        let word = (0..4).fold(0u32, |v, i| v << 8 | u32::from(self.data.get(from + i).copied().unwrap_or(0)));
        if n == 0 { 0 } else { word << (self.at % 8) >> (32 - n) }
    }

    /// n ビット（32 まで）読む
    pub fn read(&mut self, n: usize) -> u32 {
        if n > 16 {
            let high = self.read(n - 16);
            return high << 16 | self.read(16);
        }
        let value = self.peek(n);
        self.at += n;
        value
    }

    pub fn align(&mut self) {
        self.at = self.at.next_multiple_of(8);
    }

    pub fn is_over(&self) -> bool {
        self.at >= self.data.len() * 8
    }
}

/// 1 が黒の絵
#[derive(Clone, Default)]
pub struct Bitmap {
    pub width: usize,
    pub height: usize,
    pub stride: usize, // 1 行の byte
    pub data: Vec<u8>,
}

impl Bitmap {
    pub fn new(width: usize, height: usize) -> Bitmap {
        let stride = width.div_ceil(8);
        Bitmap { width, height, stride, data: vec![0; stride * height] }
    }

    /// 外は 0
    pub fn get(&self, x: i32, y: i32) -> u32 {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
            return 0;
        }
        let (x, y) = (x as usize, y as usize);
        u32::from(self.data[y * self.stride + x / 8] >> (7 - x % 8) & 1)
    }

    pub fn row(&self, y: usize) -> &[u8] {
        &self.data[y * self.stride..(y + 1) * self.stride]
    }

    pub fn row_mut(&mut self, y: usize) -> &mut [u8] {
        &mut self.data[y * self.stride..(y + 1) * self.stride]
    }

    /// 行の x から 8 画素。x は負でもよい
    fn eight(&self, x: i32, y: usize) -> u8 {
        let row = self.row(y);
        let (at, shift) = (x >> 3, (x & 7) as u32);
        let byte = |i: i32| usize::try_from(i).ok().and_then(|i| row.get(i)).copied().unwrap_or(0);
        (u32::from(byte(at)) << 8 | u32::from(byte(at + 1))).wrapping_shr(8 - shift) as u8
    }

    /// other を (x, y) に重ねる。how は JBIG2 の番号（OR、AND、XOR、XNOR、置き換え）
    pub fn combine(&mut self, other: &Bitmap, x: i32, y: i32, how: u32) {
        let right = (i64::from(x) + other.width as i64).clamp(0, self.width as i64) as usize;
        let left = x.max(0) as usize;
        if left >= right {
            return;
        }
        for from in 0..other.height {
            let Some(to) = usize::try_from(i64::from(y) + from as i64).ok().filter(|&to| to < self.height) else {
                continue;
            };
            for at in left / 8..right.div_ceil(8) {
                let low = left.saturating_sub(at * 8);
                let high = (right - at * 8).min(8);
                let mask = (0xFFu32 >> low & !(0xFFu32 >> high)) as u8;
                let source = other.eight((at * 8) as i32 - x, from);
                let out = &mut self.data[to * self.stride + at];
                let mixed = match how {
                    0 => *out | source,
                    1 => *out & source,
                    2 => *out ^ source,
                    3 => !(*out ^ source),
                    _ => source,
                };
                *out = *out & !mask | mixed & mask;
            }
        }
    }

    /// 横に切り出す
    pub fn columns(&self, from: usize, width: usize) -> Bitmap {
        let mut out = Bitmap::new(width, self.height);
        out.combine(self, -(from as i32), 0, 4);
        out
    }

    /// 行の from から to までを 1 にする
    pub fn fill(row: &mut [u8], from: usize, to: usize) {
        if from >= to {
            return;
        }
        let (first, last) = (from / 8, (to - 1) / 8);
        let (head, tail) = (0xFFu8 >> (from % 8), 0xFFu8 << (7 - (to - 1) % 8));
        if first == last {
            row[first] |= head & tail;
        } else {
            row[first] |= head;
            row[first + 1..last].fill(0xFF);
            row[last] |= tail;
        }
    }
}
