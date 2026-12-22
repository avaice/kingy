//! 日本語の字の番号（Adobe-Japan1 の CID）と、JIS・Unicode との対応。
//! JIS X 0208 の並びの所だけを扱う（表を持たず、規則から求める）
use alloc::collections::BTreeMap;
use fetch::encoding::{Decoder, Encoding};

// JIS X 0208 の区点（0x2121〜）と CID。(最初の JIS, 数, 最初の CID)。第 1 水準と第 2 水準は式で求める
const ROWS: [(u16, u16, u16); 14] = [
    (0x2121, 94, 633),
    (0x2221, 14, 727),
    (0x223A, 8, 741),
    (0x224A, 7, 749),
    (0x225C, 15, 756),
    (0x2272, 8, 771),
    (0x227E, 1, 779),
    (0x2330, 10, 780),
    (0x2341, 26, 790),
    (0x2361, 26, 816),
    (0x2421, 83, 842),
    (0x2521, 86, 925),
    (0x2621, 24, 1011),
    (0x2641, 24, 1035),
];
const ROWS_LATER: [(u16, u16, u16); 5] =
    [(0x2721, 33, 1059), (0x2751, 33, 1092), (0x2D21, 30, 7555), (0x7421, 4, 7474), (0x7425, 2, 8284)];

fn rows() -> impl Iterator<Item = &'static (u16, u16, u16)> {
    ROWS.iter().chain(&ROWS_LATER)
}

/// JIS X 0208 の符号から CID
pub fn from_jis(jis: u16) -> Option<u16> {
    let (row, cell) = (jis >> 8, (jis & 0xFF).checked_sub(0x21).filter(|c| *c < 94)?);
    match row {
        0x30..=0x4F => Some(1125 + (row - 0x30) * 94 + cell).filter(|&cid| cid < 4090),
        0x50..=0x73 => Some(4090 + (row - 0x50) * 94 + cell),
        _ => rows().find(|(first, n, _)| jis >= *first && jis - first < *n).map(|(first, _, cid)| cid + jis - first),
    }
}

fn to_jis(cid: u16) -> Option<u16> {
    let kanji = |row: u16, index: u16| Some((row + index / 94) << 8 | (0x21 + index % 94));
    match cid {
        1125..=4089 => kanji(0x30, cid - 1125),
        4090..=7473 => kanji(0x50, cid - 4090),
        _ => rows().find(|(_, n, first)| cid >= *first && cid - first < *n).map(|(jis, _, first)| jis + cid - first),
    }
}

/// 文字コードの列を 1 字読む
pub fn decode(encoding: Encoding, bytes: &[u8]) -> Option<char> {
    let mut found = None;
    let mut sink = |s: &str| {
        for c in s.chars() {
            found.get_or_insert(c);
        }
    };
    let mut decoder = Decoder::new(encoding);
    decoder.feed(bytes, &mut sink);
    decoder.finish(&mut sink);
    found.filter(|&c| c != '\u{FFFD}')
}

fn jis_char(jis: u16) -> Option<char> {
    decode(Encoding::EucJp, &[(jis >> 8) as u8 | 0x80, jis as u8 | 0x80])
}

/// CID の字。縦書き用の形は、横書きの字にする
pub fn unicode(cid: u16) -> Option<char> {
    match cid {
        1..=94 => char::from_u32(0x1F + u32::from(cid)).map(|c| if c == '\\' { '¥' } else { c }),
        231..=325 => char::from_u32(0x20 + u32::from(cid - 231)).map(|c| if c == '\\' { '¥' } else { c }),
        327..=389 => char::from_u32(0xFF61 + u32::from(cid - 327)),
        _ => jis_char(to_jis(horizontal(cid))?),
    }
}

/// シフト JIS の符号から CID。half なら英数字は半角の字
pub fn from_sjis(code: u32, half: bool) -> Option<u16> {
    let code = u16::try_from(code).ok()?;
    match code {
        0x20..=0x7E => return Some(if half { 231 } else { 1 } + code - 0x20),
        0xA0..=0xDF => return Some(326 + code - 0xA0),
        _ => {}
    }
    let (high, low) = (code >> 8, code & 0xFF);
    let row = match high {
        0x81..=0x9F => (high - 0x81) * 2,
        0xE0..=0xEF => (high - 0xC1) * 2,
        _ => return None,
    };
    let (row, cell) = match low {
        0x40..=0x7E => (row, low - 0x40),
        0x80..=0x9E => (row, low - 0x41),
        0x9F..=0xFC => (row + 1, low - 0x9F),
        _ => return None,
    };
    from_jis((0x21 + row) << 8 | (0x21 + cell))
}

/// Unicode から CID を引く表
pub fn table() -> BTreeMap<char, u16> {
    let mut table = BTreeMap::new();
    let kanji = (0x30..=0x73u16).map(|row| (row << 8 | 0x21, 94));
    for (first, count) in rows().map(|&(first, count, _)| (first, count)).chain(kanji) {
        for jis in first..first + count {
            if let (Some(cid), Some(c)) = (from_jis(jis), jis_char(jis)) {
                table.entry(c).or_insert(cid);
            }
        }
    }
    for cid in (1..=94).chain(327..=389) {
        if let Some(c) = unicode(cid) {
            table.entry(c).or_insert(cid);
        }
    }
    // 符号化方式によって割り当ての違う記号
    for (c, cid) in [('\\', 97), ('〜', 665), ('～', 665), ('−', 693), ('－', 693), ('‖', 666), ('∥', 666)] {
        table.insert(c, cid);
    }
    table
}

// 縦書き用の形。(最初の JIS, 数, 最初の CID)
const VERTICAL: [(u16, u16, u16); 27] = [
    (0x2122, 2, 7887),
    (0x2131, 2, 7889),
    (0x213C, 3, 7891),
    (0x2141, 5, 7894),
    (0x214A, 18, 7899),
    (0x2161, 1, 7917),
    (0x2421, 1, 7918),
    (0x2423, 1, 7919),
    (0x2425, 1, 7920),
    (0x2427, 1, 7921),
    (0x2429, 1, 7922),
    (0x2443, 1, 7923),
    (0x2463, 1, 7924),
    (0x2465, 1, 7925),
    (0x2467, 1, 7926),
    (0x246E, 1, 7927),
    (0x2521, 1, 7928),
    (0x2523, 1, 7929),
    (0x2525, 1, 7930),
    (0x2527, 1, 7931),
    (0x2529, 1, 7932),
    (0x2543, 1, 7933),
    (0x2563, 1, 7934),
    (0x2565, 1, 7935),
    (0x2567, 1, 7936),
    (0x256E, 1, 7937),
    (0x2575, 2, 7938),
];

/// 横書きの CID を、縦書き用の形の CID にする
pub fn vertical(cid: u16) -> u16 {
    let Some(jis) = to_jis(cid) else { return cid };
    VERTICAL
        .iter()
        .find(|(first, n, _)| jis >= *first && jis - first < *n)
        .map_or(cid, |(first, _, to)| to + jis - first)
}

fn horizontal(cid: u16) -> u16 {
    let found = VERTICAL.iter().find(|(_, n, first)| cid >= *first && cid - first < *n);
    found.and_then(|(jis, _, first)| from_jis(jis + cid - first)).unwrap_or(cid)
}
