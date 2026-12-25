//! 文字列を符号に区切り、CID や Unicode にする表（CMap）
use crate::japan1;
use crate::object::{Lexer, Obj, Token};
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec::Vec;
use fetch::encoding::Encoding;

const MAX_SIZE: usize = 8 << 20; // 1 つの表の大きさ

/// 名前で決まっている符号化方式
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Known {
    Identity,
    Sjis { half: bool },
    Jis,
    Euc,
    Utf16,
    Other(Encoding), // 日本語でないもの。CID にはできない
}

#[derive(Default)]
pub struct CMap {
    pub known: Option<Known>,
    pub vertical: bool,
    spaces: Vec<(usize, u32, u32)>,    // 符号の長さ、範囲
    ranges: BTreeMap<u32, (u32, u32)>, // 最初の符号 →（最後の符号, 最初の CID）
    texts: BTreeMap<u32, Rc<[u16]>>,   // 符号 → UTF-16
    text_ranges: BTreeMap<u32, (u32, Rc<[u16]>)>,
    pub size: usize, // 使っているメモリの目安
}

// 表に入れたときに使うメモリの目安
fn weight(arg: &Obj) -> usize {
    match arg {
        Obj::Arr(items) => items.len() * 80,
        other => 40 + other.str().map_or(0, <[u8]>::len),
    }
}

fn code(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0, |v, &b| v << 8 | u32::from(b))
}

fn utf16(bytes: &[u8]) -> Rc<[u16]> {
    match bytes {
        &[b] => [u16::from(b)].into(),
        _ => bytes.chunks_exact(2).map(|b| u16::from_be_bytes([b[0], b[1]])).collect(),
    }
}

fn first_char(units: &[u16]) -> Option<char> {
    char::decode_utf16(units.iter().copied()).next()?.ok().filter(|&c| c != '\0')
}

impl CMap {
    pub fn named(name: &[u8]) -> Option<CMap> {
        let name = core::str::from_utf8(name).ok()?;
        let vertical = name == "V" || name.ends_with("-V");
        let stem = name.strip_suffix("-H").or_else(|| name.strip_suffix("-V")).unwrap_or(name);
        let known = match stem {
            "Identity" => Known::Identity,
            "90ms-RKSJ" | "90pv-RKSJ" => Known::Sjis { half: stem == "90ms-RKSJ" },
            "90msp-RKSJ" | "83pv-RKSJ" => Known::Sjis { half: false },
            "RKSJ" | "Ext-RKSJ" | "Add-RKSJ" => Known::Sjis { half: true },
            "H" | "V" | "Ext" | "Add" => Known::Jis,
            "EUC" => Known::Euc,
            "GB-EUC" | "GBK-EUC" | "GBKp-EUC" | "GBK2K" => Known::Other(Encoding::for_label(b"gb18030").ok()?),
            "B5pc" | "ETen-B5" | "ETenms-B5" => Known::Other(Encoding::for_label(b"big5").ok()?),
            "KSC-EUC" | "KSCms-UHC" | "KSCms-UHC-HW" => Known::Other(Encoding::for_label(b"euc-kr").ok()?),
            _ if stem.contains("UTF16") || stem.contains("UCS2") => Known::Utf16,
            _ => return None,
        };
        Some(CMap { known: Some(known), vertical, ..CMap::default() })
    }

    pub fn parse(data: &[u8], base: Option<CMap>) -> CMap {
        let mut map = base.unwrap_or_default();
        let mut lexer = Lexer::new(data, 0);
        let mut args: Vec<Obj> = Vec::new();
        while let Some(token) = lexer.next() {
            let word = match token {
                Token::Obj(obj) => {
                    if args.len() < 4096 {
                        args.push(obj);
                    }
                    continue;
                }
                Token::Word(word) => word,
            };
            if map.size > MAX_SIZE {
                break;
            }
            map.size += args.iter().map(weight).sum::<usize>();
            match word {
                b"usecmap" => {
                    if let Some(base) = args.last().and_then(Obj::name).and_then(CMap::named) {
                        (map.known, map.vertical) = (base.known, base.vertical);
                    }
                }
                b"def" => {
                    if let [.., Obj::Name(key), Obj::Int(value)] = &args[..]
                        && **key == *b"WMode"
                    {
                        map.vertical = *value == 1;
                    }
                }
                b"endcodespacerange" => {
                    for pair in args.chunks_exact(2) {
                        if let [Obj::Str(low), Obj::Str(high)] = pair {
                            map.spaces.push((low.len(), code(low), code(high)));
                        }
                    }
                }
                b"endcidrange" => {
                    for entry in args.chunks_exact(3) {
                        if let [Obj::Str(low), Obj::Str(high), Obj::Int(cid)] = entry {
                            map.ranges.insert(code(low), (code(high), *cid as u32));
                        }
                    }
                }
                b"endcidchar" => {
                    for entry in args.chunks_exact(2) {
                        if let [Obj::Str(at), Obj::Int(cid)] = entry {
                            map.ranges.insert(code(at), (code(at), *cid as u32));
                        }
                    }
                }
                b"endbfchar" => {
                    for entry in args.chunks_exact(2) {
                        if let [Obj::Str(at), Obj::Str(text)] = entry {
                            map.texts.insert(code(at), utf16(text));
                        }
                    }
                }
                b"endbfrange" => {
                    for entry in args.chunks_exact(3) {
                        match entry {
                            [Obj::Str(low), Obj::Str(high), Obj::Str(text)] => {
                                map.text_ranges.insert(code(low), (code(high), utf16(text)));
                            }
                            [Obj::Str(low), _, Obj::Arr(list)] => {
                                for (i, text) in list.iter().enumerate() {
                                    if let Obj::Str(text) = text {
                                        map.texts.insert(code(low).wrapping_add(i as u32), utf16(text));
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            args.clear();
        }
        map
    }

    /// 次の符号と、その長さ
    pub fn next(&self, text: &[u8]) -> (u32, usize) {
        let first = text.first().copied().unwrap_or(0);
        if self.spaces.is_empty() {
            let len = match self.known {
                Some(Known::Sjis { .. }) => 1 + usize::from(matches!(first, 0x81..=0x9F | 0xE0..=0xFC)),
                Some(Known::Euc) => 1 + usize::from(first >= 0x80),
                Some(Known::Other(_)) => 1 + usize::from(first >= 0x81),
                Some(Known::Utf16) => {
                    if matches!(first, 0xD8..=0xDB) {
                        4
                    } else {
                        2
                    }
                }
                _ => 2,
            };
            let len = len.min(text.len());
            return (code(&text[..len]), len);
        }
        let inside = |len: usize, low: u32, high: u32| {
            text.len() >= len
                && (0..len).all(|i| {
                    let shift = 8 * (len - 1 - i) as u32;
                    (low >> shift & 0xFF..=high >> shift & 0xFF).contains(&u32::from(text[i]))
                })
        };
        let found = (1..=4).find(|&n| self.spaces.iter().any(|&(len, low, high)| len == n && inside(n, low, high)));
        let shortest = || self.spaces.iter().map(|s| s.0).min().unwrap_or(1);
        let len = found.unwrap_or_else(shortest).clamp(1, 4).min(text.len());
        (code(&text[..len]), len)
    }

    /// 符号の CID。table は Unicode からの表（要るときだけ作る）
    pub fn cid(&self, code: u32, len: usize, table: impl FnOnce() -> Rc<BTreeMap<char, u16>>) -> Option<u32> {
        if let Some((&low, &(high, cid))) = self.ranges.range(..=code).next_back()
            && code <= high
        {
            return Some(cid + (code - low));
        }
        let cid = match self.known? {
            Known::Identity => return Some(code),
            Known::Sjis { half } => japan1::from_sjis(code, half)?,
            Known::Jis => japan1::from_jis(code as u16)?,
            Known::Euc if len == 1 => 231 + (code as u16).checked_sub(0x20)?,
            Known::Euc if code >> 8 == 0x8E => 326 + (code as u16 & 0xFF).checked_sub(0xA0)?,
            Known::Euc => japan1::from_jis(code as u16 & 0x7F7F)?,
            Known::Utf16 => *table().get(&self.known_char(code, len)?)?,
            Known::Other(_) => return None,
        };
        Some(u32::from(if self.vertical { japan1::vertical(cid) } else { cid }))
    }

    /// 符号化方式から分かる字
    pub fn known_char(&self, code: u32, len: usize) -> Option<char> {
        let bytes = code.to_be_bytes();
        let bytes = &bytes[4 - len.min(4)..];
        match self.known? {
            Known::Identity => None,
            Known::Sjis { .. } => japan1::decode(Encoding::ShiftJis, bytes),
            Known::Jis => japan1::decode(Encoding::EucJp, &[bytes[0] | 0x80, *bytes.get(1)? | 0x80]),
            Known::Euc => japan1::decode(Encoding::EucJp, bytes),
            Known::Utf16 => first_char(&utf16(bytes)),
            Known::Other(encoding) => japan1::decode(encoding, bytes),
        }
    }

    /// ToUnicode の表の、最初の字
    pub fn text(&self, code: u32) -> Option<char> {
        if let Some(text) = self.texts.get(&code) {
            return first_char(text);
        }
        let (&low, (high, text)) = self.text_ranges.range(..=code).next_back()?;
        let (&last, head) = text.split_last().filter(|_| code <= *high)?;
        let units: Vec<u16> = head.iter().copied().chain([last.wrapping_add((code - low) as u16)]).collect();
        first_char(&units)
    }
}
