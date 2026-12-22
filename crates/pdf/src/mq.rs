//! 算術符号の復号（MQ）。JBIG2 と JPEG 2000 が使う

// 確率の状態ごとの（区間の大きさ, 出やすいほうが出た後の状態, 出にくいほうが出た後の状態, 出やすい値を入れ替えるか）
const STATES: [(u16, u8, u8, u8); 47] = [
    (0x5601, 1, 1, 1),
    (0x3401, 2, 6, 0),
    (0x1801, 3, 9, 0),
    (0x0AC1, 4, 12, 0),
    (0x0521, 5, 29, 0),
    (0x0221, 38, 33, 0),
    (0x5601, 7, 6, 1),
    (0x5401, 8, 14, 0),
    (0x4801, 9, 14, 0),
    (0x3801, 10, 14, 0),
    (0x3001, 11, 17, 0),
    (0x2401, 12, 18, 0),
    (0x1C01, 13, 20, 0),
    (0x1601, 29, 21, 0),
    (0x5601, 15, 14, 1),
    (0x5401, 16, 14, 0),
    (0x5101, 17, 15, 0),
    (0x4801, 18, 16, 0),
    (0x3801, 19, 17, 0),
    (0x3401, 20, 18, 0),
    (0x3001, 21, 19, 0),
    (0x2801, 22, 19, 0),
    (0x2401, 23, 20, 0),
    (0x2201, 24, 21, 0),
    (0x1C01, 25, 22, 0),
    (0x1801, 26, 23, 0),
    (0x1601, 27, 24, 0),
    (0x1401, 28, 25, 0),
    (0x1201, 29, 26, 0),
    (0x1101, 30, 27, 0),
    (0x0AC1, 31, 28, 0),
    (0x09C1, 32, 29, 0),
    (0x08A1, 33, 30, 0),
    (0x0521, 34, 31, 0),
    (0x0441, 35, 32, 0),
    (0x02A1, 36, 33, 0),
    (0x0221, 37, 34, 0),
    (0x0141, 38, 35, 0),
    (0x0111, 39, 36, 0),
    (0x0085, 40, 37, 0),
    (0x0049, 41, 38, 0),
    (0x0025, 42, 39, 0),
    (0x0015, 43, 40, 0),
    (0x0009, 44, 41, 0),
    (0x0005, 45, 42, 0),
    (0x0001, 45, 43, 0),
    (0x5601, 46, 46, 0),
];

pub struct Decoder<'a> {
    data: &'a [u8],
    at: usize,
    a: u32,
    c: u32,
    count: u32,
    past: usize, // 終わりの後に読もうとした回数
}

impl<'a> Decoder<'a> {
    pub fn new(data: &'a [u8]) -> Decoder<'a> {
        let first = u32::from(data.first().copied().unwrap_or(0xFF));
        let mut out = Decoder { data, at: 0, a: 0x8000, c: first << 16, count: 0, past: 0 };
        out.byte();
        out.c <<= 7;
        out.count -= 7;
        out
    }

    /// データが足りなくなってから、だいぶ読んだ（壊れている）
    pub fn is_lost(&self) -> bool {
        self.past > 64
    }

    fn byte(&mut self) {
        let get = |at: usize| self.data.get(at).copied().unwrap_or(0xFF);
        if self.at >= self.data.len() {
            self.past += 1;
        }
        let next = u32::from(get(self.at + 1));
        if get(self.at) == 0xFF {
            if next > 0x8F {
                self.c += 0xFF00;
                self.count = 8;
            } else {
                self.at += 1;
                self.c += next << 9;
                self.count = 7;
            }
        } else {
            self.at += 1;
            self.c += next << 8;
            self.count = 8;
        }
    }

    /// 1 ビット。context は（状態 << 1 | 出やすい値）
    #[inline]
    pub fn bit(&mut self, context: &mut u8) -> u32 {
        let (size, more, less, flip) = STATES[usize::from(*context >> 1)];
        let likely = *context & 1;
        let size = u32::from(size);
        self.a -= size;
        let out;
        if self.c >> 16 < size {
            // 区間の下側
            if self.a < size {
                out = likely;
                *context = more << 1 | likely;
            } else {
                out = likely ^ 1;
                *context = less << 1 | likely ^ flip;
            }
            self.a = size;
        } else {
            self.c -= size << 16;
            if self.a & 0x8000 != 0 {
                return u32::from(likely);
            }
            if self.a < size {
                out = likely ^ 1;
                *context = less << 1 | likely ^ flip;
            } else {
                out = likely;
                *context = more << 1 | likely;
            }
        }
        while self.a & 0x8000 == 0 {
            if self.count == 0 {
                self.byte();
            }
            self.a <<= 1;
            self.c <<= 1;
            self.count -= 1;
        }
        u32::from(out)
    }
}
