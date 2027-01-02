//! CBOR（RFC 8949）のうち、CTAP が使う形。書くときは CTAP2 の canonical form に従う（キーの順は呼び出し側が守る）
use alloc::string::String;
use alloc::vec::Vec;

const MAX_DEPTH: usize = 8;

#[derive(Default)]
pub struct Writer(pub Vec<u8>);

impl Writer {
    fn head(&mut self, major: u8, value: u64) -> &mut Writer {
        let major = major << 5;
        match value {
            0..24 => self.0.push(major | value as u8),
            24..0x100 => self.0.extend([major | 24, value as u8]),
            0x100..0x1_0000 => {
                self.0.push(major | 25);
                self.0.extend((value as u16).to_be_bytes());
            }
            0x1_0000..0x1_0000_0000 => {
                self.0.push(major | 26);
                self.0.extend((value as u32).to_be_bytes());
            }
            _ => {
                self.0.push(major | 27);
                self.0.extend(value.to_be_bytes());
            }
        }
        self
    }

    pub fn int(&mut self, value: i64) -> &mut Writer {
        if value < 0 { self.head(1, !value as u64) } else { self.head(0, value as u64) }
    }

    pub fn bytes(&mut self, value: &[u8]) -> &mut Writer {
        self.head(2, value.len() as u64).0.extend(value);
        self
    }

    pub fn text(&mut self, value: &str) -> &mut Writer {
        self.head(3, value.len() as u64).0.extend(value.as_bytes());
        self
    }

    pub fn array(&mut self, len: usize) -> &mut Writer {
        self.head(4, len as u64)
    }

    pub fn map(&mut self, len: usize) -> &mut Writer {
        self.head(5, len as u64)
    }

    pub fn bool(&mut self, value: bool) -> &mut Writer {
        self.0.push(0xF4 | value as u8);
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Int(i128),
    Bytes(Vec<u8>),
    Text(String),
    Array(Vec<Value>),
    Map(Vec<(Value, Value)>),
    Bool(bool),
    Other,
}

impl Value {
    pub fn get(&self, key: i128) -> Option<&Value> {
        self.find(&Value::Int(key))
    }

    pub fn name(&self, key: &str) -> Option<&Value> {
        self.find(&Value::Text(key.into()))
    }

    fn find(&self, key: &Value) -> Option<&Value> {
        let Value::Map(entries) = self else { return None };
        entries.iter().find(|(name, _)| name == key).map(|(_, value)| value)
    }

    pub fn bytes(&self) -> Option<&[u8]> {
        if let Value::Bytes(bytes) = self { Some(bytes) } else { None }
    }

    pub fn text(&self) -> Option<&str> {
        if let Value::Text(text) = self { Some(text) } else { None }
    }
}

/// 先頭の 1 つを読み、残りも返す。正しくなければ None
pub fn read(bytes: &[u8]) -> Option<(Value, &[u8])> {
    let mut rest = bytes;
    let value = item(&mut rest, MAX_DEPTH)?;
    Some((value, rest))
}

fn take<'a>(rest: &mut &'a [u8], len: u64) -> Option<&'a [u8]> {
    let (taken, next) = rest.split_at_checked(usize::try_from(len).ok()?)?;
    *rest = next;
    Some(taken)
}

fn item(rest: &mut &[u8], depth: usize) -> Option<Value> {
    let depth = depth.checked_sub(1)?;
    let first = take(rest, 1)?[0];
    let value = match first & 0x1F {
        small @ 0..24 => small as u64,
        size @ 24..28 => take(rest, 1 << (size - 24))?.iter().fold(0, |value, &byte| value << 8 | byte as u64),
        _ => return None, // 長さを決めない形は、CTAP では使わない
    };
    Some(match first >> 5 {
        0 => Value::Int(value as i128),
        1 => Value::Int(-1 - value as i128),
        2 => Value::Bytes(take(rest, value)?.to_vec()),
        3 => Value::Text(String::from(core::str::from_utf8(take(rest, value)?).ok()?)),
        4 => Value::Array((0..value).map(|_| item(rest, depth)).collect::<Option<_>>()?),
        5 => Value::Map((0..value).map(|_| Some((item(rest, depth)?, item(rest, depth)?))).collect::<Option<_>>()?),
        6 => item(rest, depth)?, // 目印は読み飛ばす
        _ if first == 0xF4 || first == 0xF5 => Value::Bool(first == 0xF5),
        _ => Value::Other,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_shortest_heads() {
        let mut out = Writer::default();
        out.int(23).int(24).int(-7).int(-257).int(65536).bool(true);
        assert_eq!(out.0, [23, 0x18, 24, 0x26, 0x39, 1, 0, 0x1A, 0, 1, 0, 0, 0xF5]);
    }

    #[test]
    fn rejects_broken_input() {
        for bytes in [&[0x42, 1][..], &[0x9F], &[0xA1, 1], &[0x61, 0xFF], &[0x81; 20], &[0xBB, 255, 255, 255, 255, 255, 255, 255, 255]] {
            assert!(read(bytes).is_none(), "{bytes:02x?}");
        }
    }
}
