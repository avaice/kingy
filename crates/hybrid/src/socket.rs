//! 中継サーバーとの WebSocket（RFC 6455）のうち、バイト列の短い 1 通をやりとりする分だけ
use crate::{Random, Tunnel};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

const MAX_HEAD: usize = 16 << 10;
const MAX_MESSAGE: usize = 1 << 20;

const CONTINUE: u8 = 0;
const BINARY: u8 = 2;
const CLOSE: u8 = 8;
const PING: u8 = 9;
const PONG: u8 = 10;
const LAST: u8 = 0x80;

const PROTOCOL: &str = "fido.cable";

/// つなぐときの要求
pub fn request(tunnel: &Tunnel, random: Random) -> Vec<u8> {
    let mut key = [0; 16];
    random(&mut key);
    let Tunnel { host, path, .. } = tunnel;
    format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nOrigin: wss://{host}\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Protocol: {PROTOCOL}\r\n\r\n", base64(&key)).into_bytes()
}

fn base64(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let value = (0..3).fold(0, |value, i| value << 8 | *chunk.get(i).unwrap_or(&0) as usize);
        for i in 0..4 {
            out.push(if i <= chunk.len() { b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"[value >> (18 - 6 * i) & 63] as char } else { '=' });
        }
    }
    out
}

/// 1 通を送る形にする
pub fn message(data: &[u8], random: Random) -> Vec<u8> {
    frame(BINARY, data, random)
}

pub fn close(random: Random) -> Vec<u8> {
    frame(CLOSE, &1000u16.to_be_bytes(), random)
}

fn frame(kind: u8, data: &[u8], random: Random) -> Vec<u8> {
    let mut out = Vec::from([LAST | kind]);
    match data.len() {
        len @ 0..126 => out.push(0x80 | len as u8),
        len @ 126..0x1_0000 => {
            out.push(0x80 | 126);
            out.extend((len as u16).to_be_bytes());
        }
        len => {
            out.push(0x80 | 127);
            out.extend((len as u64).to_be_bytes());
        }
    }
    let mut mask = [0; 4];
    random(&mut mask);
    out.extend(mask);
    out.extend(data.iter().zip(mask.iter().cycle()).map(|(byte, mask)| byte ^ mask));
    out
}

pub enum Event {
    Open,
    Message(Vec<u8>),
    Reply(Vec<u8>), // 送り返すもの
    Closed,
}

/// 届いたものを読む
#[derive(Default)]
pub struct Reader {
    input: Vec<u8>,
    open: bool,
    partial: Option<Vec<u8>>, // 分けて届いている途中の 1 通
}

impl Reader {
    pub fn push(&mut self, data: &[u8]) {
        self.input.extend(data);
    }

    /// 次の 1 つ。足りなければ None。正しくないものが届いたら Closed
    pub fn next(&mut self, random: Random) -> Option<Event> {
        if !self.open {
            let Some(end) = self.input.windows(4).position(|w| w == b"\r\n\r\n") else {
                return (self.input.len() > MAX_HEAD).then_some(Event::Closed);
            };
            self.open = self.input.starts_with(b"HTTP/1.1 101 ");
            self.input.drain(..end + 4);
            return Some(if self.open { Event::Open } else { Event::Closed });
        }
        loop {
            let (first, second) = (*self.input.first()?, *self.input.get(1)?);
            let (start, len) = match second {
                0..126 => (2, second as u64),
                126 => (4, u16::from_be_bytes(self.input.get(2..4)?.try_into().ok()?) as u64),
                127 => (10, u64::from_be_bytes(self.input.get(2..10)?.try_into().ok()?)),
                _ => return Some(Event::Closed), // サーバーは隠さずに送る
            };
            if len > MAX_MESSAGE as u64 {
                return Some(Event::Closed);
            }
            let end = start + len as usize;
            let data = self.input.get(start..end)?.to_vec();
            self.input.drain(..end);
            let last = first & LAST != 0;
            match (first & !LAST, &mut self.partial) {
                (PING, _) if last => return Some(Event::Reply(frame(PONG, &data, random))),
                (PONG, _) if last => {}
                (BINARY, None) if last => return Some(Event::Message(data)),
                (BINARY, None) => self.partial = Some(data),
                (CONTINUE, Some(partial)) if partial.len() + data.len() <= MAX_MESSAGE => {
                    partial.extend(data);
                    if last {
                        return self.partial.take().map(Event::Message);
                    }
                }
                _ => return Some(Event::Closed),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed(buf: &mut [u8]) {
        buf.fill(3);
    }

    fn open() -> Reader {
        let mut reader = Reader::default();
        reader.push(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n");
        assert!(matches!(reader.next(&mut fixed), Some(Event::Open)));
        reader
    }

    #[test]
    fn encodes_key() {
        assert_eq!(base64(&[0xFF; 16]), "/////////////////////w==");
        assert_eq!(base64(b"ab"), "YWI=");
    }

    #[test]
    fn joins_fragments_around_ping() {
        let mut reader = open();
        reader.push(&[BINARY, 1, 10, LAST | PING, 1, 7, LAST]);
        assert!(matches!(reader.next(&mut fixed), Some(Event::Reply(reply)) if reply == [LAST | PONG, 0x81, 3, 3, 3, 3, 7 ^ 3]));
        assert!(reader.next(&mut fixed).is_none());
        reader.push(&[2, 11, 12]);
        assert!(matches!(reader.next(&mut fixed), Some(Event::Message(data)) if data == [10, 11, 12]));
    }

    #[test]
    fn closes_on_bad_input() {
        for bytes in [&[LAST | CLOSE, 0][..], &[LAST, 0], &[LAST | BINARY, 0x81, 0, 0, 0, 0, 0], &[LAST | BINARY, 127, 1, 0, 0, 0, 0, 0, 0, 0]] {
            let mut reader = open();
            reader.push(bytes);
            assert!(matches!(reader.next(&mut fixed), Some(Event::Closed)), "{bytes:02x?}");
        }
        let mut reader = Reader::default();
        reader.push(b"HTTP/1.1 404 Not Found\r\n\r\n");
        assert!(matches!(reader.next(&mut fixed), Some(Event::Closed)));
    }
}
