// HTTP/1.1 の URL と、返ってきたものの読み方
use alloc::string::{String, ToString};
use alloc::vec::Vec;

const MAX_HEAD: usize = 16 * 1024; // ヘッダの大きさの上限

pub struct Url {
    pub tls: bool,
    pub authority: String, // Host ヘッダに書く "host" か "host:port"
    pub host: String,
    pub port: u16,
    pub path: String, // 終わりの / は除く
}

impl Url {
    // "https://api.openai.com/v1" や "http://10.0.2.2:11434/v1"
    pub fn parse(url: &str) -> Option<Url> {
        let (tls, rest) = match url.strip_prefix("https://") {
            Some(rest) => (true, rest),
            None => (false, url.strip_prefix("http://")?),
        };
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let (host, port) = match authority.split_once(':') {
            Some((host, port)) => (host, port.parse().ok()?),
            None => (authority, if tls { 443 } else { 80 }),
        };
        (!host.is_empty()).then(|| Url { tls, authority: authority.to_string(), host: host.to_string(), port, path: path.trim_end_matches('/').to_string() })
    }

    // host が "10.0.2.2" の形なら、そのアドレス
    pub fn ip(&self) -> Option<[u8; 4]> {
        let mut ip = [0; 4];
        let mut parts = self.host.split('.');
        for byte in &mut ip {
            *byte = parts.next()?.parse().ok()?;
        }
        parts.next().is_none().then_some(ip)
    }
}

enum State {
    Head,
    Length(usize), // Content-Length の残り
    UntilClose,    // 相手が閉じるまでが本文
    ChunkSize,     // chunked の、かたまりの大きさの行を待っている
    Chunk(usize),  // かたまりの残り
    ChunkEnd,      // かたまりの後ろの改行を待っている
    End,
}

// 届いた順に feed に渡すと、本文だけを取り出す
pub struct Decoder {
    raw: Vec<u8>, // まだ読み解いていない分
    state: State,
    pub status: u16, // ヘッダを読むまでは 0
}

impl Decoder {
    pub fn new() -> Decoder {
        Decoder { raw: Vec::new(), state: State::Head, status: 0 }
    }

    // 本文を out に足す。本文が終わったら true
    pub fn feed(&mut self, data: &[u8], out: &mut Vec<u8>) -> Result<bool, &'static str> {
        self.raw.extend_from_slice(data);
        loop {
            match self.state {
                State::Head => {
                    let Some(end) = find(&self.raw, b"\r\n\r\n") else {
                        return if self.raw.len() > MAX_HEAD { Err("HTTP: header too large") } else { Ok(false) };
                    };
                    self.state = self.head(end).ok_or("HTTP: bad response")?;
                    self.raw.drain(..end + 4);
                }
                State::Length(left) | State::Chunk(left) => {
                    let chunk = matches!(self.state, State::Chunk(_));
                    let n = left.min(self.raw.len());
                    out.extend(self.raw.drain(..n));
                    self.state = match (chunk, left - n) {
                        (false, 0) => State::End,
                        (false, left) => State::Length(left),
                        (true, 0) => State::ChunkEnd,
                        (true, left) => State::Chunk(left),
                    };
                    if n < left {
                        return Ok(false);
                    }
                }
                State::UntilClose => {
                    out.append(&mut self.raw);
                    return Ok(false);
                }
                State::ChunkSize => {
                    let Some(end) = find(&self.raw, b"\r\n") else {
                        return Ok(false);
                    };
                    let size = hex(&self.raw[..end]).ok_or("HTTP: bad chunk")?;
                    self.raw.drain(..end + 2);
                    self.state = if size == 0 { State::End } else { State::Chunk(size) };
                }
                State::ChunkEnd => {
                    if self.raw.len() < 2 {
                        return Ok(false);
                    }
                    self.raw.drain(..2);
                    self.state = State::ChunkSize;
                }
                State::End => return Ok(true),
            }
        }
    }

    // raw の先頭 end バイトのヘッダを読んで、本文の読み方を決める
    fn head(&mut self, end: usize) -> Option<State> {
        let head = core::str::from_utf8(&self.raw[..end]).ok()?;
        let mut lines = head.split("\r\n");
        self.status = lines.next()?.split(' ').nth(1)?.parse().ok()?; // "HTTP/1.1 200 OK"
        let mut state = State::UntilClose;
        for line in lines {
            let Some((name, value)) = line.split_once(':') else { continue };
            let value = value.trim();
            if name.eq_ignore_ascii_case("transfer-encoding") && value.eq_ignore_ascii_case("chunked") {
                return Some(State::ChunkSize);
            }
            if name.eq_ignore_ascii_case("content-length") {
                state = match value.parse().ok()? {
                    0 => State::End,
                    length => State::Length(length),
                };
            }
        }
        Some(state)
    }
}

fn find(bytes: &[u8], pattern: &[u8]) -> Option<usize> {
    bytes.windows(pattern.len()).position(|window| window == pattern)
}

// "1a2f" や "1a2f;name=value" の、; より前の16進数
fn hex(line: &[u8]) -> Option<usize> {
    let digits = line.split(|&byte| byte == b';').next()?;
    usize::from_str_radix(core::str::from_utf8(digits).ok()?.trim(), 16).ok()
}
