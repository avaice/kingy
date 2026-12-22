//! FAX の圧縮（ITU-T T.4 の 1 次元と 2 次元、T.6）
use crate::bits::{Bitmap, Bits};
use alloc::vec;
use alloc::vec::Vec;

const WHITE: &str = "00110101 000111 0111 1000 1011 1100 1110 1111 10011 10100 00111 01000 001000 000011 110100 110101 \
    101010 101011 0100111 0001100 0001000 0010111 0000011 0000100 0101000 0101011 0010011 0100100 0011000 00000010 \
    00000011 00011010 00011011 00010010 00010011 00010100 00010101 00010110 00010111 00101000 00101001 00101010 \
    00101011 00101100 00101101 00000100 00000101 00001010 00001011 01010010 01010011 01010100 01010101 00100100 \
    00100101 01011000 01011001 01011010 01011011 01001010 01001011 00110010 00110011 00110100 \
    11011 10010 010111 0110111 00110110 00110111 01100100 01100101 01101000 01100111 011001100 011001101 011010010 \
    011010011 011010100 011010101 011010110 011010111 011011000 011011001 011011010 011011011 010011000 010011001 \
    010011010 011000 010011011";
const BLACK: &str = "0000110111 010 11 10 011 0011 0010 00011 000101 000100 0000100 0000101 0000111 00000100 00000111 \
    000011000 0000010111 0000011000 0000001000 00001100111 00001101000 00001101100 00000110111 00000101000 \
    00000010111 00000011000 000011001010 000011001011 000011001100 000011001101 000001101000 000001101001 \
    000001101010 000001101011 000011010010 000011010011 000011010100 000011010101 000011010110 000011010111 \
    000001101100 000001101101 000011011010 000011011011 000001010100 000001010101 000001010110 000001010111 \
    000001100100 000001100101 000001010010 000001010011 000000100100 000000110111 000000111000 000000100111 \
    000000101000 000001011000 000001011001 000000101011 000000101100 000001011010 000001100110 000001100111 \
    0000001111 000011001000 000011001001 000001011011 000000110011 000000110100 000000110101 0000001101100 \
    0000001101101 0000001001010 0000001001011 0000001001100 0000001001101 0000001110010 0000001110011 0000001110100 \
    0000001110101 0000001110110 0000001110111 0000001010010 0000001010011 0000001010100 0000001010101 0000001011010 \
    0000001011011 0000001100100 0000001100101";
// どちらの色にも使う、1792 から 64 刻みの長さ
const LONG: &str = "00000001000 00000001100 00000001101 000000010010 000000010011 000000010100 000000010101 \
    000000010110 000000010111 000000011100 000000011101 000000011110 000000011111";
const WIDEST: usize = 13; // いちばん長い符号のビット数

// 次の 13 ビットから、（長さ, 符号のビット数）を引く表。ビット数が 0 なら、ない符号
fn table(codes: &str) -> Vec<(u16, u8)> {
    let mut out = vec![(0, 0); 1 << WIDEST];
    let long = LONG.split(' ').enumerate().map(|(i, code)| (1792 + i * 64, code));
    let runs = codes.split(' ').enumerate().map(|(i, code)| (if i < 64 { i } else { (i - 63) * 64 }, code));
    for (run, code) in runs.chain(long) {
        let first = usize::from_str_radix(code, 2).unwrap_or(0) << (WIDEST - code.len());
        out[first..first + (1 << (WIDEST - code.len()))].fill((run as u16, code.len() as u8));
    }
    out
}

pub struct Params {
    pub k: i64, // 負なら T.6、0 なら 1 次元、正なら 1 次元と 2 次元が混ざる
    pub width: usize,
    pub height: Option<usize>, // 分からなければ、データの終わりまで
    pub align: bool,           // 行の頭が byte の境目に揃っている
}

const MAX_HEIGHT: usize = 1 << 16;

/// 読めた所までの絵（1 が黒）と、読んだ byte
pub fn decode(data: &[u8], p: &Params) -> (Bitmap, usize) {
    let tables = [table(WHITE), table(BLACK)];
    let mut bits = Bits::new(data);
    let mut out = Bitmap::new(p.width, p.height.unwrap_or(0));
    // 色の変わる所。最後に幅が並ぶ
    let (mut above, mut line): (Vec<usize>, Vec<usize>) = (vec![p.width; 2], Vec::new());
    let mut y = 0;
    while y < p.height.unwrap_or(MAX_HEIGHT) && !bits.is_over() {
        if p.align {
            bits.align();
        }
        // 行の終わりの印（0 が 11 個以上と 1）。続けて並べば、データの終わり
        let mut ends = 0;
        while let Some(length) = end_of_line(&bits, ends > 0 || p.k >= 0) {
            bits.at += length;
            ends += 1;
            // 1 次元か 2 次元かのビットは、並んだ印の間にもある
            if p.k > 0 && end_of_line(&Bits { data, at: bits.at + 1 }, false).is_some() {
                bits.at += 1;
            }
        }
        if ends > 1 || p.k < 0 && ends > 0 {
            break;
        }
        let flat = p.k == 0 || p.k > 0 && bits.read(1) == 1;
        line.clear();
        let good = if flat {
            one(&mut bits, &tables, p.width, &mut line)
        } else {
            two(&mut bits, &tables, p.width, &above, &mut line)
        };
        if !good {
            if p.k < 0 {
                break;
            }
            // 次の行の終わりの印まで飛ばす。壊れた行は、上の行と同じにする
            while !bits.is_over() && end_of_line(&bits, false).is_none() {
                bits.at += 1;
            }
            line.clone_from(&above);
        }
        line.push(p.width);
        line.push(p.width);
        if p.height.is_none() {
            out.height += 1;
            out.data.resize(out.height * out.stride, 0);
        }
        for pair in line.chunks_exact(2) {
            Bitmap::fill(out.row_mut(y), pair[0], pair[1].min(p.width));
        }
        core::mem::swap(&mut above, &mut line);
        y += 1;
    }
    if p.k < 0 && bits.peek(24) == 0x001001 {
        bits.at += 24;
    }
    (out, bits.at.div_ceil(8).min(data.len()))
}

// ここが行の終わりの印なら、その長さ。loose なら、前に余分な 0 があってもよい
fn end_of_line(bits: &Bits, loose: bool) -> Option<usize> {
    if bits.peek(11) != 0 {
        return None;
    }
    let most = if loose { 64 } else { 12 };
    let zeros = (11..most).find(|&n| Bits { data: bits.data, at: bits.at + n }.peek(1) == 1)?;
    Some(zeros + 1)
}

// 同じ色の続く長さ
fn run(bits: &mut Bits, table: &[(u16, u8)]) -> Option<usize> {
    let mut total = 0;
    loop {
        let (run, length) = table[bits.peek(WIDEST) as usize];
        if length == 0 || bits.is_over() {
            return None;
        }
        bits.at += usize::from(length);
        total += usize::from(run);
        if run < 64 {
            return Some(total);
        }
    }
}

fn one(bits: &mut Bits, tables: &[Vec<(u16, u8)>; 2], width: usize, line: &mut Vec<usize>) -> bool {
    let (mut at, mut black) = (0, false);
    while at < width {
        let Some(length) = run(bits, &tables[usize::from(black)]) else { return false };
        at = (at + length).min(width);
        line.push(at);
        black = !black;
    }
    true
}

// 上の行との違いで書かれた行
fn two(bits: &mut Bits, tables: &[Vec<(u16, u8)>; 2], width: usize, above: &[usize], line: &mut Vec<usize>) -> bool {
    let (mut at, mut black) = (0, false);
    let mut from = 0; // above の中で、次に見る所
    let mut started = false;
    while at < width {
        // 上の行で、今より右にある、同じ向きに色の変わる所
        while from >= 2 && above[from - 2] >= at {
            from -= 2;
        }
        if from % 2 != usize::from(black) {
            from = if from > 0 { from - 1 } else { from + 1 };
        }
        while above.get(from).is_some_and(|&x| x < width && (x < at || x == at && started)) {
            from += 2;
        }
        let edge = |i: usize| above.get(i).copied().unwrap_or(width);
        let b1 = edge(from);
        let code = bits.peek(7);
        let (length, shift) = match code {
            0b1000000.. => (1, 0),
            0b0110000..=0b0111111 => (3, 1),
            0b0100000..=0b0101111 => (3, -1),
            0b0010000..=0b0011111 => {
                bits.at += 3;
                for _ in 0..2 {
                    let Some(length) = run(bits, &tables[usize::from(black)]) else { return false };
                    at = (at + length).min(width);
                    line.push(at);
                    black = !black;
                }
                started = true;
                continue;
            }
            0b0001000..=0b0001111 => {
                bits.at += 4;
                at = edge(from + 1);
                started = true;
                continue;
            }
            0b0000110 | 0b0000111 => (6, 2),
            0b0000100 | 0b0000101 => (6, -2),
            0b0000011 => (7, 3),
            0b0000010 => (7, -3),
            _ => return false,
        };
        if bits.is_over() {
            return false;
        }
        bits.at += length;
        let to = (b1 as i64 + shift).clamp(at as i64, width as i64) as usize;
        line.push(to);
        at = to;
        black = !black;
        started = true;
    }
    true
}
