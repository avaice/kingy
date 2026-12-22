//! ストリームの圧縮を、少しずつ解く
use crate::object::is_space;
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use fetch::inflate::{Format, Inflate};

/// まとめて持つときの、解いた後の大きさの上限（アプリが使えるメモリは 256 MB まで）
pub const MAX_OUT: usize = 64 << 20;

/// 1 つの圧縮。受け取った分だけ解いて、out に渡す。途中で壊れていても、読めた所までを渡す
pub trait Stage {
    fn feed(&mut self, data: &[u8], out: &mut dyn FnMut(&[u8]));
    /// データの終わり
    fn end(&mut self, _out: &mut dyn FnMut(&[u8])) {}
}

pub type Stages = Vec<Box<dyn Stage>>;

/// 順に解いて sink に渡す。sink が false を返したら（もう要らなければ）、false を返す
pub fn feed(stages: &mut [Box<dyn Stage>], data: &[u8], sink: &mut dyn FnMut(&[u8]) -> bool) -> bool {
    let Some((first, rest)) = stages.split_first_mut() else { return sink(data) };
    let mut more = true;
    first.feed(data, &mut |data| more = more && feed(rest, data, sink));
    more
}

pub fn end(stages: &mut [Box<dyn Stage>], sink: &mut dyn FnMut(&[u8]) -> bool) {
    let Some((first, rest)) = stages.split_first_mut() else { return };
    let mut more = true;
    first.end(&mut |data| more = more && feed(rest, data, sink));
    if more {
        end(rest, sink);
    }
}

pub struct Flate {
    inflate: Inflate,
    raw: bool,
    over: bool,
    held: Option<Vec<u8>>, // まだ何も出ていなければ、受け取った分（頭が壊れていたら読み直す）
}

impl Flate {
    pub fn new() -> Flate {
        Flate { inflate: Inflate::new(Format::Zlib), raw: false, over: false, held: Some(Vec::new()) }
    }

    fn retry(&mut self, out: &mut dyn FnMut(&[u8])) {
        let Some(held) = self.held.take().filter(|_| !self.raw) else { return };
        (self.inflate, self.raw, self.over) = (Inflate::new(Format::Raw), true, false);
        self.feed(held.get(2..).unwrap_or(&[]), out);
    }
}

impl Stage for Flate {
    fn feed(&mut self, mut data: &[u8], out: &mut dyn FnMut(&[u8])) {
        if self.over {
            return;
        }
        let mut head = [0; 2];
        let mut fresh = false;
        if let Some(held) = &mut self.held {
            if held.is_empty() {
                let start = data.iter().position(|b| !matches!(b, b'\r' | b'\n')).unwrap_or(data.len());
                data = &data[start..];
            }
            // 頭の 2 byte は、揃ってから調べる
            let before = held.len();
            held.extend_from_slice(data);
            if held.len() < 2 {
                return;
            }
            if before < 2 {
                (fresh, data) = (true, &data[2 - before..]);
                head.copy_from_slice(&held[..2]);
            }
        }
        let mut some = false;
        let mut plain = |plain: &[u8]| {
            some |= !plain.is_empty();
            out(plain);
        };
        let first = if fresh { self.inflate.feed(&head, &mut plain) } else { Ok(0) };
        let result = first.and_then(|_| self.inflate.feed(data, &mut plain));
        if some {
            self.held = None;
        }
        self.over = result.is_err() || self.inflate.is_done();
        if self.over {
            self.retry(out);
        }
    }

    fn end(&mut self, out: &mut dyn FnMut(&[u8])) {
        self.retry(out);
    }
}

pub struct Lzw {
    early: bool,
    bits: u32,
    held: u32,
    width: u32,
    table: Vec<(u16, u8, u16)>, // 258 からの番号ごとの（前の番号, 最後の文字, 長さ）
    last: Option<u16>,
    over: bool,
}

impl Lzw {
    pub fn new(early: bool) -> Lzw {
        Lzw { early, bits: 0, held: 0, width: 9, table: Vec::new(), last: None, over: false }
    }

    // 番号の表す文字を、out の後ろに足す
    fn spell(&self, code: u16, out: &mut Vec<u8>) -> u8 {
        let length = if code < 256 { 1 } else { usize::from(self.table[usize::from(code) - 258].2) };
        let start = out.len();
        out.resize(start + length, 0);
        let mut code = code;
        for at in (start..start + length).rev() {
            if code < 256 {
                out[at] = code as u8;
            } else {
                let (before, last, _) = self.table[usize::from(code) - 258];
                out[at] = last;
                code = before;
            }
        }
        out[start]
    }
}

impl Stage for Lzw {
    fn feed(&mut self, data: &[u8], out: &mut dyn FnMut(&[u8])) {
        let mut text = Vec::new();
        for &b in data {
            if self.over {
                break;
            }
            self.bits = self.bits << 8 | u32::from(b);
            self.held += 8;
            if self.held < self.width {
                continue;
            }
            self.held -= self.width;
            let code = (self.bits >> self.held & ((1 << self.width) - 1)) as u16;
            if code == 256 {
                self.table.clear();
                (self.width, self.last) = (9, None);
                continue;
            }
            let next = 258 + self.table.len() as u16;
            let known = code < 256 || (258..next).contains(&code);
            let first = match self.last {
                _ if known => self.spell(code, &mut text),
                // 今から足す番号。前の列に、その 1 文字目を足したもの
                Some(last) if code == next => {
                    let first = self.spell(last, &mut text);
                    text.push(first);
                    first
                }
                _ => {
                    self.over = true;
                    break;
                }
            };
            if let Some(last) = self.last
                && next < 4096
            {
                let length = if last < 256 { 1 } else { self.table[usize::from(last) - 258].2 };
                self.table.push((last, first, length + 1));
            }
            self.last = Some(code);
            self.width = match 258 + self.table.len() + usize::from(self.early) {
                0..=511 => 9,
                512..=1023 => 10,
                1024..=2047 => 11,
                _ => 12,
            };
            if text.len() > 32 << 10 {
                out(&text);
                text.clear();
            }
        }
        out(&text);
    }
}

#[derive(Default)]
pub struct Hex {
    high: Option<u8>,
    over: bool,
}

impl Stage for Hex {
    fn feed(&mut self, data: &[u8], out: &mut dyn FnMut(&[u8])) {
        let mut plain = Vec::with_capacity(data.len() / 2 + 1);
        for &b in data {
            self.over |= b == b'>';
            if self.over {
                break;
            }
            let Some(v) = (b as char).to_digit(16) else { continue };
            match self.high.take() {
                Some(h) => plain.push(h << 4 | v as u8),
                None => self.high = Some(v as u8),
            }
        }
        out(&plain);
    }

    fn end(&mut self, out: &mut dyn FnMut(&[u8])) {
        if let Some(h) = self.high.take() {
            out(&[h << 4]);
        }
    }
}

pub fn ascii_hex(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut hex = Hex::default();
    hex.feed(data, &mut |part| out.extend_from_slice(part));
    hex.end(&mut |part| out.extend_from_slice(part));
    out
}

pub struct Ascii85 {
    group: [u32; 5],
    n: usize,
    start: bool, // まだ「<~」があってもよい所
    over: bool,
}

impl Ascii85 {
    pub fn new() -> Ascii85 {
        Ascii85 { group: [84; 5], n: 0, start: true, over: false }
    }

    fn flush(&mut self, out: &mut Vec<u8>) {
        let value = self.group.iter().fold(0u32, |v, &d| v.wrapping_mul(85).wrapping_add(d));
        out.extend_from_slice(&value.to_be_bytes()[..self.n - 1]);
        (self.group, self.n) = ([84; 5], 0);
    }
}

impl Stage for Ascii85 {
    fn feed(&mut self, data: &[u8], out: &mut dyn FnMut(&[u8])) {
        let mut plain = Vec::with_capacity(data.len());
        for &b in data {
            if self.over || is_space(b) {
                continue;
            }
            match b {
                b'~' if self.start && self.n == 1 && self.group[0] == u32::from(b'<' - b'!') => {
                    (self.group, self.n) = ([84; 5], 0);
                }
                b'~' => self.over = true,
                b'z' if self.n == 0 => plain.extend_from_slice(&[0; 4]),
                b'!'..=b'u' => {
                    self.group[self.n] = u32::from(b - b'!');
                    self.n += 1;
                    if self.n == 5 {
                        self.flush(&mut plain);
                    }
                }
                _ => {}
            }
            self.start = self.start && self.n == 1;
        }
        out(&plain);
    }

    fn end(&mut self, out: &mut dyn FnMut(&[u8])) {
        if self.n > 1 {
            let mut plain = Vec::new();
            self.flush(&mut plain);
            out(&plain);
        }
    }
}

#[derive(Default)]
pub struct RunLength {
    copy: usize,   // そのまま写す残り
    repeat: usize, // 次の文字を並べる数
    over: bool,
}

impl Stage for RunLength {
    fn feed(&mut self, mut data: &[u8], out: &mut dyn FnMut(&[u8])) {
        while !self.over && !data.is_empty() {
            if self.copy > 0 {
                let (now, rest) = data.split_at(self.copy.min(data.len()));
                self.copy -= now.len();
                data = rest;
                out(now);
                continue;
            }
            let b = data[0];
            data = &data[1..];
            if self.repeat > 0 {
                out(&[b; 128][..core::mem::take(&mut self.repeat)]);
                continue;
            }
            match b {
                0..=127 => self.copy = usize::from(b) + 1,
                128 => self.over = true,
                _ => self.repeat = 257 - usize::from(b),
            }
        }
    }
}

pub struct Predictor {
    kind: i64,
    colors: usize,
    bits: usize,
    columns: usize,
    line: Vec<u8>, // 集めている行
    above: Vec<u8>,
}

impl Predictor {
    pub fn new(kind: i64, colors: usize, bits: usize, columns: usize) -> Predictor {
        let row = (colors * bits * columns).div_ceil(8);
        Predictor { kind, colors, bits, columns, line: Vec::new(), above: vec![0; row] }
    }

    fn row(&mut self, out: &mut dyn FnMut(&[u8])) {
        let step = (self.colors * self.bits).div_ceil(8);
        let line = &mut self.line;
        if self.kind == 2 {
            match self.bits {
                8 => (step..line.len()).for_each(|i| line[i] = line[i].wrapping_add(line[i - step])),
                16 => {
                    for i in (step..line.len().saturating_sub(1)).step_by(2) {
                        let before = u16::from_be_bytes([line[i - step], line[i - step + 1]]);
                        let value = u16::from_be_bytes([line[i], line[i + 1]]).wrapping_add(before);
                        line[i..i + 2].copy_from_slice(&value.to_be_bytes());
                    }
                }
                bits @ (1 | 2 | 4) => {
                    let mut last = vec![0u8; self.colors];
                    let mask = (1u8 << bits) - 1;
                    for i in 0..self.columns * self.colors {
                        let (at, shift) = (i * bits / 8, 8 - bits - i * bits % 8);
                        let Some(b) = line.get_mut(at) else { break };
                        let value = (*b >> shift & mask).wrapping_add(last[i % self.colors]) & mask;
                        *b = *b & !(mask << shift) | value << shift;
                        last[i % self.colors] = value;
                    }
                }
                _ => {}
            }
            out(line);
            line.clear();
            return;
        }
        // PNG の形。行の頭に、上や左との差の取り方がある
        line.resize(self.above.len() + 1, 0);
        let kind = line[0];
        let (line, above) = (&mut line[1..], &self.above[..]);
        let left = |line: &[u8], i: usize| if i >= step { line[i - step] } else { 0 };
        match kind {
            1 => (step..line.len()).for_each(|i| line[i] = line[i].wrapping_add(line[i - step])),
            2 => line.iter_mut().zip(above).for_each(|(v, a)| *v = v.wrapping_add(*a)),
            3 => {
                for i in 0..line.len() {
                    let add = (u16::from(left(line, i)) + u16::from(above[i])) / 2;
                    line[i] = line[i].wrapping_add(add as u8);
                }
            }
            4 => {
                for i in 0..line.len() {
                    let (left, up, corner) = (left(line, i), above[i], left(above, i));
                    let (a, b, c) = (i16::from(left), i16::from(up), i16::from(corner));
                    let near = [(b - c).abs(), (a - c).abs(), (a + b - 2 * c).abs()];
                    let add = if near[0] <= near[1] && near[0] <= near[2] {
                        left
                    } else if near[1] <= near[2] {
                        up
                    } else {
                        corner
                    };
                    line[i] = line[i].wrapping_add(add);
                }
            }
            _ => {}
        }
        out(line);
        self.above.copy_from_slice(line);
        self.line.clear();
    }
}

impl Stage for Predictor {
    fn feed(&mut self, mut data: &[u8], out: &mut dyn FnMut(&[u8])) {
        let whole = self.above.len() + usize::from(self.kind != 2);
        while !data.is_empty() {
            let (now, rest) = data.split_at((whole - self.line.len()).min(data.len()));
            self.line.extend_from_slice(now);
            data = rest;
            if self.line.len() == whole {
                self.row(out);
            }
        }
    }

    fn end(&mut self, out: &mut dyn FnMut(&[u8])) {
        if !self.line.is_empty() {
            self.row(out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // どこで切って渡しても、同じになる
    fn check(make: &dyn Fn() -> Box<dyn Stage>, data: &[u8], expected: &[u8]) {
        for size in 1..=data.len() {
            let mut stages = vec![make()];
            let mut out = Vec::new();
            let mut sink = |part: &[u8]| {
                out.extend_from_slice(part);
                true
            };
            data.chunks(size).for_each(|part| assert!(feed(&mut stages, part, &mut sink)));
            end(&mut stages, &mut sink);
            assert_eq!(out, expected, "{size}");
        }
    }

    #[test]
    fn decoders() {
        check(&|| Box::new(Ascii85::new()), b"<~87cURD]i,\"Ebo80~>", b"Hello World!");
        check(&|| Box::new(Hex::default()), b"48 65 6C6c 6F7>", b"Hellop");
        check(&|| Box::new(RunLength::default()), &[2, b'a', b'b', b'c', 254, b'x', 128], b"abcxxx");
        // ISO 32000 の例
        check(
            &|| Box::new(Lzw::new(true)),
            &[0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01],
            &[45, 45, 45, 45, 45, 65, 45, 45, 45, 66],
        );
        // 頭が壊れた zlib（中身は無圧縮の「ab」）
        check(&|| Box::new(Flate::new()), &[0, 0, 1, 2, 0, 0xFD, 0xFF, b'a', b'b'], b"ab");
        // 左との差、上との差、途中で切れた行
        check(&|| Box::new(Predictor::new(15, 1, 8, 3)), &[1, 1, 1, 1, 2, 1, 1, 1, 0, 9], &[1, 2, 3, 2, 3, 4, 9, 0, 0]);
    }
}
