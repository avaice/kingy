//! Type 1 のフォントから、字の輪郭を引く
use crate::names;
use crate::object::{Lexer, Obj, Token, is_space};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;
use tiny_skia::{Path, PathBuilder};

const MAX_CHARS: usize = 65536;
const MAX_STEPS: u32 = 200_000; // 1 字の手続きの長さ

pub struct Type1 {
    chars: BTreeMap<String, Vec<u8>>,
    subrs: Vec<Vec<u8>>,
    encoding: BTreeMap<u8, String>,
    pub matrix: [f32; 6],
    pub steps: Cell<u32>, // 最後に輪郭を作ったときの、手続きの長さ
}

fn decrypt(data: &[u8], mut key: u16, skip: usize) -> Vec<u8> {
    let plain = data.iter().map(|&b| {
        let out = b ^ (key >> 8) as u8;
        key = u16::from(b).wrapping_add(key).wrapping_mul(52845).wrapping_add(22719);
        out
    });
    plain.skip(skip).collect()
}

fn find(data: &[u8], what: &[u8]) -> Option<usize> {
    data.windows(what.len()).position(|w| w == what)
}

// PFB の区切り（0x80 種類 長さ）を外す
fn unwrap(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(&[0x80, kind @ (1 | 2), a, b, c, d]) =
        data.get(at..at + 6).and_then(|h| <&[u8; 6]>::try_from(h).ok())
    {
        let _ = kind;
        let len = u32::from_le_bytes([a, b, c, d]) as usize;
        out.extend_from_slice(&data[at + 6..(at + 6).saturating_add(len).min(data.len())]);
        at = at.saturating_add(6 + len);
    }
    if out.is_empty() { data.to_vec() } else { out }
}

impl Type1 {
    pub fn open(data: &[u8]) -> Option<Type1> {
        let data = unwrap(data);
        let eexec = find(&data, b"eexec")? + 5;
        let clear = &data[..eexec];
        let mut start = eexec;
        while data.get(start).is_some_and(|&b| is_space(b)) {
            start += 1;
        }
        let body = &data[start..];
        let hex = body.get(..4)?.iter().all(u8::is_ascii_hexdigit);
        let private = if hex { decrypt(&crate::filter::ascii_hex(body), 55665, 4) } else { decrypt(body, 55665, 4) };

        let mut matrix = [0.001, 0.0, 0.0, 0.001, 0.0, 0.0];
        if let Some(at) = find(clear, b"/FontMatrix")
            && let Some(Obj::Arr(items)) = Lexer::new(clear, at + 11).object()
            && items.len() == 6
        {
            matrix = core::array::from_fn(|i| items[i].num().unwrap_or(0.0) as f32);
        }
        let mut encoding = BTreeMap::new();
        if let Some(at) = find(clear, b"/Encoding") {
            let mut lexer = Lexer::new(clear, at + 9);
            let mut last = None;
            // 「dup 65 /A put」の並び。StandardEncoding のときは空のまま
            while let Some(token) = lexer.next() {
                match token {
                    Token::Obj(Obj::Int(code)) => last = u8::try_from(code).ok(),
                    Token::Obj(Obj::Name(name)) => {
                        if let Some(code) = last.take() {
                            encoding.insert(code, String::from_utf8_lossy(&name).into_owned());
                        }
                    }
                    Token::Word(b"def" | b"readonly" | b"StandardEncoding") => break,
                    _ => {}
                }
            }
        }

        let skip =
            find(&private, b"/lenIV").and_then(|at| Lexer::new(&private, at + 6).integer()).unwrap_or(4) as usize;
        let (mut chars, mut subrs) = (BTreeMap::new(), Vec::new());
        let mut lexer = Lexer::new(&private, find(&private, b"/Subrs").or_else(|| find(&private, b"/CharStrings"))?);
        let mut name: Option<String> = None;
        let mut numbers: Vec<i64> = Vec::new();
        // 「dup 番号 長さ RD …」と「/名前 長さ RD …」を拾う
        while let Some(token) = lexer.next() {
            match token {
                Token::Obj(Obj::Int(v)) => numbers.push(v),
                Token::Obj(Obj::Name(n)) => {
                    name = Some(String::from_utf8_lossy(&n).into_owned());
                    numbers.clear();
                }
                Token::Word(b"RD" | b"-|") => {
                    let len = usize::try_from(numbers.pop().unwrap_or(0)).unwrap_or(0);
                    let from = lexer.pos + 1;
                    let Some(code) = from.checked_add(len).and_then(|to| private.get(from..to)) else { break };
                    lexer.pos = from + len;
                    let code = decrypt(code, 4330, skip);
                    match (numbers.pop(), name.take()) {
                        (Some(index @ 0..=65535), _) => {
                            let index = index as usize;
                            if subrs.len() <= index {
                                subrs.resize(index + 1, Vec::new());
                            }
                            subrs[index] = code;
                        }
                        (_, Some(name)) if chars.len() < MAX_CHARS => {
                            chars.insert(name, code);
                        }
                        _ => {}
                    }
                    numbers.clear();
                }
                Token::Word(b"end") if !chars.is_empty() => break,
                Token::Word(_) => numbers.clear(),
                _ => {}
            }
        }
        (!chars.is_empty()).then_some(Type1 { chars, subrs, encoding, matrix, steps: Cell::new(0) })
    }

    /// 使っているメモリの目安
    pub fn size(&self) -> usize {
        let chars = self.chars.iter().map(|(name, code)| name.len() + code.len() + 96).sum::<usize>();
        chars + self.subrs.iter().map(|code| code.len() + 40).sum::<usize>()
    }

    pub fn has(&self, name: &str) -> bool {
        self.chars.contains_key(name)
    }

    /// フォント自身の符号
    pub fn name_of(&self, code: u8) -> Option<&str> {
        if self.encoding.is_empty() { names::standard_name(code) } else { self.encoding.get(&code).map(|n| &n[..]) }
    }

    pub fn outline(&self, name: &str) -> Option<Path> {
        let mut machine = Machine {
            font: self,
            out: PathBuilder::new(),
            stack: Vec::new(),
            post: Vec::new(),
            x: 0.0,
            y: 0.0,
            side: 0.0,
            flex: None,
            open: false,
            accent: false,
            steps: MAX_STEPS,
        };
        machine.run(self.chars.get(name)?, 0);
        machine.close();
        self.steps.set(MAX_STEPS - machine.steps);
        machine.out.finish()
    }
}

struct Machine<'a> {
    font: &'a Type1,
    out: PathBuilder,
    stack: Vec<f32>,
    post: Vec<f32>, // OtherSubrs から戻す値
    x: f32,
    y: f32,
    side: f32, // 左の余白
    flex: Option<Vec<(f32, f32)>>,
    open: bool,
    accent: bool, // アクセント付きの字の部品を描いている
    steps: u32,
}

impl Machine<'_> {
    fn close(&mut self) {
        if core::mem::take(&mut self.open) {
            self.out.close();
        }
    }

    fn move_by(&mut self, dx: f32, dy: f32) {
        self.x += dx;
        self.y += dy;
        if let Some(points) = &mut self.flex {
            points.push((self.x, self.y));
            return;
        }
        self.close();
        self.out.move_to(self.x, self.y);
        self.open = true;
    }

    fn line(&mut self, dx: f32, dy: f32) {
        self.x += dx;
        self.y += dy;
        self.out.line_to(self.x, self.y);
    }

    fn curve(&mut self, d: [f32; 6]) {
        let (x1, y1) = (self.x + d[0], self.y + d[1]);
        let (x2, y2) = (x1 + d[2], y1 + d[3]);
        (self.x, self.y) = (x2 + d[4], y2 + d[5]);
        self.out.cubic_to(x1, y1, x2, y2, self.x, self.y);
    }

    // 字が終わったら true
    fn run(&mut self, code: &[u8], depth: u32) -> bool {
        let mut at = 0;
        while let Some(&b) = code.get(at) {
            at += 1;
            self.steps = self.steps.saturating_sub(1);
            if self.steps == 0 || self.stack.len() > 256 {
                return true;
            }
            let byte = |i: usize| f32::from(code.get(i).copied().unwrap_or(0));
            match b {
                32..=246 => self.stack.push(f32::from(b) - 139.0),
                247..=250 => {
                    self.stack.push((f32::from(b) - 247.0) * 256.0 + byte(at) + 108.0);
                    at += 1;
                }
                251..=254 => {
                    self.stack.push(-(f32::from(b) - 251.0) * 256.0 - byte(at) - 108.0);
                    at += 1;
                }
                255 => {
                    let value = code.get(at..at + 4).map_or(0, |v| i32::from_be_bytes(v.try_into().unwrap()));
                    self.stack.push(value as f32);
                    at += 4;
                }
                10 => {
                    let index = self.stack.pop().unwrap_or(-1.0);
                    let font = self.font;
                    if index >= 0.0
                        && depth < 10
                        && let Some(subr) = font.subrs.get(index as usize)
                        && self.run(subr, depth + 1)
                    {
                        return true;
                    }
                }
                11 => return false,
                14 => return true,
                12 => {
                    let op = code.get(at).copied().unwrap_or(0);
                    at += 1;
                    if self.escape(op) {
                        return true;
                    }
                }
                _ => {
                    let s = core::mem::take(&mut self.stack);
                    match (b, &s[..]) {
                        (13, &[side, ..]) => {
                            self.side = side;
                            self.x += side;
                        }
                        (21, &[.., dx, dy]) => self.move_by(dx, dy),
                        (22, &[.., dx]) => self.move_by(dx, 0.0),
                        (4, &[.., dy]) => self.move_by(0.0, dy),
                        (5, &[.., dx, dy]) => self.line(dx, dy),
                        (6, &[.., dx]) => self.line(dx, 0.0),
                        (7, &[.., dy]) => self.line(0.0, dy),
                        (8, &[a, b, c, d, e, f, ..]) => self.curve([a, b, c, d, e, f]),
                        (30, &[a, b, c, d, ..]) => self.curve([0.0, a, b, c, d, 0.0]),
                        (31, &[a, b, c, d, ..]) => self.curve([a, 0.0, b, c, 0.0, d]),
                        (9, _) => self.close(),
                        _ => {}
                    }
                }
            }
        }
        false
    }

    fn escape(&mut self, op: u8) -> bool {
        match op {
            // アクセント付きの字を、2 つの字で組む
            6 => {
                let s = core::mem::take(&mut self.stack);
                let &[accent_side, dx, dy, base, accent] = &s[..] else { return true };
                if core::mem::replace(&mut self.accent, true) {
                    return true;
                }
                let (side, font) = (self.side, self.font);
                for (code, x, y) in [(base, 0.0, 0.0), (accent, side - accent_side + dx, dy)] {
                    (self.x, self.y) = (x, y);
                    self.stack.clear();
                    if let Some(code) = names::standard_name(code as u8).and_then(|name| font.chars.get(name)) {
                        self.run(code, 0);
                    }
                    self.close();
                }
                return true;
            }
            7 => {
                if let &[x, y, ..] = &self.stack[..] {
                    self.side = x;
                    self.x += x;
                    self.y += y;
                }
                self.stack.clear();
            }
            12 => {
                let (b, a) = (self.stack.pop().unwrap_or(1.0), self.stack.pop().unwrap_or(0.0));
                self.stack.push(if b == 0.0 { 0.0 } else { a / b });
            }
            16 => {
                let (index, count) = (self.stack.pop().unwrap_or(0.0) as i32, self.stack.pop().unwrap_or(0.0));
                let at = self.stack.len().saturating_sub(count.max(0.0) as usize);
                let args = self.stack.split_off(at);
                self.post.clear();
                match index {
                    0 => {
                        // 浅い曲がり（flex）。最初の点は基準で、残りの 6 点が 2 つの曲線
                        if let Some(&[_, a, b, c, d, e, f]) = self.flex.take().as_deref() {
                            self.out.cubic_to(a.0, a.1, b.0, b.1, c.0, c.1);
                            self.out.cubic_to(d.0, d.1, e.0, e.1, f.0, f.1);
                        }
                        self.post.extend([self.y, self.x]);
                    }
                    1 => self.flex = Some(Vec::new()),
                    2 => {}
                    3 => self.post.push(3.0),
                    _ => self.post.extend(args.iter().rev()),
                }
            }
            17 => self.stack.push(self.post.pop().unwrap_or(0.0)),
            33 => {
                if let &[.., x, y] = &self.stack[..] {
                    (self.x, self.y) = (x, y);
                }
                self.stack.clear();
            }
            _ => self.stack.clear(),
        }
        false
    }
}
