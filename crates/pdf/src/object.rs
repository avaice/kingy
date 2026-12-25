//! PDF の値と、その読み取り
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::Cell;

const MAX_DEPTH: usize = 64;
const MAX_ITEMS: usize = 500_000; // 1 つの値の中の、配列と辞書の要素の数

#[derive(Clone, Debug)]
pub enum Obj {
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    Str(Rc<[u8]>),
    Name(Rc<[u8]>),
    Arr(Rc<Vec<Obj>>),
    Dict(Rc<Dict>),
    Stream(Rc<Stream>),
    Ref(u32),
}

#[derive(Clone, Debug, Default)]
pub struct Dict(pub Vec<(Rc<[u8]>, Obj)>, Cell<usize>); // 後ろは、数えた後の size（まだなら 0）

#[derive(Debug)]
pub struct Stream {
    pub dict: Rc<Dict>,
    pub start: usize, // ファイルの中の場所
    pub end: usize,
    pub id: (u32, u16),           // 暗号の鍵に使う番号
    pub inline: Option<Rc<[u8]>>, // ページの中に直接書かれた画像
}

impl Dict {
    pub fn new(items: Vec<(Rc<[u8]>, Obj)>) -> Dict {
        Dict(items, Cell::new(0))
    }

    /// 参照をたどらずに引く
    pub fn raw(&self, key: &str) -> Option<&Obj> {
        self.0.iter().find(|(k, _)| **k == *key.as_bytes()).map(|(_, v)| v)
    }

    pub fn size(&self) -> usize {
        if self.1.get() == 0 {
            self.1.set(40 + self.0.iter().map(|(key, value)| key.len() + 32 + value.size()).sum::<usize>());
        }
        self.1.get()
    }
}

impl Obj {
    pub fn num(&self) -> Option<f64> {
        match self {
            Obj::Int(v) => Some(*v as f64),
            Obj::Real(v) => Some(*v),
            _ => None,
        }
    }

    pub fn int(&self) -> Option<i64> {
        match self {
            Obj::Int(v) => Some(*v),
            Obj::Real(v) => Some(*v as i64),
            _ => None,
        }
    }

    /// 使っているメモリの目安。参照の先は含まない
    pub fn size(&self) -> usize {
        size_of::<Obj>()
            + match self {
                Obj::Str(v) | Obj::Name(v) => v.len() + 16,
                Obj::Arr(items) => 40 + items.iter().map(Obj::size).sum::<usize>(),
                Obj::Dict(dict) => dict.size(),
                Obj::Stream(stream) => size_of::<Stream>() + stream.dict.size(),
                _ => 0,
            }
    }

    pub fn name(&self) -> Option<&[u8]> {
        if let Obj::Name(v) = self { Some(v) } else { None }
    }

    pub fn str(&self) -> Option<&[u8]> {
        if let Obj::Str(v) = self { Some(v) } else { None }
    }

    /// 辞書か、ストリームの辞書
    pub fn dict(&self) -> Option<&Rc<Dict>> {
        match self {
            Obj::Dict(v) => Some(v),
            Obj::Stream(v) => Some(&v.dict),
            _ => None,
        }
    }
}

pub fn is_space(b: u8) -> bool {
    matches!(b, 0 | 9 | 10 | 12 | 13 | 32)
}

pub fn is_delimiter(b: u8) -> bool {
    matches!(b, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|v| v as u8)
}

pub enum Token<'a> {
    Obj(Obj),
    Word(&'a [u8]), // 値ではない語（演算子、obj、R など）
}

pub struct Lexer<'a> {
    pub data: &'a [u8],
    pub pos: usize,
    left: usize, // あと読める要素の数
}

impl<'a> Lexer<'a> {
    pub fn new(data: &'a [u8], pos: usize) -> Lexer<'a> {
        Lexer { data, pos: pos.min(data.len()), left: MAX_ITEMS }
    }

    /// 前に読んだ値を捨てたので、また MAX_ITEMS まで読める
    pub fn refill(&mut self) {
        self.left = MAX_ITEMS;
    }

    /// 要素が多すぎて、読むのをやめた
    pub fn is_full(&self) -> bool {
        self.left == 0
    }

    fn spend(&mut self) -> Option<()> {
        self.left = self.left.saturating_sub(1);
        (self.left > 0).then_some(())
    }

    pub fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    pub fn skip_space(&mut self) {
        while let Some(b) = self.peek() {
            if b == b'%' {
                while self.peek().is_some_and(|b| b != b'\n' && b != b'\r') {
                    self.pos += 1;
                }
            } else if is_space(b) {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn word(&mut self) -> &'a [u8] {
        let start = self.pos;
        while self.peek().is_some_and(|b| !is_space(b) && !is_delimiter(b)) {
            self.pos += 1;
        }
        &self.data[start..self.pos]
    }

    pub fn next(&mut self) -> Option<Token<'a>> {
        self.token(0)
    }

    /// 値を 1 つ読む。refs なら「1 0 R」を参照として読む
    pub fn object(&mut self) -> Option<Obj> {
        self.object_at(0)
    }

    fn object_at(&mut self, depth: usize) -> Option<Obj> {
        let first = match self.token(depth)? {
            Token::Obj(obj) => obj,
            Token::Word(_) => return Some(Obj::Null),
        };
        if let Obj::Int(number @ 0..=0xFFFF_FFFF) = first {
            let back = self.pos;
            if self.integer().is_some() {
                self.skip_space();
                if self.peek() == Some(b'R')
                    && self.data.get(self.pos + 1).is_none_or(|&b| is_space(b) || is_delimiter(b))
                {
                    self.pos += 1;
                    return Some(Obj::Ref(number as u32));
                }
            }
            self.pos = back;
        }
        Some(first)
    }

    /// 符号のない整数
    pub fn integer(&mut self) -> Option<u64> {
        self.skip_space();
        let start = self.pos;
        let mut value = 0u64;
        while let Some(b @ b'0'..=b'9') = self.peek() {
            value = value.saturating_mul(10).saturating_add(u64::from(b - b'0'));
            self.pos += 1;
        }
        (self.pos > start).then_some(value)
    }

    fn token(&mut self, depth: usize) -> Option<Token<'a>> {
        self.skip_space();
        let first = self.peek()?;
        Some(Token::Obj(match first {
            b'/' => {
                self.pos += 1;
                Obj::Name(self.name())
            }
            b'(' => self.string(),
            b'<' if self.data.get(self.pos + 1) == Some(&b'<') => {
                self.pos += 2;
                Obj::Dict(Rc::new(self.dict(depth + 1)))
            }
            b'<' => self.hex_string(),
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_space();
                    match self.peek() {
                        None => break,
                        Some(b']') => {
                            self.pos += 1;
                            break;
                        }
                        // 閉じ忘れ
                        Some(b'>') if self.data.get(self.pos + 1) == Some(&b'>') => break,
                        _ if depth >= MAX_DEPTH => return None,
                        _ => {
                            self.spend()?;
                            items.push(self.object_at(depth + 1)?);
                        }
                    }
                }
                Obj::Arr(Rc::new(items))
            }
            b')' | b'>' | b']' | b'{' | b'}' => {
                self.pos += 1;
                return Some(Token::Word(&self.data[self.pos - 1..self.pos]));
            }
            b'0'..=b'9' | b'+' | b'-' | b'.' => {
                let word = self.word();
                match number(word) {
                    Some(value) => value,
                    None => return Some(Token::Word(word)),
                }
            }
            _ => match self.word() {
                b"true" => Obj::Bool(true),
                b"false" => Obj::Bool(false),
                b"null" => Obj::Null,
                word => return Some(Token::Word(word)),
            },
        }))
    }

    fn name(&mut self) -> Rc<[u8]> {
        let word = self.word();
        if !word.contains(&b'#') {
            return word.into();
        }
        let mut out = Vec::with_capacity(word.len());
        let mut i = 0;
        while i < word.len() {
            let pair = (word.get(i + 1).copied().and_then(hex), word.get(i + 2).copied().and_then(hex));
            if let (b'#', (Some(a), Some(b))) = (word[i], pair) {
                out.push(a << 4 | b);
                i += 3;
            } else {
                out.push(word[i]);
                i += 1;
            }
        }
        out.into()
    }

    /// << の後ろから >> まで
    pub fn dict(&mut self, depth: usize) -> Dict {
        let mut items = Vec::new();
        while depth < MAX_DEPTH {
            self.skip_space();
            match self.peek() {
                None => break,
                Some(b'>') => {
                    self.pos += 1;
                    if self.peek() == Some(b'>') {
                        self.pos += 1;
                    }
                    break;
                }
                Some(b'/') => {
                    self.pos += 1;
                    let key = self.name();
                    self.skip_space();
                    if self.peek() == Some(b'>') && self.data.get(self.pos + 1) == Some(&b'>') {
                        continue;
                    }
                    let Some(value) = self.spend().and_then(|()| self.object_at(depth)) else { break };
                    items.push((key, value));
                }
                _ => {
                    // 壊れた所。endobj まで来ていたら終わる
                    let back = self.pos;
                    match self.token(depth) {
                        Some(Token::Word(b"endobj" | b"stream" | b"endstream")) => {
                            self.pos = back;
                            break;
                        }
                        Some(_) => {}
                        None => break,
                    }
                }
            }
        }
        Dict::new(items)
    }

    fn string(&mut self) -> Obj {
        self.pos += 1;
        let mut out = Vec::new();
        let mut nest = 0;
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'(' => {
                    nest += 1;
                    out.push(b);
                }
                b')' if nest == 0 => break,
                b')' => {
                    nest -= 1;
                    out.push(b);
                }
                b'\\' => {
                    let Some(e) = self.peek() else { break };
                    self.pos += 1;
                    match e {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'\r' => {
                            if self.peek() == Some(b'\n') {
                                self.pos += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut value = u32::from(e - b'0');
                            for _ in 0..2 {
                                let Some(d @ b'0'..=b'7') = self.peek() else { break };
                                value = value * 8 + u32::from(d - b'0');
                                self.pos += 1;
                            }
                            out.push(value as u8);
                        }
                        _ => out.push(e),
                    }
                }
                _ => out.push(b),
            }
        }
        Obj::Str(out.into())
    }

    fn hex_string(&mut self) -> Obj {
        self.pos += 1;
        let mut out = Vec::new();
        let mut high = None;
        while let Some(b) = self.peek() {
            self.pos += 1;
            if b == b'>' {
                break;
            }
            let Some(v) = hex(b) else { continue };
            match high.take() {
                Some(h) => out.push(h << 4 | v),
                None => high = Some(v),
            }
        }
        if let Some(h) = high {
            out.push(h << 4);
        }
        Obj::Str(out.into())
    }
}

/// 数。「--5」や「1.2.3」のような崩れたものも、読める所まで読む
fn number(word: &[u8]) -> Option<Obj> {
    let mut at = 0;
    let mut negative = false;
    while let Some(b'+' | b'-') = word.get(at) {
        negative |= word[at] == b'-';
        at += 1;
    }
    let (mut whole, mut digits) = (0f64, 0);
    while let Some(b @ b'0'..=b'9') = word.get(at) {
        whole = whole * 10.0 + f64::from(b - b'0');
        digits += 1;
        at += 1;
    }
    if at == word.len() && digits > 0 {
        let value = if negative { -whole } else { whole };
        return Some(if value.abs() < 9e15 { Obj::Int(value as i64) } else { Obj::Real(value) });
    }
    if word.get(at) == Some(&b'.') {
        at += 1;
        let mut place = 0.1;
        while let Some(b @ b'0'..=b'9') = word.get(at) {
            whole += f64::from(b - b'0') * place;
            place /= 10.0;
            digits += 1;
            at += 1;
        }
    }
    if digits == 0 && at < word.len() || word.get(at).is_some_and(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    Some(Obj::Real(if negative { -whole } else { whole }))
}
