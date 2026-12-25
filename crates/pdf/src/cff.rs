//! CFF（Type 1C）のフォントから、字の番号と輪郭を引く
use crate::names;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, OnceCell};
use tiny_skia::{Path, PathBuilder};

type Index = Vec<(usize, usize)>;

const MAX_FONTS: usize = 256; // フォントの辞書の数（番号は 1 byte）
const MAX_LOCALS: usize = 1 << 18; // フォントの辞書ごとのサブルーチンの合計
const MAX_STEPS: u32 = 200_000; // 1 字の手続きの長さ
const MAX_NAME: usize = 127; // 字の名前の長さ

pub struct Cff {
    data: Vec<u8>,
    chars: Index,
    global: Index,
    strings: Index,
    locals: Vec<Index>,                      // フォントの辞書ごとのサブルーチン
    select: Vec<u8>,                         // 字ごとの、フォントの辞書の番号
    matrices: Vec<Option<[f32; 6]>>,         // フォントの辞書ごとの行列
    charset: Vec<u16>,                       // 字ごとの、名前の番号か CID
    encoding: Vec<u16>,                      // 符号ごとの字の番号（256 個。標準なら空）
    names: OnceCell<BTreeMap<Vec<u8>, u16>>, // 名前ごとの字の番号（要るときに作る）
    pub cid: bool,
    pub matrix: [f32; 6],
    pub steps: Cell<u32>, // 最後に輪郭を作ったときの、手続きの長さ
}

fn uint(d: &[u8], at: usize, size: usize) -> Option<usize> {
    Some(d.get(at..at.checked_add(size)?)?.iter().fold(0, |v, &b| v << 8 | usize::from(b)))
}

// 並びと、その次の場所
fn index(d: &[u8], at: usize) -> Option<(Index, usize)> {
    let count = uint(d, at, 2)?;
    if count == 0 {
        return Some((Vec::new(), at + 2));
    }
    let size = uint(d, at + 2, 1).filter(|s| (1..=4).contains(s))?;
    let base = at + 2 + (count + 1) * size;
    let place = |i: usize| Some(base + uint(d, at + 3 + i * size, size)?);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let (from, to) = (place(i)?, place(i + 1)?.min(d.len()));
        out.push((from.min(to), to));
    }
    Some((out, place(count)?))
}

type DictItems = Vec<(u16, Vec<f64>)>;

fn dict(d: &[u8]) -> DictItems {
    let mut out = Vec::new();
    let mut args = Vec::new();
    let mut at = 0;
    while let Some(&b) = d.get(at) {
        at += 1;
        let byte = |i: usize| f64::from(d.get(i).copied().unwrap_or(0));
        match b {
            0..=21 => {
                let mut op = u16::from(b);
                if b == 12 {
                    op = 0x0C00 | u16::from(d.get(at).copied().unwrap_or(0));
                    at += 1;
                }
                out.push((op, core::mem::take(&mut args)));
            }
            28 => {
                args.push(f64::from(uint(d, at, 2).unwrap_or(0) as u16 as i16));
                at += 2;
            }
            29 => {
                args.push(f64::from(uint(d, at, 4).unwrap_or(0) as u32 as i32));
                at += 4;
            }
            30 => {
                let mut text = String::new();
                'number: while let Some(&b) = d.get(at) {
                    at += 1;
                    for n in [b >> 4, b & 15] {
                        match n {
                            0..=9 => text.push(char::from(b'0' + n)),
                            10 => text.push('.'),
                            11 => text.push('E'),
                            12 => text.push_str("E-"),
                            14 => text.push('-'),
                            _ => break 'number,
                        }
                    }
                }
                args.push(text.parse().unwrap_or(0.0));
            }
            32..=246 => args.push(f64::from(b) - 139.0),
            247..=250 => {
                args.push((f64::from(b) - 247.0) * 256.0 + byte(at) + 108.0);
                at += 1;
            }
            251..=254 => {
                args.push(-(f64::from(b) - 251.0) * 256.0 - byte(at) - 108.0);
                at += 1;
            }
            _ => {}
        }
    }
    out
}

fn args(items: &DictItems, op: u16) -> Option<&[f64]> {
    items.iter().find(|(o, _)| *o == op).map(|(_, a)| &a[..])
}

fn offset(items: &DictItems, op: u16) -> Option<usize> {
    args(items, op)?.first().map(|&v| v as usize)
}

fn matrix(items: &DictItems) -> Option<[f32; 6]> {
    let m: [f64; 6] = args(items, 0x0C07)?.try_into().ok()?;
    Some(m.map(|v| v as f32))
}

impl Cff {
    pub fn open(data: Vec<u8>) -> Option<Cff> {
        let d = &data[..];
        let (_, at) = index(d, usize::from(*d.get(2)?))?;
        let (tops, at) = index(d, at)?;
        let (strings, at) = index(d, at)?;
        let (global, _) = index(d, at)?;
        let &(from, to) = tops.first()?;
        let top = dict(&d[from..to]);
        let (chars, _) = index(d, offset(&top, 17)?)?;
        let count = chars.len();
        let cid = args(&top, 0x0C1E).is_some();

        let local = |items: &DictItems| {
            let &[size, at] = args(items, 18)? else { return None };
            let (size, at) = (size as usize, at as usize);
            let private = dict(d.get(at..at.checked_add(size)?)?);
            index(d, at + offset(&private, 19)?).map(|(subrs, _)| subrs)
        };
        let (mut locals, mut matrices, mut select) = (Vec::new(), Vec::new(), Vec::new());
        if let Some(at) = offset(&top, 0x0C24).filter(|_| cid) {
            let mut left = MAX_LOCALS;
            for (from, to) in index(d, at)?.0.into_iter().take(MAX_FONTS) {
                let font = dict(&d[from..to]);
                let subrs = local(&font).filter(|subrs| subrs.len() <= left).unwrap_or_default();
                left -= subrs.len();
                locals.push(subrs);
                matrices.push(matrix(&font));
            }
            select = fd_select(d, offset(&top, 0x0C25)?, count).unwrap_or_default();
        } else {
            locals.push(local(&top).unwrap_or_default());
        }
        let charset = match offset(&top, 15).unwrap_or(0) {
            0..=2 if cid => (0..=count.min(65535) as u16).collect(),
            0..=2 => (0..229).collect(),
            at => charset(d, at, count),
        };
        let encoding = match offset(&top, 16).unwrap_or(0) {
            0 | 1 => Vec::new(),
            at => encoding(d, at).unwrap_or_default(),
        };
        // CID のフォントは、行列が片方にだけあることも、両方にあることもある
        let matrix = matrix(&top).unwrap_or(if matrices.iter().any(Option::is_some) {
            [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
        } else {
            [0.001, 0.0, 0.0, 0.001, 0.0, 0.0]
        });
        let names = OnceCell::new();
        Some(Cff {
            chars,
            global,
            strings,
            locals,
            select,
            matrices,
            charset,
            encoding,
            names,
            cid,
            matrix,
            steps: Cell::new(0),
            data,
        })
    }

    /// 使っているメモリの目安
    pub fn size(&self) -> usize {
        let places = [&self.chars, &self.global, &self.strings].into_iter().chain(&self.locals).map(Vec::len);
        let names = if self.cid { 0 } else { self.chars.len() * (MAX_NAME + 33) };
        self.data.len() + places.sum::<usize>() * 16 + self.charset.len() * 2 + self.select.len() + names
    }

    pub fn glyphs(&self) -> usize {
        self.chars.len()
    }

    pub fn by_cid(&self, cid: u32) -> Option<u16> {
        self.charset.iter().position(|&c| u32::from(c) == cid).map(|g| g as u16)
    }

    pub fn by_name(&self, name: &str) -> Option<u16> {
        let names = self.names.get_or_init(|| {
            let standard: Vec<&str> = names::strings().collect();
            let mut names = BTreeMap::new();
            for (gid, &id) in self.charset.iter().enumerate().take(self.chars.len()) {
                let id = usize::from(id);
                let own = || self.strings.get(id - standard.len()).map(|&(from, to)| &self.data[from..to]);
                if let Some(name) = standard.get(id).map(|name| name.as_bytes()).or_else(own) {
                    if name.len() <= MAX_NAME {
                        names.entry(name.to_vec()).or_insert(gid as u16);
                    }
                }
            }
            names
        });
        names.get(name.as_bytes()).copied()
    }

    /// フォント自身の符号
    pub fn by_code(&self, code: u8) -> Option<u16> {
        if self.encoding.is_empty() {
            return self.by_name(names::standard_name(code)?);
        }
        self.encoding.get(usize::from(code)).copied().filter(|&g| g != 0)
    }

    /// 字の輪郭と、フォントの辞書の行列（フォント単位）
    pub fn outline(&self, gid: u16) -> Option<(Path, Option<[f32; 6]>)> {
        let font = usize::from(self.select.get(usize::from(gid)).copied().unwrap_or(0));
        let mut machine = Machine::new(self, self.locals.get(font).map_or(&[], |l| &l[..]));
        machine.glyph(usize::from(gid));
        machine.close();
        self.steps.set(MAX_STEPS - machine.steps);
        Some((machine.out.finish()?, self.matrices.get(font).copied().flatten()))
    }
}

fn fd_select(d: &[u8], at: usize, count: usize) -> Option<Vec<u8>> {
    if uint(d, at, 1)? == 0 {
        return d.get(at + 1..at + 1 + count).map(<[u8]>::to_vec);
    }
    let mut out = Vec::new();
    for i in 0..uint(d, at + 1, 2)? {
        let (font, next) = (uint(d, at + 5 + i * 3, 1)?, uint(d, at + 6 + i * 3, 2)?);
        out.resize(next.min(count).max(out.len()), font as u8);
    }
    Some(out)
}

fn charset(d: &[u8], at: usize, count: usize) -> Vec<u16> {
    let mut out = Vec::from([0]);
    let format = uint(d, at, 1).unwrap_or(0);
    let mut at = at + 1;
    while out.len() < count {
        let Some(first) = uint(d, at, 2) else { break };
        at += 2;
        let more = if format == 0 { 0 } else { uint(d, at, format.min(2)).unwrap_or(0) };
        at += if format == 0 { 0 } else { format.min(2) };
        out.extend((first..=first + more).take(count - out.len()).map(|id| id as u16));
    }
    out
}

fn encoding(d: &[u8], at: usize) -> Option<Vec<u16>> {
    let mut out = alloc::vec![0u16; 256];
    let format = uint(d, at, 1)?;
    let count = uint(d, at + 1, 1)?;
    let mut gid = 1;
    for i in 0..count {
        if format & 127 == 0 {
            out[uint(d, at + 2 + i, 1)?] = gid;
            gid += 1;
        } else {
            let (first, more) = (uint(d, at + 2 + i * 2, 1)?, uint(d, at + 3 + i * 2, 1)?);
            for code in first..=first + more {
                if let Some(slot) = out.get_mut(code) {
                    *slot = gid;
                }
                gid += 1;
            }
        }
    }
    Some(out)
}

// Type 2 の字の手続きを動かす
struct Machine<'a> {
    font: &'a Cff,
    local: &'a [(usize, usize)],
    out: PathBuilder,
    stack: Vec<f32>,
    store: [f32; 32],
    x: f32,
    y: f32,
    hints: usize,
    width: bool, // 幅を読み終えた
    open: bool,
    accent: bool, // アクセント付きの字の部品を描いている
    steps: u32,
}

impl<'a> Machine<'a> {
    fn new(font: &'a Cff, local: &'a [(usize, usize)]) -> Machine<'a> {
        let (stack, store) = (Vec::with_capacity(48), [0.0; 32]);
        Machine {
            font,
            local,
            out: PathBuilder::new(),
            stack,
            store,
            x: 0.0,
            y: 0.0,
            hints: 0,
            width: false,
            open: false,
            accent: false,
            steps: MAX_STEPS,
        }
    }

    fn glyph(&mut self, gid: usize) {
        if let Some(&(from, to)) = self.font.chars.get(gid) {
            let font = self.font;
            self.run(&font.data[from..to], 0);
        }
    }

    fn close(&mut self) {
        if core::mem::take(&mut self.open) {
            self.out.close();
        }
    }

    // 先頭に幅が付いていれば外す
    fn args(&mut self, even: Option<usize>) {
        if !core::mem::replace(&mut self.width, true) {
            let extra = match even {
                Some(n) => self.stack.len() > n,
                None => self.stack.len() % 2 == 1,
            };
            if extra {
                self.stack.remove(0);
            }
        }
    }

    fn move_by(&mut self, dx: f32, dy: f32) {
        self.close();
        self.x += dx;
        self.y += dy;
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

    // 終わったら true
    fn run(&mut self, code: &[u8], depth: u32) -> bool {
        let mut at = 0;
        while let Some(&b) = code.get(at) {
            at += 1;
            self.steps = self.steps.saturating_sub(1);
            if self.steps == 0 || self.stack.len() > 512 {
                return true;
            }
            let byte = |i: usize| f32::from(code.get(i).copied().unwrap_or(0));
            match b {
                28 => {
                    self.stack.push(f32::from(uint(code, at, 2).unwrap_or(0) as u16 as i16));
                    at += 2;
                }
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
                    self.stack.push(uint(code, at, 4).unwrap_or(0) as u32 as i32 as f32 / 65536.0);
                    at += 4;
                }
                10 | 29 => {
                    let subrs = if b == 10 { self.local } else { &self.font.global };
                    let bias = if subrs.len() < 1240 {
                        107
                    } else if subrs.len() < 33900 {
                        1131
                    } else {
                        32768
                    };
                    let index = self.stack.pop().unwrap_or(0.0) as i32 + bias;
                    if let Some(&(from, to)) = usize::try_from(index).ok().and_then(|i| subrs.get(i))
                        && depth < 10
                    {
                        let font = self.font;
                        if self.run(&font.data[from..to], depth + 1) {
                            return true;
                        }
                    }
                }
                11 => return false,
                14 => {
                    self.args(Some(if self.stack.len() >= 4 { 4 } else { 0 }));
                    // アクセント付きの字を、2 つの字で組む古い形
                    if let &[dx, dy, base, accent] = &self.stack[..]
                        && !core::mem::replace(&mut self.accent, true)
                    {
                        self.close();
                        self.stack.clear();
                        let find = |code: f32| self.font.by_name(names::standard_name(code as u8)?);
                        for (gid, x, y) in [(find(base), 0.0, 0.0), (find(accent), dx, dy)] {
                            (self.x, self.y, self.width, self.hints) = (x, y, false, 0);
                            if let Some(&(from, to)) = gid.and_then(|g| self.font.chars.get(usize::from(g))) {
                                let font = self.font;
                                self.run(&font.data[from..to], 0);
                            }
                            self.close();
                            self.stack.clear();
                        }
                    }
                    return true;
                }
                1 | 3 | 18 | 23 => {
                    self.args(None);
                    self.hints += self.stack.len() / 2;
                    self.stack.clear();
                }
                19 | 20 => {
                    self.args(None);
                    self.hints += self.stack.len() / 2;
                    self.stack.clear();
                    at += self.hints.div_ceil(8);
                }
                12 => {
                    let op = code.get(at).copied().unwrap_or(0);
                    at += 1;
                    self.escape(op);
                }
                _ => self.draw(b),
            }
        }
        false
    }

    fn draw(&mut self, op: u8) {
        match op {
            21 => {
                self.args(Some(2));
                if let &[.., dx, dy] = &self.stack[..] {
                    self.move_by(dx, dy);
                }
            }
            22 => {
                self.args(Some(1));
                let dx = self.stack.last().copied().unwrap_or(0.0);
                self.move_by(dx, 0.0);
            }
            4 => {
                self.args(Some(1));
                let dy = self.stack.last().copied().unwrap_or(0.0);
                self.move_by(0.0, dy);
            }
            _ => {}
        }
        let s = core::mem::take(&mut self.stack);
        let six = |c: &[f32]| <[f32; 6]>::try_from(c).unwrap();
        match op {
            5 => s.chunks_exact(2).for_each(|c| self.line(c[0], c[1])),
            6 | 7 => {
                for (i, &d) in s.iter().enumerate() {
                    if (i % 2 == 0) == (op == 6) { self.line(d, 0.0) } else { self.line(0.0, d) }
                }
            }
            8 => s.chunks_exact(6).for_each(|c| self.curve(six(c))),
            24 if s.len() >= 2 => {
                let (curves, line) = s.split_at(s.len() - 2);
                curves.chunks_exact(6).for_each(|c| self.curve(six(c)));
                self.line(line[0], line[1]);
            }
            25 if s.len() >= 6 => {
                let (lines, curve) = s.split_at(s.len() - 6);
                lines.chunks_exact(2).for_each(|c| self.line(c[0], c[1]));
                self.curve(six(curve));
            }
            26 | 27 => {
                let odd = s.len() % 4 == 1;
                let mut first = if odd { s[0] } else { 0.0 };
                for c in s[usize::from(odd)..].chunks_exact(4) {
                    let side = core::mem::take(&mut first);
                    self.curve(if op == 26 {
                        [side, c[0], c[1], c[2], 0.0, c[3]]
                    } else {
                        [c[0], side, c[1], c[2], c[3], 0.0]
                    });
                }
            }
            30 | 31 => {
                let mut level = op == 31;
                let n = s.len() / 4;
                for (i, c) in s.chunks_exact(4).enumerate() {
                    let last = if i + 1 == n && s.len() % 4 == 1 { s[s.len() - 1] } else { 0.0 };
                    self.curve(if level {
                        [c[0], 0.0, c[1], c[2], last, c[3]]
                    } else {
                        [0.0, c[0], c[1], c[2], c[3], last]
                    });
                    level = !level;
                }
            }
            _ => {}
        }
        self.stack = s;
        self.stack.clear();
    }

    fn escape(&mut self, op: u8) {
        let s = &mut self.stack;
        match op {
            34..=37 => {
                let s = core::mem::take(&mut self.stack);
                match (op, &s[..]) {
                    (34, &[a, b, c, d, e, f, g, ..]) => {
                        self.curve([a, 0.0, b, c, d, 0.0]);
                        self.curve([e, 0.0, f, -c, g, 0.0]);
                    }
                    (35, s) if s.len() >= 12 => {
                        self.curve(s[..6].try_into().unwrap());
                        self.curve(s[6..12].try_into().unwrap());
                    }
                    (36, &[a, b, c, d, e, f, g, h, i, ..]) => {
                        self.curve([a, b, c, d, e, 0.0]);
                        self.curve([f, 0.0, g, h, i, -(b + d + h)]);
                    }
                    (37, &[a, b, c, d, e, f, g, h, i, j, last, ..]) => {
                        self.curve([a, b, c, d, e, f]);
                        let (dx, dy) = (a + c + e + g + i, b + d + f + h + j);
                        let (x, y) = if dx.abs() > dy.abs() { (last, -dy) } else { (-dx, last) };
                        self.curve([g, h, i, j, x, y]);
                    }
                    _ => {}
                }
                return;
            }
            _ => {}
        }
        // 計算（使うフォントは少ない）
        let mut pop = || s.pop().unwrap_or(0.0);
        let value = match op {
            9 => pop().abs(),
            10 => pop() + pop(),
            11 => -pop() + pop(),
            12 => {
                let b = pop();
                pop() / if b == 0.0 { 1.0 } else { b }
            }
            14 => -pop(),
            18 => {
                pop();
                return;
            }
            20 => {
                let (i, v) = (pop() as usize, pop());
                if let Some(slot) = self.store.get_mut(i) {
                    *slot = v;
                }
                return;
            }
            21 => self.store.get(pop() as usize).copied().unwrap_or(0.0),
            22 => {
                let (b, a, y, x) = (pop(), pop(), pop(), pop());
                if a <= b { x } else { y }
            }
            24 => pop() * pop(),
            26 => libm::sqrtf(pop()),
            27 => {
                let v = pop();
                s.push(v);
                v
            }
            28 => {
                let (b, a) = (pop(), pop());
                s.push(b);
                a
            }
            _ => {
                s.clear();
                return;
            }
        };
        s.push(value);
    }
}
