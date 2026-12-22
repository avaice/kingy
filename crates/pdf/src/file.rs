//! ファイルの構造。相互参照の表から、番号のついた値を読む
use crate::Error;
use crate::crypt::{Crypt, Method, Params};
use crate::filter::{self, Predictor};
use crate::object::{Dict, Lexer, Obj, Stream, Token, is_space};
use alloc::borrow::Cow;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

const MAX_NUMBER: u32 = 1 << 23; // 番号の上限
const MAX_LINKS: usize = 32; // 参照の参照をたどる回数

#[derive(Clone, Copy)]
enum Entry {
    At(usize, u16),   // ファイルの中の場所、世代
    Packed(u32, u32), // まとめたストリームの番号、その中の順番
}

// まとめたストリームの中身（値、番号と場所）
type Packed = Rc<(Vec<u8>, Vec<(u32, usize)>)>;

pub struct File {
    data: Vec<u8>,
    entries: BTreeMap<u32, Entry>,
    pub trailer: Dict,
    crypt: Option<Crypt>,
    cache: RefCell<BTreeMap<u32, Obj>>,
    packed: RefCell<BTreeMap<u32, Option<Packed>>>,
    busy: RefCell<BTreeSet<u32>>, // 読んでいる途中のもの（自分を参照する壊れたファイルで止まらないように）
}

/// 解いた中身と、画像の圧縮が残っていればその名前と引数
pub struct Decoded<'a> {
    pub data: Cow<'a, [u8]>,
    pub image: Option<(Vec<u8>, Obj)>,
}

fn find(data: &[u8], what: &[u8], from: usize) -> Option<usize> {
    let first = *what.first()?;
    let mut at = from;
    loop {
        at += data.get(at..)?.iter().position(|&b| b == first)?;
        if data[at..].starts_with(what) {
            return Some(at);
        }
        at += 1;
    }
}

fn find_last(data: &[u8], what: &[u8]) -> Option<usize> {
    (0..data.len().saturating_sub(what.len() - 1)).rev().find(|&at| data[at..].starts_with(what))
}

impl File {
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub fn open(mut data: Vec<u8>) -> Result<File, Error> {
        // 前にごみがあれば、場所は「%PDF-」から数える
        let head = find(&data[..data.len().min(4096)], b"%PDF-", 0).ok_or(Error::NotPdf)?;
        if head > 0 {
            data.drain(..head);
        }
        let mut file = File {
            data,
            entries: BTreeMap::new(),
            trailer: Dict::default(),
            crypt: None,
            cache: RefCell::default(),
            packed: RefCell::default(),
            busy: RefCell::default(),
        };
        if file.read_tables().is_none() || !file.has_pages() {
            file.rebuild();
        }
        file.unlock()?;
        if !file.has_pages() {
            return Err(Error::Broken);
        }
        Ok(file)
    }

    fn has_pages(&self) -> bool {
        self.dict(&self.trailer, "Root").is_some_and(|root| self.dict(&root, "Pages").is_some())
    }

    fn read_tables(&mut self) -> Option<()> {
        let tail = self.data.len().saturating_sub(2048);
        let at = tail + find_last(&self.data[tail..], b"startxref")?;
        let mut next = Some(Lexer::new(&self.data, at + 9).integer()? as usize);
        let mut seen = BTreeSet::new();
        while let Some(at) = next.take() {
            if !seen.insert(at) {
                break;
            }
            let trailer = self.read_table(at)?;
            // 新しい表と古い表の間に、ストリームの表がはさまる形
            if let Some(at) = trailer.raw("XRefStm").and_then(Obj::int)
                && seen.insert(at as usize)
            {
                self.read_table(at as usize);
            }
            next = trailer.raw("Prev").and_then(Obj::int).map(|at| at as usize);
            for (key, value) in trailer.0 {
                if self.trailer.0.iter().all(|(k, _)| *k != key) {
                    self.trailer.0.push((key, value));
                }
            }
        }
        Some(())
    }

    fn read_table(&mut self, at: usize) -> Option<Dict> {
        let mut entries = Vec::new();
        let trailer;
        let mut lexer = Lexer::new(&self.data, at);
        lexer.skip_space();
        if self.data[lexer.pos..].starts_with(b"xref") {
            lexer.pos += 4;
            loop {
                let Some(mut first) = lexer.integer() else { break };
                let count = lexer.integer()?;
                for i in 0..count {
                    let (at, generation) = (lexer.integer()?, lexer.integer()?);
                    let Token::Word(kind) = lexer.next()? else { return None };
                    // 番号が 1 から始まってしまっている表を直す
                    if i == 0 && first == 1 && kind == b"f" && generation == 65535 {
                        first = 0;
                    }
                    if kind == b"n" && first + i <= u64::from(MAX_NUMBER) {
                        entries.push(((first + i) as u32, Entry::At(at as usize, generation as u16)));
                    }
                }
            }
            let Token::Word(b"trailer") = lexer.next()? else { return None };
            trailer = (**lexer.object()?.dict()?).clone();
        } else {
            let (_, obj) = self.object_at(at)?;
            let Obj::Stream(stream) = &obj else { return None };
            let dict = &stream.dict;
            let table = self.decode(stream).data.into_owned();
            let widths: Vec<usize> =
                self.array(dict, "W")?.iter().map(|w| w.int().unwrap_or(0).clamp(0, 8) as usize).collect();
            let [w0, w1, w2] = widths[..] else { return None };
            let size = dict.raw("Size").and_then(Obj::int)?;
            let index = self
                .array(dict, "Index")
                .map_or_else(|| [0, size].to_vec(), |a| a.iter().filter_map(Obj::int).collect());
            let mut rows = table.chunks_exact((w0 + w1 + w2).max(1));
            let read = |b: &[u8]| b.iter().fold(0u64, |v, &b| v << 8 | u64::from(b));
            'all: for pair in index.chunks_exact(2) {
                for i in 0..pair[1].max(0) {
                    let Some(row) = rows.next() else { break 'all };
                    let number = pair[0].saturating_add(i);
                    if !(0..=i64::from(MAX_NUMBER)).contains(&number) {
                        break;
                    }
                    let (a, b) = (read(&row[w0..w0 + w1]), read(&row[w0 + w1..]));
                    match if w0 == 0 { 1 } else { read(&row[..w0]) } {
                        1 => entries.push((number as u32, Entry::At(a as usize, b as u16))),
                        2 => entries.push((number as u32, Entry::Packed(a as u32, b as u32))),
                        _ => {}
                    }
                }
            }
            trailer = (**dict).clone();
        }
        // 先に読んだもの（新しいもの）を優先する
        for (number, entry) in entries {
            self.entries.entry(number).or_insert(entry);
        }
        Some(trailer)
    }

    /// 表が壊れているとき、「1 0 obj」を探して作り直す
    fn rebuild(&mut self) {
        self.entries.clear();
        self.cache.take();
        self.packed.take();
        let mut trailer = Dict::default();
        let mut streams = Vec::new();
        let mut at = 0;
        while let Some(found) = find(&self.data, b"obj", at) {
            at = found + 3;
            if found >= 3 && self.data[found - 3..found] == *b"end" {
                continue;
            }
            // 後ろから、世代と番号を読む
            let mut pos = found;
            let mut back = |data: &[u8]| {
                while pos > 0 && is_space(data[pos - 1]) {
                    pos -= 1;
                }
                let end = pos;
                while pos > 0 && data[pos - 1].is_ascii_digit() {
                    pos -= 1;
                }
                core::str::from_utf8(&data[pos..end]).ok()?.parse::<u32>().ok().map(|v| (v, pos))
            };
            let (Some((generation, _)), Some((number, start))) = (back(&self.data), back(&self.data)) else { continue };
            if number > MAX_NUMBER {
                continue;
            }
            self.entries.insert(number, Entry::At(start, generation as u16));
            if let Some((_, obj)) = self.object_at(start) {
                if let Obj::Stream(stream) = &obj {
                    at = at.max(stream.end);
                    match stream.dict.raw("Type").and_then(Obj::name) {
                        Some(b"ObjStm") => streams.push(number),
                        Some(b"XRef") => trailer.0.splice(0..0, stream.dict.0.iter().cloned()).for_each(drop),
                        _ => {}
                    }
                } else if let Obj::Dict(dict) = &obj
                    && dict.raw("Type").and_then(Obj::name) == Some(b"Catalog")
                {
                    trailer.0.push((b"Root".as_slice().into(), Obj::Ref(number)));
                }
            }
        }
        let mut at = 0;
        while let Some(found) = find(&self.data, b"trailer", at) {
            at = found + 7;
            if let Some(Obj::Dict(dict)) = Lexer::new(&self.data, at).object() {
                trailer.0.splice(0..0, dict.0.iter().cloned());
            }
        }
        self.trailer = trailer;
        // 暗号があると中を読めないので、先に鍵を作る
        let _ = self.unlock();
        // 同じ番号のものは、ファイルの後ろにあるものが新しい
        let mut places: BTreeMap<u32, usize> = self
            .entries
            .iter()
            .filter_map(|(&n, e)| if let Entry::At(at, _) = e { Some((n, *at)) } else { None })
            .collect();
        for number in streams {
            let (Some(&place), Some(packed)) = (places.get(&number), self.packed(number)) else { continue };
            for (i, &(inner, _)) in packed.1.iter().enumerate() {
                if inner <= MAX_NUMBER && places.get(&inner).is_none_or(|&p| p < place) {
                    self.entries.insert(inner, Entry::Packed(number, i as u32));
                    places.insert(inner, place);
                }
            }
        }
        self.cache.take();
        if !self.has_pages() {
            let root =
                self.entries.keys().copied().find(|&n| {
                    self.load(n).dict().is_some_and(|d| d.raw("Type").and_then(Obj::name) == Some(b"Catalog"))
                });
            if let Some(root) = root {
                self.trailer.0.insert(0, (b"Root".as_slice().into(), Obj::Ref(root)));
            }
        }
    }

    fn unlock(&mut self) -> Result<(), Error> {
        if self.crypt.is_some() {
            return Ok(());
        }
        let Some(raw) = self.trailer.raw("Encrypt") else { return Ok(()) };
        let encrypt = self.resolve(raw);
        let Some(dict) = encrypt.dict() else { return Ok(()) };
        if self.name(dict, "Filter").as_deref() != Some(b"Standard") {
            return Err(Error::Password);
        }
        let version = self.int(dict, "V").unwrap_or(0);
        let revision = self.int(dict, "R").unwrap_or(0);
        let mut length = (self.int(dict, "Length").unwrap_or(40) / 8).clamp(0, 32) as usize;
        let (mut streams, mut strings) = (Method::Rc4, Method::Rc4);
        if version >= 4 {
            length = 16;
            let filters = self.dict(dict, "CF");
            let method = |key| {
                let name = self.name(dict, key)?;
                let filter = self.dict(filters.as_ref()?, core::str::from_utf8(&name).ok()?)?;
                Some(match &*self.name(&filter, "CFM")? {
                    b"V2" => Method::Rc4,
                    b"AESV2" | b"AESV3" => Method::Aes,
                    _ => Method::None,
                })
            };
            streams = method("StmF").unwrap_or(Method::None);
            strings = method("StrF").unwrap_or(Method::None);
        }
        let text = |key| self.get(dict, key).str().map(<[u8]>::to_vec).unwrap_or_default();
        let (owner, user, user_key) = (text("O"), text("U"), text("UE"));
        let id = self
            .array(&self.trailer, "ID")
            .and_then(|id| id.first().and_then(|id| self.resolve(id).str().map(<[u8]>::to_vec)));
        let crypt = Crypt::open(&Params {
            revision,
            length,
            owner: &owner,
            user: &user,
            user_key: &user_key,
            permissions: self.int(dict, "P").unwrap_or(0),
            id: id.as_deref().unwrap_or(&[]),
            streams,
            strings,
            metadata: !matches!(self.get(dict, "EncryptMetadata"), Obj::Bool(false)),
        });
        let crypt = crypt.ok_or(Error::Password)?;
        // 鍵を作る前に読んだものには、解いていない文字列が入っている
        self.cache.take();
        self.packed.take();
        self.cache.borrow_mut().extend(if let Some(Obj::Ref(n)) = self.trailer.raw("Encrypt") {
            Some((*n, encrypt.clone()))
        } else {
            None
        });
        self.crypt = Some(crypt);
        Ok(())
    }

    // 「番号 世代 obj」から始まる値
    fn object_at(&self, at: usize) -> Option<(u32, Obj)> {
        let mut lexer = Lexer::new(&self.data, at);
        let (number, generation) = (lexer.integer()? as u32, lexer.integer()? as u16);
        let Token::Word(b"obj") = lexer.next()? else { return None };
        let obj = lexer.object()?;
        let Obj::Dict(dict) = &obj else { return Some((number, obj)) };
        lexer.skip_space();
        if !self.data[lexer.pos..].starts_with(b"stream") {
            return Some((number, obj));
        }
        let mut start = lexer.pos + 6;
        if self.data.get(start) == Some(&b'\r') {
            start += 1;
        }
        if self.data.get(start) == Some(&b'\n') {
            start += 1;
        }
        let start = start.min(self.data.len());
        let length = self.get(dict, "Length").int().unwrap_or(-1);
        let end = usize::try_from(length).ok().and_then(|n| start.checked_add(n)).filter(|&end| {
            let mut lexer = Lexer::new(&self.data, end);
            end <= self.data.len() && {
                lexer.skip_space();
                self.data[lexer.pos..].starts_with(b"endstream")
            }
        });
        let end = end.or_else(|| find(&self.data, b"endstream", start)).unwrap_or(self.data.len());
        Some((
            number,
            Obj::Stream(Rc::new(Stream { dict: dict.clone(), start, end, id: (number, generation), inline: None })),
        ))
    }

    fn packed(&self, number: u32) -> Option<Packed> {
        if let Some(found) = self.packed.borrow().get(&number) {
            return found.clone();
        }
        let read = || {
            let Some(Entry::At(at, _)) = self.entries.get(&number) else { return None };
            let (_, Obj::Stream(stream)) = self.object_at(*at)? else { return None };
            let count = self.int(&stream.dict, "N")?;
            let first = self.int(&stream.dict, "First")? as usize;
            let data = self.decode(&stream).data.into_owned();
            let mut lexer = Lexer::new(&data, 0);
            let mut places = Vec::new();
            for _ in 0..count {
                let (Some(number), Some(at)) = (lexer.integer(), lexer.integer()) else { break };
                places.push((number as u32, first.saturating_add(at as usize)));
            }
            Some(Rc::new((data, places)))
        };
        let packed = read();
        self.packed.borrow_mut().insert(number, packed.clone());
        packed
    }

    fn load(&self, number: u32) -> Obj {
        if let Some(obj) = self.cache.borrow().get(&number) {
            return obj.clone();
        }
        if !self.busy.borrow_mut().insert(number) {
            return Obj::Null;
        }
        let obj = match self.entries.get(&number) {
            Some(&Entry::At(at, generation)) => match self.object_at(at) {
                Some((found, obj)) if found == number => self.open_strings(obj, (number, generation), 0),
                _ => Obj::Null,
            },
            Some(&Entry::Packed(stream, index)) => self
                .packed(stream)
                .and_then(|packed| {
                    let place = packed.1.get(index as usize).filter(|p| p.0 == number);
                    let &(_, at) = place.or_else(|| packed.1.iter().find(|p| p.0 == number))?;
                    Lexer::new(&packed.0, at).object()
                })
                .unwrap_or(Obj::Null),
            None => Obj::Null,
        };
        self.busy.borrow_mut().remove(&number);
        self.cache.borrow_mut().insert(number, obj.clone());
        obj
    }

    // 文字列の暗号を解く
    fn open_strings(&self, obj: Obj, id: (u32, u16), depth: usize) -> Obj {
        let Some(crypt) = self.crypt.as_ref().filter(|c| c.strings != Method::None && depth < 64) else { return obj };
        let dict = |dict: &Dict| {
            Rc::new(Dict(
                dict.0.iter().map(|(k, v)| (k.clone(), self.open_strings(v.clone(), id, depth + 1))).collect(),
            ))
        };
        match &obj {
            Obj::Str(text) => Obj::Str(crypt.decrypt(crypt.strings, id, text).into()),
            Obj::Arr(items) => {
                Obj::Arr(Rc::new(items.iter().map(|v| self.open_strings(v.clone(), id, depth + 1)).collect()))
            }
            Obj::Dict(d) => Obj::Dict(dict(d)),
            Obj::Stream(s) => {
                Obj::Stream(Rc::new(Stream { dict: dict(&s.dict), start: s.start, end: s.end, id: s.id, inline: None }))
            }
            _ => obj,
        }
    }

    /// 参照なら、指しているもの
    pub fn resolve(&self, obj: &Obj) -> Obj {
        let mut obj = obj.clone();
        for _ in 0..MAX_LINKS {
            let Obj::Ref(number) = obj else { return obj };
            obj = self.load(number);
        }
        Obj::Null
    }

    pub fn get(&self, dict: &Dict, key: &str) -> Obj {
        dict.raw(key).map_or(Obj::Null, |obj| self.resolve(obj))
    }

    pub fn dict(&self, dict: &Dict, key: &str) -> Option<Rc<Dict>> {
        self.get(dict, key).dict().cloned()
    }

    pub fn stream(&self, dict: &Dict, key: &str) -> Option<Rc<Stream>> {
        if let Obj::Stream(stream) = self.get(dict, key) { Some(stream) } else { None }
    }

    /// 配列。中の参照もたどる
    pub fn array(&self, dict: &Dict, key: &str) -> Option<Vec<Obj>> {
        self.items(&self.get(dict, key))
    }

    pub fn items(&self, obj: &Obj) -> Option<Vec<Obj>> {
        if let Obj::Arr(items) = self.resolve(obj) {
            Some(items.iter().map(|v| self.resolve(v)).collect())
        } else {
            None
        }
    }

    pub fn numbers(&self, dict: &Dict, key: &str) -> Option<Vec<f64>> {
        self.array(dict, key).map(|items| items.iter().map(|v| v.num().unwrap_or(0.0)).collect())
    }

    /// 数が N 個の配列
    pub fn floats<const N: usize>(&self, dict: &Dict, key: &str) -> Option<[f64; N]> {
        self.numbers(dict, key)?.get(..N)?.try_into().ok()
    }

    pub fn num(&self, dict: &Dict, key: &str) -> Option<f64> {
        self.get(dict, key).num()
    }

    pub fn int(&self, dict: &Dict, key: &str) -> Option<i64> {
        self.get(dict, key).int()
    }

    pub fn name(&self, dict: &Dict, key: &str) -> Option<Rc<[u8]>> {
        if let Obj::Name(name) = self.get(dict, key) { Some(name) } else { None }
    }

    /// 圧縮を解く。画像の圧縮は残す
    pub fn decode<'a>(&'a self, stream: &'a Stream) -> Decoded<'a> {
        let list = |long: &str, short: &str| {
            let value = stream.dict.raw(long).or_else(|| stream.dict.raw(short).filter(|_| stream.inline.is_some()));
            let value = value.map_or(Obj::Null, |v| self.resolve(v));
            self.items(&value).unwrap_or_else(|| if matches!(value, Obj::Null) { Vec::new() } else { [value].to_vec() })
        };
        let filters = list("Filter", "F");
        let params = list("DecodeParms", "DP");
        let mut data = Cow::Borrowed(match &stream.inline {
            Some(data) => &**data,
            None => &self.data[stream.start..stream.end.max(stream.start)],
        });
        let own = |name: &Obj| name.name() == Some(b"Crypt");
        let plain =
            stream.inline.is_some()
                || filters.first().is_some_and(own)
                || stream.dict.raw("Type").and_then(Obj::name).is_some_and(|t| {
                    t == b"XRef" || t == b"Metadata" && self.crypt.as_ref().is_some_and(|c| !c.metadata)
                });
        if let Some(crypt) = self.crypt.as_ref().filter(|_| !plain) {
            data = Cow::Owned(crypt.decrypt(crypt.streams, stream.id, &data));
        }
        for (i, filter) in filters.iter().enumerate() {
            let param = params.get(i).cloned().unwrap_or(Obj::Null);
            let int = |key, default| param.dict().and_then(|d| self.int(d, key)).unwrap_or(default);
            let name = filter.name().unwrap_or(b"");
            let out = match name {
                b"FlateDecode" | b"Fl" => filter::flate(&data),
                b"LZWDecode" | b"LZW" => filter::lzw(&data, int("EarlyChange", 1) != 0),
                b"ASCIIHexDecode" | b"AHx" => filter::ascii_hex(&data),
                b"ASCII85Decode" | b"A85" => {
                    let start = data.iter().position(|&b| !is_space(b)).unwrap_or(0);
                    filter::ascii85(&data[start..])
                }
                b"RunLengthDecode" | b"RL" => filter::run_length(&data),
                b"Crypt" => continue,
                _ => return Decoded { data, image: Some((name.to_vec(), param)) },
            };
            data = Cow::Owned(if matches!(name, b"FlateDecode" | b"Fl" | b"LZWDecode" | b"LZW") {
                let predictor = Predictor {
                    kind: int("Predictor", 1),
                    colors: int("Colors", 1).clamp(1, 32) as usize,
                    bits: int("BitsPerComponent", 8).clamp(1, 16) as usize,
                    columns: int("Columns", 1).clamp(1, 1 << 20) as usize,
                };
                filter::predict(out, &predictor)
            } else {
                out
            });
        }
        Decoded { data, image: None }
    }
}
