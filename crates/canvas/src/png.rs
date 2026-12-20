//! PNG への書き出し。フィルタは Sub、圧縮は固定ハフマン符号で「同じ値が続く」ところだけをまとめる。
//! 平らな色の多い画面は、これで十分小さくなる

use alloc::vec::Vec;

/// pixels は 0x00RRGGBB の並び（width × height）
pub fn encode_png(width: usize, height: usize, pixels: &[u32]) -> Vec<u8> {
    let mut deflate = Deflate::new();
    let mut adler = Adler::new();
    let mut row = Vec::with_capacity(width * 3 + 1);
    for y in 0..height {
        row.clear();
        row.push(1); // フィルタ: Sub（左の画素との差）
        let line = &pixels[y * width..(y + 1) * width];
        let mut left = [0u8; 3];
        for &p in line {
            let rgb = [(p >> 16) as u8, (p >> 8) as u8, p as u8];
            for i in 0..3 {
                row.push(rgb[i].wrapping_sub(left[i]));
            }
            left = rgb;
        }
        adler.update(&row);
        deflate.feed(&row);
    }
    let mut zlib = Vec::from([0x78, 0x01]);
    zlib.extend(deflate.finish());
    zlib.extend(adler.finish().to_be_bytes());

    let mut out = Vec::from(*b"\x89PNG\r\n\x1a\n");
    let mut header = Vec::new();
    header.extend((width as u32).to_be_bytes());
    header.extend((height as u32).to_be_bytes());
    header.extend([8, 2, 0, 0, 0]); // 8bit、RGB
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &zlib);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend(kind);
    out.extend(data);
    let crc = crc32(&out[start..]);
    out.extend(crc.to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

struct Adler {
    a: u32,
    b: u32,
}

impl Adler {
    fn new() -> Self {
        Self { a: 1, b: 0 }
    }

    fn update(&mut self, data: &[u8]) {
        for &byte in data {
            self.a = (self.a + byte as u32) % 65521;
            self.b = (self.b + self.a) % 65521;
        }
    }

    fn finish(&self) -> u32 {
        (self.b << 16) | self.a
    }
}

const LENGTH_BASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LENGTH_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];

struct Deflate {
    out: Vec<u8>,
    acc: u32,
    bits: u32,
    previous: Option<u8>, // 直前の 1 バイト（行をまたいで続けられる）
    run: usize,           // いま続いている同じ値の数（previous と同じ値で、まだ出力していないもの）
}

impl Deflate {
    fn new() -> Self {
        let mut deflate = Self { out: Vec::new(), acc: 0, bits: 0, previous: None, run: 0 };
        deflate.put(1, 1); // 最後のブロック
        deflate.put(1, 2); // 固定ハフマン
        deflate
    }

    fn put(&mut self, value: u32, bits: u32) {
        self.acc |= value << self.bits;
        self.bits += bits;
        while self.bits >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.bits -= 8;
        }
    }

    // ハフマン符号は上位の bit から書く
    fn code(&mut self, code: u32, bits: u32) {
        let mut reversed = 0;
        for i in 0..bits {
            reversed |= ((code >> i) & 1) << (bits - 1 - i);
        }
        self.put(reversed, bits);
    }

    fn literal(&mut self, byte: u8) {
        let v = byte as u32;
        if v <= 143 {
            self.code(0x30 + v, 8);
        } else {
            self.code(0x190 + (v - 144), 9);
        }
    }

    fn end_run(&mut self) {
        // 値が前の 1 バイトと同じ間は、距離 1 の一致にする。短いものは文字のまま出す
        let (mut run, byte) = (self.run, self.previous.unwrap_or(0));
        self.run = 0;
        while run >= 3 {
            let len = run.min(258);
            let index = LENGTH_BASE.iter().rposition(|&base| base as usize <= len).unwrap_or(0);
            let symbol = 257 + index as u32;
            if symbol <= 279 {
                self.code(symbol - 256, 7);
            } else {
                self.code(0xC0 + (symbol - 280), 8);
            }
            self.put((len - LENGTH_BASE[index] as usize) as u32, LENGTH_EXTRA[index] as u32);
            self.code(0, 5); // 距離 1
            run -= len;
        }
        for _ in 0..run {
            self.literal(byte);
        }
    }

    fn feed(&mut self, data: &[u8]) {
        for &byte in data {
            if self.previous == Some(byte) && self.run > 0 {
                self.run += 1;
                continue;
            }
            if self.previous == Some(byte) {
                // 前の 1 バイトは出力済み。この 1 バイトから、一致の候補にする
                self.run = 1;
                continue;
            }
            self.end_run();
            self.literal(byte);
            self.previous = Some(byte);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.end_run();
        self.code(0, 7); // ブロックの終わり（256）
        if self.bits > 0 {
            let rest = self.acc as u8;
            self.out.push(rest);
        }
        self.out
    }
}
