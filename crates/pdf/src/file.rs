//! ファイルの構造。相互参照の表から、番号のついた値を読む
use crate::Error;
use crate::crypt::{Crypt, Method, Params};
use crate::filter::{self, MAX_OUT, Stages};
use crate::object::{Dict, Lexer, Obj, Stream, Token, is_space};
use crate::source::Source;
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

const MAX_NUMBER: u32 = 1 << 23; // 番号の上限
const MAX_LINKS: usize = 32; // 参照の参照をたどる回数
const MAX_ENTRIES: usize = 2_000_000; // 表に書かれたものの数
const MAX_CACHE: usize = 16 << 20; // 覚えておく値の量
const MAX_PACKED: usize = 32 << 20; // まとめたストリームの、解いた後の大きさと、覚えておく量
const MAX_PLACES: usize = 1 << 20; // まとめたストリームの中の値の数
const MAX_ITEMS: usize = 48 << 20; // 配列から参照しているものの量の合計
const MAX_WORK: usize = 1 << 30; // 開く、1 ページを描くといった 1 回の処理で、読む値の量の合計

#[derive(Clone, Copy)]
enum Entry {
    At(usize, u16),   // ファイルの中の場所、世代
    Packed(u32, u32), // まとめたストリームの番号、その中の順番
}

// まとめたストリームの中身（値、番号と場所）
type Packed = Rc<(Vec<u8>, Vec<(u32, usize)>)>;

pub struct File {
    pub source: Rc<Source>,
    head: usize, // 「%PDF-」の場所。表に書かれた場所は、ここから数える
    entries: BTreeMap<u32, Entry>,
    pub trailer: Dict,
    crypt: Option<Crypt>,
    password: String,
    cache: RefCell<BTreeMap<u32, (Obj, usize)>>, // 値と、その大きさ
    cached: Cell<usize>,                         // cache の量
    packed: RefCell<BTreeMap<u32, Option<Packed>>>,
    packed_size: Cell<usize>,     // packed の量
    work: Cell<usize>,            // あと読める量
    busy: RefCell<BTreeSet<u32>>, // 読んでいる途中のもの（自分を参照する壊れたファイルで止まらないように）
}

/// これから圧縮を解くストリーム
pub struct Unpack<'a> {
    file: &'a File,
    stream: &'a Stream,
    stages: Stages,
    pub image: Option<(Vec<u8>, Obj)>, // 画像の圧縮が残っていれば、その名前と引数
}

fn find_last(data: &[u8], what: &[u8]) -> Option<usize> {
    (0..data.len().saturating_sub(what.len() - 1)).rev().find(|&at| data[at..].starts_with(what))
}

// 「xref」で始まる表と、その後の辞書
fn plain_table(lexer: &mut Lexer) -> Option<(Vec<(u32, Entry)>, Dict)> {
    let mut entries = Vec::new();
    lexer.skip_space();
    lexer.pos += 4;
    while let Some(mut first) = lexer.integer() {
        let count = lexer.integer()?;
        for i in 0..count {
            let (at, generation) = (lexer.integer()?, lexer.integer()?);
            let Token::Word(kind) = lexer.next()? else { return None };
            // 番号が 1 から始まってしまっている表を直す
            if i == 0 && first == 1 && kind == b"f" && generation == 65535 {
                first = 0;
            }
            if kind == b"n" && first + i <= u64::from(MAX_NUMBER) && entries.len() < MAX_ENTRIES {
                entries.push(((first + i) as u32, Entry::At(at as usize, generation as u16)));
            }
        }
    }
    let Token::Word(b"trailer") = lexer.next()? else { return None };
    Some((entries, (**lexer.object()?.dict()?).clone()))
}

impl File {
    pub fn open(source: Rc<Source>, password: &str) -> Result<File, Error> {
        let head = source.get(0, 4096).windows(5).position(|w| w == b"%PDF-").ok_or(Error::NotPdf)?;
        let mut file = File {
            source,
            head,
            entries: BTreeMap::new(),
            trailer: Dict::default(),
            crypt: None,
            password: password.into(),
            cache: RefCell::default(),
            cached: Cell::new(0),
            packed: RefCell::default(),
            packed_size: Cell::new(0),
            work: Cell::new(MAX_WORK),
            busy: RefCell::default(),
        };
        // 暗号があると中を読めないので、先に鍵を作る
        let read = file.read_tables().is_some();
        if read {
            file.unlock()?;
        }
        if !read || !file.has_pages() {
            file.rebuild();
            file.unlock()?;
        }
        if !file.has_pages() {
            return Err(Error::Broken);
        }
        Ok(file)
    }

    /// 新しい処理を始める。忘れたものを読み直し続けて終わらなくならないように、処理ごとに量を限る
    pub fn start(&self) {
        self.work.set(MAX_WORK);
    }

    /// 読む量が上限に届いて、読むのをやめた
    pub fn is_spent(&self) -> bool {
        self.work.get() == 0
    }

    fn spend(&self, size: usize) {
        self.work.set(self.work.get().saturating_sub(size));
    }

    fn forget(&self) {
        self.cache.take();
        self.cached.set(0);
        self.packed.take();
        self.packed_size.set(0);
    }

    fn has_pages(&self) -> bool {
        self.dict(&self.trailer, "Root").is_some_and(|root| self.dict(&root, "Pages").is_some())
    }

    fn read_tables(&mut self) -> Option<()> {
        let tail = self.source.get(self.source.size().saturating_sub(2048), 2048);
        let at = find_last(&tail, b"startxref")?;
        let mut next = Some(Lexer::new(&tail, at + 9).integer()? as usize);
        drop(tail);
        let mut seen = BTreeSet::new();
        while let Some(at) = next.take() {
            if !seen.insert(at) {
                break;
            }
            let trailer = self.read_table(at.checked_add(self.head)?)?;
            // 新しい表と古い表の間に、ストリームの表がはさまる形
            if let Some(at) = trailer.raw("XRefStm").and_then(Obj::int)
                && seen.insert(at as usize)
            {
                self.read_table((at as usize).saturating_add(self.head));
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
        let mut entries;
        let trailer;
        let is_plain = |lexer: &mut Lexer| {
            lexer.skip_space();
            lexer.data[lexer.pos..].starts_with(b"xref").then_some(())
        };
        if self.source.parse(at, is_plain).is_some() {
            ((entries, trailer), _) = self.source.parse(at, plain_table)?;
        } else {
            entries = Vec::new();
            let (_, obj) = self.object_at(at)?;
            let Obj::Stream(stream) = &obj else { return None };
            let dict = &stream.dict;
            let table = self.decode(stream).into_owned();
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
                    if entries.len() >= MAX_ENTRIES {
                        break 'all;
                    }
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
            let entry = match entry {
                Entry::At(at, generation) => Entry::At(at.saturating_add(self.head), generation),
                packed => packed,
            };
            if self.entries.len() < MAX_ENTRIES {
                self.entries.entry(number).or_insert(entry);
            }
        }
        Some(trailer)
    }

    /// 表が壊れているとき、「1 0 obj」を探して作り直す
    fn rebuild(&mut self) {
        self.entries.clear();
        self.crypt = None;
        self.forget();
        let mut trailer = Dict::default();
        let mut streams = Vec::new();
        let mut at = 0;
        while let Some(found) = self.source.find(b"obj", at) {
            at = found + 3;
            let before = self.source.get(found.saturating_sub(64), found.min(64));
            if before.ends_with(b"end") {
                continue;
            }
            // 後ろから、世代と番号を読む
            let mut pos = before.len();
            let mut back = || {
                while pos > 0 && is_space(before[pos - 1]) {
                    pos -= 1;
                }
                let end = pos;
                while pos > 0 && before[pos - 1].is_ascii_digit() {
                    pos -= 1;
                }
                let value = core::str::from_utf8(&before[pos..end]).ok()?.parse::<u32>().ok()?;
                Some((value, found - (before.len() - pos)))
            };
            let (Some((generation, _)), Some((number, start))) = (back(), back()) else { continue };
            if number > MAX_NUMBER || self.entries.len() >= MAX_ENTRIES {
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
        while let Some(found) = self.source.find(b"trailer", at) {
            at = found + 7;
            if let Some((Obj::Dict(dict), _)) = self.source.parse(at, |lexer| lexer.object()) {
                trailer.0.splice(0..0, dict.0.iter().cloned());
            }
        }
        self.trailer = trailer;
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
                if inner <= MAX_NUMBER
                    && self.entries.len() < MAX_ENTRIES
                    && places.get(&inner).is_none_or(|&p| p < place)
                {
                    self.entries.insert(inner, Entry::Packed(number, i as u32));
                    places.insert(inner, place);
                }
            }
        }
        self.cache.take();
        self.cached.set(0);
        if !self.has_pages() {
            let root = self.entries.keys().copied().find(|&n| {
                self.load(n).0.dict().is_some_and(|d| d.raw("Type").and_then(Obj::name) == Some(b"Catalog"))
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
            return Err(Error::Unknown);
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
        let (owner, user, user_key, owner_key) = (text("O"), text("U"), text("UE"), text("OE"));
        let id = self
            .array(&self.trailer, "ID")
            .and_then(|id| id.first().and_then(|id| self.resolve(id).str().map(<[u8]>::to_vec)));
        let crypt = Crypt::open(&Params {
            revision,
            length,
            owner: &owner,
            user: &user,
            user_key: &user_key,
            owner_key: &owner_key,
            permissions: self.int(dict, "P").unwrap_or(0),
            id: id.as_deref().unwrap_or(&[]),
            password: &self.password,
            streams,
            strings,
            metadata: !matches!(self.get(dict, "EncryptMetadata"), Obj::Bool(false)),
        });
        let crypt = crypt.ok_or(Error::Password)?;
        // 鍵を作る前に読んだものには、解いていない文字列が入っている
        self.forget();
        self.cache.borrow_mut().extend(if let Some(Obj::Ref(n)) = self.trailer.raw("Encrypt") {
            Some((*n, (encrypt.clone(), encrypt.size())))
        } else {
            None
        });
        self.crypt = Some(crypt);
        Ok(())
    }

    // 「番号 世代 obj」から始まる値
    fn object_at(&self, at: usize) -> Option<(u32, Obj)> {
        let read = |lexer: &mut Lexer| {
            let (number, generation) = (lexer.integer()? as u32, lexer.integer()? as u16);
            let Token::Word(b"obj") = lexer.next()? else { return None };
            let obj = lexer.object()?;
            let mut stream = false;
            if let Obj::Dict(_) = &obj {
                lexer.skip_space();
                if lexer.data[lexer.pos..].starts_with(b"stream") {
                    stream = true;
                    lexer.pos += 6;
                    for end in [b'\r', b'\n'] {
                        lexer.pos += usize::from(lexer.peek() == Some(end));
                    }
                }
            }
            Some((number, generation, obj, stream))
        };
        let ((number, generation, obj, stream), start) = self.source.parse(at, read)?;
        let Obj::Dict(dict) = &obj else { return Some((number, obj)) };
        if !stream {
            return Some((number, obj));
        }
        let size = self.source.size();
        let length = self.get(dict, "Length").int().unwrap_or(-1);
        let end = usize::try_from(length).ok().and_then(|n| start.checked_add(n)).filter(|&end| {
            end <= size && {
                let after = self.source.get(end, 64);
                let mut lexer = Lexer::new(&after, 0);
                lexer.skip_space();
                after[lexer.pos..].starts_with(b"endstream")
            }
        });
        let end = end.or_else(|| self.source.find(b"endstream", start)).unwrap_or(size);
        Some((
            number,
            Obj::Stream(Rc::new(Stream { dict: dict.clone(), start, end, id: (number, generation), inline: None })),
        ))
    }

    fn packed(&self, number: u32) -> Option<Packed> {
        if let Some(found) = self.packed.borrow().get(&number) {
            return found.clone();
        }
        if self.is_spent() {
            return None;
        }
        let read = || {
            let Some(Entry::At(at, _)) = self.entries.get(&number) else { return None };
            let (_, Obj::Stream(stream)) = self.object_at(*at)? else { return None };
            let count = self.int(&stream.dict, "N")?;
            let first = self.int(&stream.dict, "First")? as usize;
            let data = self.unpack(&stream).most(MAX_PACKED).into_owned();
            self.spend(data.len() + (stream.end - stream.start));
            let mut lexer = Lexer::new(&data, 0);
            let mut places = Vec::new();
            for _ in 0..count.min(MAX_PLACES as i64) {
                let (Some(number), Some(at)) = (lexer.integer(), lexer.integer()) else { break };
                places.push((number as u32, first.saturating_add(at as usize)));
            }
            Some(Rc::new((data, places)))
        };
        let packed = read();
        if !self.source.failed() {
            let places = |p: &Packed| p.0.capacity() + p.1.capacity() * size_of::<(u32, usize)>();
            let size = 64 + packed.as_ref().map_or(0, places);
            let mut kept = self.packed.borrow_mut();
            if self.packed_size.get() + size > MAX_PACKED {
                kept.clear();
                self.packed_size.set(0);
            }
            self.packed_size.update(|v| v + size);
            if !self.is_spent() {
                kept.insert(number, packed.clone());
            }
        }
        packed
    }

    // 値と、その大きさ
    fn load(&self, number: u32) -> (Obj, usize) {
        if let Some(found) = self.cache.borrow().get(&number) {
            return found.clone();
        }
        if self.is_spent() || !self.busy.borrow_mut().insert(number) {
            return (Obj::Null, 0);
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
        let size = 64 + obj.size();
        self.spend(size);
        // 途中で読むのをやめたものは覚えない
        if !self.source.failed() && !self.is_spent() {
            // 多すぎれば忘れて、要るときに読み直す
            let mut cache = self.cache.borrow_mut();
            if self.cached.get() + size > MAX_CACHE {
                cache.clear();
                self.cached.set(0);
            }
            self.cached.update(|v| v + size);
            cache.insert(number, (obj.clone(), size));
        }
        (obj, size)
    }

    // 文字列の暗号を解く
    fn open_strings(&self, obj: Obj, id: (u32, u16), depth: usize) -> Obj {
        let Some(crypt) = self.crypt.as_ref().filter(|c| c.strings != Method::None && depth < 64) else { return obj };
        let dict = |dict: &Dict| {
            Rc::new(Dict::new(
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
        self.sized(obj).0
    }

    // 指しているものと、その大きさ（参照でなければ 0）
    fn sized(&self, obj: &Obj) -> (Obj, usize) {
        let mut found = (obj.clone(), 0);
        for _ in 0..MAX_LINKS {
            let Obj::Ref(number) = found.0 else { return found };
            found = self.load(number);
        }
        (Obj::Null, 0)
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

    /// 配列。中の参照もたどる（多すぎれば、残りは Null）
    pub fn array(&self, dict: &Dict, key: &str) -> Option<Vec<Obj>> {
        self.items(&self.get(dict, key))
    }

    pub fn items(&self, obj: &Obj) -> Option<Vec<Obj>> {
        if let Obj::Arr(items) = self.resolve(obj) {
            let mut left = MAX_ITEMS;
            let resolve = |v: &Obj| {
                if !matches!(v, Obj::Ref(_)) {
                    return v.clone();
                }
                if left == 0 {
                    return Obj::Null;
                }
                let (found, size) = self.sized(v);
                let fits = size <= left;
                left = if fits { left - size } else { 0 };
                if fits { found } else { Obj::Null }
            };
            Some(items.iter().map(resolve).collect())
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

    /// 圧縮を解く準備をする。画像の圧縮は残す
    pub fn unpack<'a>(&'a self, stream: &'a Stream) -> Unpack<'a> {
        let list = |long: &str, short: &str| {
            let value = stream.dict.raw(long).or_else(|| stream.dict.raw(short).filter(|_| stream.inline.is_some()));
            let value = value.map_or(Obj::Null, |v| self.resolve(v));
            self.items(&value).unwrap_or_else(|| if matches!(value, Obj::Null) { Vec::new() } else { [value].to_vec() })
        };
        let filters = list("Filter", "F");
        let params = list("DecodeParms", "DP");
        let mut out = Unpack { file: self, stream, stages: Vec::new(), image: None };
        let own = |name: &Obj| name.name() == Some(b"Crypt");
        let plain =
            stream.inline.is_some()
                || filters.first().is_some_and(own)
                || stream.dict.raw("Type").and_then(Obj::name).is_some_and(|t| {
                    t == b"XRef" || t == b"Metadata" && self.crypt.as_ref().is_some_and(|c| !c.metadata)
                });
        if let Some(crypt) = self.crypt.as_ref().filter(|c| !plain && c.streams != Method::None) {
            out.stages.push(crypt.open_stream(stream.id));
        }
        for (i, filter) in filters.iter().enumerate() {
            let param = params.get(i).cloned().unwrap_or(Obj::Null);
            let int = |key, default| param.dict().and_then(|d| self.int(d, key)).unwrap_or(default);
            let name = filter.name().unwrap_or(b"");
            out.stages.push(match name {
                b"FlateDecode" | b"Fl" => Box::new(filter::Flate::new()),
                b"LZWDecode" | b"LZW" => Box::new(filter::Lzw::new(int("EarlyChange", 1) != 0)),
                b"ASCIIHexDecode" | b"AHx" => Box::new(filter::Hex::default()),
                b"ASCII85Decode" | b"A85" => Box::new(filter::Ascii85::new()),
                b"RunLengthDecode" | b"RL" => Box::new(filter::RunLength::default()),
                b"Crypt" => continue,
                _ => {
                    out.image = Some((name.to_vec(), param));
                    break;
                }
            });
            if matches!(name, b"FlateDecode" | b"Fl" | b"LZWDecode" | b"LZW") && int("Predictor", 1) >= 2 {
                out.stages.push(Box::new(filter::Predictor::new(
                    int("Predictor", 1),
                    int("Colors", 1).clamp(1, 32) as usize,
                    int("BitsPerComponent", 8).clamp(1, 16) as usize,
                    int("Columns", 1).clamp(1, 1 << 20) as usize,
                )));
            }
        }
        out
    }

    /// 解いた中身
    pub fn decode<'a>(&'a self, stream: &'a Stream) -> Cow<'a, [u8]> {
        self.unpack(stream).all()
    }
}

impl<'a> Unpack<'a> {
    // 圧縮されたままの中身
    fn packed(&self, at: usize, length: usize) -> Cow<'a, [u8]> {
        match &self.stream.inline {
            Some(data) => {
                let at = at.min(data.len());
                Cow::Borrowed(&data[at..at.saturating_add(length).min(data.len())])
            }
            None => {
                let start = self.stream.start.saturating_add(at);
                self.file.source.get(start, length.min(self.stream.end.saturating_sub(start)))
            }
        }
    }

    /// まとめて解く。大きすぎれば、途中まで
    pub fn all(self) -> Cow<'a, [u8]> {
        self.most(MAX_OUT)
    }

    /// 先頭の most byte まで
    pub fn most(self, most: usize) -> Cow<'a, [u8]> {
        if self.stages.is_empty() {
            return self.packed(0, most);
        }
        let mut out: Vec<u8> = Vec::new();
        self.run(&mut |data| {
            let data = &data[..data.len().min(most - out.len())];
            if out.capacity() < out.len() + data.len() {
                // 2 倍ずつ、上限を超えないように広げる
                out.reserve_exact(out.len().max(data.len()).min(most - out.len()));
            }
            out.extend_from_slice(data);
            out.len() < most
        });
        Cow::Owned(out)
    }

    /// 少しずつ解いて渡す。sink が false を返したら終わる
    pub fn run(mut self, sink: &mut dyn FnMut(&[u8]) -> bool) {
        let mut at = 0;
        loop {
            let data = self.packed(at, 256 << 10);
            if data.is_empty() {
                break;
            }
            at += data.len();
            if !filter::feed(&mut self.stages, &data, sink) {
                return;
            }
        }
        filter::end(&mut self.stages, sink);
    }
}
