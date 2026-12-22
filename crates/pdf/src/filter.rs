//! ストリームの圧縮を解く
use alloc::vec;
use alloc::vec::Vec;
use fetch::inflate::{Format, Inflate};

/// 解いた後の大きさの上限（アプリが使えるメモリは 256 MB まで）
pub const MAX_OUT: usize = 64 << 20;

// 途中で壊れていても、読めた所までを返す
pub fn flate(data: &[u8]) -> Vec<u8> {
    let read = |format, data: &[u8]| {
        let mut out: Vec<u8> = Vec::new();
        let mut inflate = Inflate::new(format);
        for part in data.chunks(16 << 10) {
            let result = inflate.feed(part, &mut |plain| {
                if out.len() + plain.len() <= MAX_OUT {
                    if out.capacity() < out.len() + plain.len() {
                        // 2 倍ずつ、上限を超えないように広げる
                        out.reserve_exact(out.len().max(64 << 10).min(MAX_OUT - out.len()));
                    }
                    out.extend_from_slice(plain);
                }
            });
            if result.is_err() || inflate.is_done() {
                break;
            }
        }
        out
    };
    let start = data.iter().position(|b| !matches!(b, b'\r' | b'\n')).unwrap_or(0);
    let out = read(Format::Zlib, &data[start..]);
    if out.is_empty() && data.len() > start + 2 { read(Format::Raw, &data[start + 2..]) } else { out }
}

pub fn lzw(data: &[u8], early: bool) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    // 番号ごとの（出力の中の場所, 長さ）
    let mut table: Vec<(usize, usize)> = Vec::new();
    let (mut bits, mut held, mut width) = (0u32, 0u32, 9);
    let mut last: Option<(usize, usize)> = None;
    for &b in data {
        bits = bits << 8 | u32::from(b);
        held += 8;
        if held < width {
            continue;
        }
        held -= width;
        let code = (bits >> held & ((1 << width) - 1)) as usize;
        match code {
            256 => {
                table.clear();
                width = 9;
                last = None;
                continue;
            }
            257 => break,
            _ => {}
        }
        let at = out.len();
        match (code, last) {
            (0..=255, _) => out.push(code as u8),
            (_, Some((from, len))) => {
                let (from, len) = match table.get(code - 258) {
                    Some(&entry) => entry,
                    None if code - 258 == table.len() => (from, len + 1),
                    None => break,
                };
                for i in from..from + len {
                    out.push(out[i]);
                }
            }
            _ => break,
        }
        if out.len() > MAX_OUT {
            break;
        }
        // 前の列に今の 1 文字目を足したもの（出力の中で続いている）
        if let Some((from, len)) = last
            && table.len() < 4096 - 258
        {
            table.push((from, len + 1));
        }
        last = Some((at, out.len() - at));
        width = match 258 + table.len() + usize::from(early) {
            0..=511 => 9,
            512..=1023 => 10,
            1024..=2047 => 11,
            _ => 12,
        };
    }
    out
}

pub fn ascii_hex(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut high = None;
    for &b in data.iter().take_while(|&&b| b != b'>') {
        let Some(v) = (b as char).to_digit(16) else { continue };
        match high.take() {
            Some(h) => out.push((h << 4 | v) as u8),
            None => high = Some(v),
        }
    }
    out.extend(high.map(|h| (h << 4) as u8));
    out
}

pub fn ascii85(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut group = [84u32; 5];
    let mut n = 0;
    let mut flush = |group: &[u32; 5], n: usize| {
        let value = group.iter().fold(0u32, |v, &d| v.wrapping_mul(85).wrapping_add(d));
        out.extend_from_slice(&value.to_be_bytes()[..n - 1]);
    };
    for &b in data.strip_prefix(b"<~").unwrap_or(data) {
        match b {
            b'~' => break,
            b'z' if n == 0 => flush(&[0; 5], 5),
            b'!'..=b'u' => {
                group[n] = u32::from(b - b'!');
                n += 1;
                if n == 5 {
                    flush(&group, 5);
                    (group, n) = ([84; 5], 0);
                }
            }
            _ => {}
        }
    }
    if n > 1 {
        flush(&group, n);
    }
    out
}

pub fn run_length(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(&n) = data.get(at) {
        at += 1;
        match n {
            0..=127 => {
                let end = (at + usize::from(n) + 1).min(data.len());
                out.extend_from_slice(&data[at..end]);
                at = end;
            }
            128 => break,
            _ => {
                let Some(&b) = data.get(at) else { break };
                out.resize(out.len() + 257 - usize::from(n), b);
                at += 1;
            }
        }
        if out.len() > MAX_OUT {
            break;
        }
    }
    out
}

pub struct Predictor {
    pub kind: i64,
    pub colors: usize,
    pub bits: usize,
    pub columns: usize,
}

pub fn predict(mut data: Vec<u8>, p: &Predictor) -> Vec<u8> {
    let row = (p.colors * p.bits * p.columns).div_ceil(8);
    let step = (p.colors * p.bits).div_ceil(8).max(1);
    if p.kind < 2 || row == 0 {
        return data;
    }
    if p.kind == 2 {
        for line in data.chunks_mut(row) {
            match p.bits {
                8 => (step..line.len()).for_each(|i| line[i] = line[i].wrapping_add(line[i - step])),
                16 => {
                    for i in (step..line.len().saturating_sub(1)).step_by(2) {
                        let before = u16::from_be_bytes([line[i - step], line[i - step + 1]]);
                        let value = u16::from_be_bytes([line[i], line[i + 1]]).wrapping_add(before);
                        line[i..i + 2].copy_from_slice(&value.to_be_bytes());
                    }
                }
                bits @ (1 | 2 | 4) => {
                    let mut last = vec![0u8; p.colors];
                    let mask = (1u8 << bits) - 1;
                    for i in 0..p.columns * p.colors {
                        let (at, shift) = (i * bits / 8, 8 - bits - i * bits % 8);
                        let Some(b) = line.get_mut(at) else { break };
                        let value = (*b >> shift & mask).wrapping_add(last[i % p.colors]) & mask;
                        *b = *b & !(mask << shift) | value << shift;
                        last[i % p.colors] = value;
                    }
                }
                _ => {}
            }
        }
        return data;
    }
    // 行の頭の 1 バイトを詰めながら、同じ所に書いていく（書く所は、読む所より後ろにならない）
    let rows = data.len().div_ceil(row + 1);
    if data.len() < rows * (row + 1) {
        data.reserve_exact(rows * (row + 1) - data.len());
        data.resize(rows * (row + 1), 0);
    }
    for y in 0..rows {
        let (from, at) = (y * (row + 1), y * row);
        let kind = data[from];
        for i in at..at + row {
            let left = if i >= at + step { data[i - step] } else { 0 };
            let up = if y > 0 { data[i - row] } else { 0 };
            let corner = if y > 0 && i >= at + step { data[i - row - step] } else { 0 };
            let add = match kind {
                1 => left,
                2 => up,
                3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
                4 => {
                    let p = i16::from(left) + i16::from(up) - i16::from(corner);
                    let (a, b, c) =
                        ((p - i16::from(left)).abs(), (p - i16::from(up)).abs(), (p - i16::from(corner)).abs());
                    if a <= b && a <= c {
                        left
                    } else if b <= c {
                        up
                    } else {
                        corner
                    }
                }
                _ => 0,
            };
            data[i] = data[from + 1 + i - at].wrapping_add(add);
        }
    }
    data.truncate(rows * row);
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoders() {
        assert_eq!(ascii85(b"<~87cURD]i,\"Ebo80~>"), b"Hello World!");
        assert_eq!(ascii_hex(b"48 65 6C6c 6F7>"), b"Hellop");
        assert_eq!(run_length(&[2, b'a', b'b', b'c', 254, b'x', 128]), b"abcxxx");
        // ISO 32000 の例
        assert_eq!(
            lzw(&[0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01], true),
            [45, 45, 45, 45, 45, 65, 45, 45, 45, 66]
        );
    }
}
