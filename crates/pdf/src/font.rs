//! フォント。文字列を字に分け、幅と輪郭を引く
use crate::cff::Cff;
use crate::cmap::CMap;
use crate::file::File;
use crate::glyf::TrueType;
use crate::meter::{Held, Meter};
use crate::names::{self, Base};
use crate::object::{Dict, Obj, Stream};
use crate::type1::Type1;
use crate::{japan1, widths};
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use tiny_skia::{Path, Transform};

const BASE: usize = 4096; // フォント 1 つが、中身のほかに使う量
const MAX_FILE: usize = 32 << 20; // 埋め込まれたファイルの大きさ
const SPARE: usize = 16 << 20; // 埋め込まれたファイルには使わず、代わりのフォントで描くために空けておく量

pub type Table = Rc<BTreeMap<char, u16>>;

enum Program {
    None,
    TrueType(TrueType),
    Cff(Cff),
    Type1(Type1),
    Type3(BTreeMap<Vec<u8>, Rc<Stream>>),
}

#[derive(Clone)]
pub enum Glyph {
    None,
    Path(Rc<Path>),   // 1 em を 1 とした輪郭
    Text(char),       // 埋め込まれていない字。内蔵のフォントで描く
    Proc(Rc<Stream>), // Type 3 の描画の手続き
}

pub struct Char {
    pub glyph: Glyph,
    pub width: Option<f32>, // 1 em を 1 とした送り。書かれていなければ None
    pub origin: (f32, f32), // 縦書きのときの、字の原点から見た書く位置
    pub space: bool,        // 単語の間隔を足す字
}

// 複数バイトの符号のフォント（Type 0）
struct Composite {
    cmap: CMap,
    to_glyph: Option<Vec<u8>>,
    japanese: bool,
    default: f32,
    widths: BTreeMap<u32, f32>,
    vertical: (f32, f32),          // 縦書きの既定の（原点の高さ, 送り）
    tall: BTreeMap<u32, [f32; 3]>, // 送り、原点
}

pub struct Font {
    program: Program,
    composite: Option<Composite>,
    to_unicode: Option<CMap>,
    base: Option<Base>,
    names: BTreeMap<u8, String>, // Differences
    symbolic: bool,
    first: usize,
    widths: Vec<f32>,
    missing: Option<f32>,
    name: String,
    pub style: font::Style,
    pub matrix: Transform, // Type 3 の字の座標から 1 em
    pub resources: Option<Rc<Dict>>,
    glyphs: RefCell<BTreeMap<u32, Glyph>>,
    held: Held,
    remade: Cell<u32>, // 覚えられずに作った字の手間（描画の命令の数に直したもの）
    pub reduced: bool, // メモリが足りず、埋め込まれたファイルを使っていない
}

fn transform(m: [f32; 6]) -> Transform {
    Transform::from_row(m[0], m[1], m[2], m[3], m[4], m[5])
}

impl Font {
    /// メモリが足りなければ、埋め込まれたファイルを使わない。それでも足りなければ None
    pub fn read(file: &File, dict: &Dict, meter: &Meter) -> Option<Font> {
        let held = meter.take(BASE)?;
        let subtype = file.name(dict, "Subtype");
        let child = file.array(dict, "DescendantFonts").and_then(|list| list.first()?.dict().cloned());
        let child = child.filter(|_| subtype.as_deref() == Some(b"Type0"));
        let inner: &Dict = child.as_deref().unwrap_or(dict);
        let descriptor = file.dict(inner, "FontDescriptor");
        let name = file.name(inner, "BaseFont").or_else(|| file.name(dict, "BaseFont"));
        let name = name.map(|n| String::from_utf8_lossy(&n).into_owned()).unwrap_or_default();
        let flags = descriptor.as_ref().and_then(|d| file.int(d, "Flags")).unwrap_or(0);
        let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
        let style = font::Style {
            mono: flags & 1 != 0 || has(&["Courier", "Mono", "Consolas"]),
            bold: flags & 1 << 18 != 0 || has(&["Bold", "Black", "Heavy"]),
            italic: flags & 64 != 0 || has(&["Italic", "Oblique"]),
        };

        let mut font = Font {
            program: Program::None,
            composite: None,
            to_unicode: file.stream(dict, "ToUnicode").map(|s| CMap::parse(&file.decode(&s), None)),
            base: None,
            names: BTreeMap::new(),
            symbolic: flags & 4 != 0,
            first: file.int(dict, "FirstChar").unwrap_or(0).clamp(0, 255) as usize,
            widths: file
                .numbers(dict, "Widths")
                .unwrap_or_default()
                .iter()
                .take(256)
                .map(|&w| w as f32 / 1000.0)
                .collect(),
            missing: descriptor.as_ref().and_then(|d| file.num(d, "MissingWidth")).map(|w| w as f32 / 1000.0),
            name,
            style,
            matrix: Transform::identity(),
            resources: file.dict(dict, "Resources"),
            glyphs: RefCell::default(),
            held,
            remade: Cell::new(0),
            reduced: false,
        };
        let map = font.to_unicode.as_ref().map_or(0, |map| map.size);
        let resources = font.resources.as_ref().map_or(0, |dict| dict.size());
        if !font.held.add(map + resources) {
            meter.refuse();
            return None;
        }
        if subtype.as_deref() == Some(b"Type3") {
            font.read_type3(file, dict);
        } else if let Some(descriptor) = &descriptor {
            let left = font.held.left();
            match program(file, descriptor).filter(|(_, size)| size + SPARE <= left && font.held.add(*size)) {
                Some((program, _)) => font.program = program,
                None => font.reduced = true,
            }
        }
        if child.is_some() {
            let composite = composite(file, dict, inner);
            let maps = composite.widths.len() * 16 + composite.tall.len() * 32 + composite.cmap.size;
            if !font.held.add(maps + composite.to_glyph.as_ref().map_or(0, Vec::len)) {
                meter.refuse();
                return None;
            }
            font.composite = Some(composite);
        } else {
            font.read_encoding(file, &file.get(dict, "Encoding"));
        }
        Some(font)
    }

    fn read_type3(&mut self, file: &File, dict: &Dict) {
        let matrix = file.floats::<6>(dict, "FontMatrix").unwrap_or([0.001, 0.0, 0.0, 0.001, 0.0, 0.0]);
        self.matrix = transform(matrix.map(|v| v as f32));
        // 幅も字の座標で書かれている
        self.widths.iter_mut().for_each(|w| *w *= 1000.0 * self.matrix.sx);
        self.missing = Some(0.0);
        let mut procs = BTreeMap::new();
        if let Some(list) = file.dict(dict, "CharProcs") {
            for (name, value) in &list.0 {
                if let Obj::Stream(stream) = file.resolve(value) {
                    if !self.held.add(name.len() + 96 + stream.dict.size()) {
                        break;
                    }
                    procs.insert(name.to_vec(), stream);
                }
            }
        }
        self.program = Program::Type3(procs);
    }

    fn read_encoding(&mut self, file: &File, encoding: &Obj) {
        let known = |name: &[u8]| match name {
            b"WinAnsiEncoding" => Some(Base::WinAnsi),
            b"MacRomanEncoding" => Some(Base::MacRoman),
            b"StandardEncoding" => Some(Base::Standard),
            _ => None,
        };
        self.base = encoding.name().and_then(known);
        if let Some(dict) = encoding.dict() {
            self.base = file.name(dict, "BaseEncoding").as_deref().and_then(known);
            let mut code = 0i64;
            for item in file.array(dict, "Differences").unwrap_or_default() {
                match &item {
                    Obj::Name(name) => {
                        if let Ok(at) = u8::try_from(code) {
                            self.names.insert(at, String::from_utf8_lossy(name).into_owned());
                        }
                        code += 1;
                    }
                    _ => code = item.int().unwrap_or(code),
                }
            }
        }
        if self.base.is_none() && matches!(self.program, Program::None) {
            self.base = Some(if self.name.contains("Symbol") {
                Base::Symbol
            } else if self.name.contains("Dingbats") {
                Base::Dingbats
            } else {
                Base::WinAnsi
            });
        }
    }

    pub fn size(&self) -> usize {
        self.held.size()
    }

    /// 前に聞いてから、覚えられずに作った字の手間
    pub fn take_remade(&self) -> u32 {
        self.remade.take()
    }

    pub fn vertical(&self) -> bool {
        self.composite.as_ref().is_some_and(|c| c.cmap.vertical)
    }

    pub fn is_type3(&self) -> bool {
        matches!(self.program, Program::Type3(_))
    }

    /// 文字列の先頭の 1 字と、残り
    pub fn next<'a>(&self, text: &'a [u8], table: &dyn Fn() -> Table) -> Option<(Char, &'a [u8])> {
        let &first = text.first()?;
        let Some(composite) = &self.composite else {
            let width = self.widths.get(usize::from(first).wrapping_sub(self.first)).copied();
            let width =
                width.or_else(|| if self.widths.is_empty() { widths::standard(&self.name, first) } else { None });
            let char = Char {
                glyph: self.cached(u32::from(first), || self.simple(first)),
                width: width.or(self.missing.filter(|&w| w > 0.0 || !self.widths.is_empty())),
                origin: (0.0, 0.0),
                space: first == b' ',
            };
            return Some((char, &text[1..]));
        };
        let (code, len) = composite.cmap.next(text);
        let cid = composite.cmap.cid(code, len, table);
        let mut width = cid.and_then(|cid| composite.widths.get(&cid)).copied().unwrap_or(composite.default);
        let mut origin = (0.0, 0.0);
        if composite.cmap.vertical {
            let (height, advance) = composite.vertical;
            let [advance, x, y] =
                cid.and_then(|cid| composite.tall.get(&cid)).copied().unwrap_or([advance, width / 2.0, height]);
            width = advance;
            origin = (x, y);
        }
        let glyph = self.cached(code, || self.composite(composite, code, len, cid));
        let space = len == 1 && code == 32;
        Some((Char { glyph, width: Some(width), origin, space }, &text[len.max(1)..]))
    }

    fn cached(&self, code: u32, make: impl FnOnce() -> Glyph) -> Glyph {
        if let Some(glyph) = self.glyphs.borrow().get(&code) {
            return glyph.clone();
        }
        let glyph = make();
        let points = if let Glyph::Path(path) = &glyph { path.points().len() } else { 0 };
        // 残りが少なければ覚えず、毎回作る
        let size = 64 + points * 12;
        if size + SPARE / 2 <= self.held.left() && self.held.add(size) {
            self.glyphs.borrow_mut().insert(code, glyph.clone());
        } else {
            let steps = match &self.program {
                Program::TrueType(font) => font.steps(),
                Program::Cff(font) => font.steps.get(),
                Program::Type1(font) => font.steps.get(),
                _ => 0,
            };
            self.remade.update(|v| v.saturating_add(100 + points as u32 + steps));
        }
        glyph
    }

    // 符号の字
    fn text(&self, code: u8) -> Option<char> {
        let named = self.names.get(&code).and_then(|name| names::unicode(name));
        let listed = || self.to_unicode.as_ref().and_then(|map| map.text(u32::from(code)));
        named.or_else(listed).or_else(|| names::char_at(self.base.unwrap_or(Base::WinAnsi), code))
    }

    fn simple(&self, code: u8) -> Glyph {
        // Type 1 の字の名前の候補
        let find = |has: &dyn Fn(&str) -> bool| -> Option<String> {
            if let Some(name) = self.names.get(&code) {
                if has(name) {
                    return Some(name.clone());
                }
                return names::names_of(names::unicode(name)?).find(|name| has(name)).map(String::from);
            }
            let base = self.base?;
            if base == Base::Standard {
                return names::standard_name(code).filter(|name| has(name)).map(String::from);
            }
            names::names_of(names::char_at(base, code)?).find(|name| has(name)).map(String::from)
        };
        let path = match &self.program {
            Program::None => return self.fallback(self.text(code)),
            Program::Type3(procs) => {
                let name = self.names.get(&code).map(|n| n.as_bytes());
                return name.and_then(|name| procs.get(name)).map_or(Glyph::None, |s| Glyph::Proc(s.clone()));
            }
            Program::Type1(font) => find(&|name| font.has(name))
                .or_else(|| font.name_of(code).map(String::from))
                .and_then(|name| font.outline(&name)?.transform(transform(font.matrix))),
            Program::Cff(font) => {
                let gid = find(&|name| font.by_name(name).is_some()).and_then(|name| font.by_name(&name));
                cff_path(font, gid.or_else(|| font.by_code(code)).unwrap_or(0))
            }
            Program::TrueType(font) => {
                let gid = self.simple_gid(font, code);
                if gid == 0 {
                    return self.fallback(self.text(code).filter(|_| !self.symbolic));
                }
                truetype_path(font, gid)
            }
        };
        path.map_or(Glyph::None, |path| Glyph::Path(Rc::new(path)))
    }

    fn simple_gid(&self, font: &TrueType, code: u8) -> u16 {
        let raw = u32::from(code);
        let symbol = || {
            [raw, 0xF000 + raw, 0xF100 + raw]
                .into_iter()
                .map(|c| font.glyph(3, 0, c))
                .chain([font.glyph(1, 0, raw)])
                .find(|&g| g != 0)
        };
        let named = || {
            let name = self.names.get(&code);
            let c = match name {
                Some(name) => names::unicode(name),
                None => names::char_at(self.base.unwrap_or(Base::Standard), code),
            };
            let by_char = c.map(|c| font.unicode(c)).filter(|&g| g != 0);
            // Mac の表だけのフォント
            let by_mac = || {
                let mac = (0x20..=0xFF).find(|&m| c.is_some() && names::char_at(Base::MacRoman, m) == c)?;
                Some(font.glyph(1, 0, u32::from(mac))).filter(|&g| g != 0)
            };
            let by_name = || name.map(|name| font.named(name)).filter(|&g| g != 0);
            // 「g12」のように、番号だけの名前
            let by_number = || {
                let digits = name?.trim_start_matches(|c: char| c.is_ascii_alphabetic());
                digits.parse().ok().filter(|&g: &u16| usize::from(g) < font.glyphs && c.is_none())
            };
            by_char.or_else(by_mac).or_else(by_name).or_else(by_number)
        };
        let known = self.base.is_some() || self.names.contains_key(&code);
        let found = if self.symbolic && (font.has_cmap(3, 0) || !known) {
            symbol().or_else(named)
        } else {
            named().or_else(symbol)
        };
        // 表のないフォントは、符号をそのまま番号にする
        found.unwrap_or(if (0..=3).all(|p| !font.has_cmap(p, 0) && !font.has_cmap(p, 1)) { u16::from(code) } else { 0 })
    }

    fn composite(&self, composite: &Composite, code: u32, len: usize, cid: Option<u32>) -> Glyph {
        let text = || {
            let known = composite.cmap.known_char(code, len);
            let listed = || self.to_unicode.as_ref().and_then(|map| map.text(code));
            let japanese = || japan1::unicode(u16::try_from(cid?).ok().filter(|_| composite.japanese)?);
            known.or_else(listed).or_else(japanese)
        };
        let mapped = |cid: u32| match &composite.to_glyph {
            Some(map) => crate::glyf::u16_at(map, cid as usize * 2).unwrap_or(0),
            None => cid as u16,
        };
        let path = match (&self.program, cid) {
            (Program::TrueType(font), Some(cid)) => {
                let gid = mapped(cid);
                if gid == 0 && cid != 0 {
                    return self.fallback(text());
                }
                truetype_path(font, gid)
            }
            (Program::Cff(font), Some(cid)) => {
                cff_path(font, if font.cid { font.by_cid(cid).unwrap_or(0) } else { mapped(cid) })
            }
            _ => return self.fallback(text()),
        };
        path.map_or(Glyph::None, |path| Glyph::Path(Rc::new(path)))
    }

    fn fallback(&self, c: Option<char>) -> Glyph {
        c.filter(|c| !c.is_whitespace() && !c.is_control()).map_or(Glyph::None, Glyph::Text)
    }
}

fn cff_path(font: &Cff, gid: u16) -> Option<Path> {
    let (path, inner) = font.outline(gid).filter(|_| usize::from(gid) < font.glyphs())?;
    let matrix = transform(font.matrix);
    path.transform(inner.map_or(matrix, |m| matrix.pre_concat(transform(m))))
}

fn truetype_path(font: &TrueType, gid: u16) -> Option<Path> {
    font.outline(gid)?.transform(Transform::from_scale(1.0 / font.upem, 1.0 / font.upem))
}

// 埋め込まれたフォントと、その大きさ。大きすぎれば None。種類は、書いてあるものではなく中身で決める
fn program(file: &File, descriptor: &Dict) -> Option<(Program, usize)> {
    let Some(stream) = ["FontFile2", "FontFile3", "FontFile"].iter().find_map(|key| file.stream(descriptor, key))
    else {
        return Some((Program::None, 0));
    };
    let data = file.unpack(&stream).most(MAX_FILE + 1).into_owned();
    if data.len() > MAX_FILE {
        return None;
    }
    let type1 = |data: &[u8]| Type1::open(data).map_or(Program::None, Program::Type1);
    let cff = |data| Cff::open(data).map_or(Program::None, Program::Cff);
    let program = if data.starts_with(b"%!") || data.first() == Some(&0x80) {
        type1(&data)
    } else if [&b"\0\x01\0\0"[..], b"true", b"OTTO", b"ttcf"].iter().any(|head| data.starts_with(head)) {
        match TrueType::open(data) {
            Some(font) => match font.cff {
                Some(place) => cff(font.table_data(place).to_vec()),
                None => Program::TrueType(font),
            },
            None => Program::None,
        }
    } else if data.first() == Some(&1) {
        cff(data)
    } else {
        type1(&data)
    };
    let size = match &program {
        Program::TrueType(font) => font.size(),
        Program::Cff(font) => font.size(),
        Program::Type1(font) => font.size(),
        _ => 0,
    };
    Some((program, size))
}

fn composite(file: &File, dict: &Dict, child: &Dict) -> Composite {
    let cmap = match file.get(dict, "Encoding") {
        Obj::Name(name) => CMap::named(&name),
        Obj::Stream(stream) => {
            let base = file.name(&stream.dict, "UseCMap").and_then(|name| CMap::named(&name));
            let mut map = CMap::parse(&file.decode(&stream), base);
            map.vertical |= file.int(&stream.dict, "WMode") == Some(1);
            Some(map)
        }
        _ => None,
    };
    let info = file.dict(child, "CIDSystemInfo");
    let ordering = info.and_then(|info| file.get(&info, "Ordering").str().map(<[u8]>::to_vec));
    let [height, advance] = file.floats::<2>(child, "DW2").unwrap_or([880.0, -1000.0]).map(|v| v as f32 / 1000.0);
    let mut out = Composite {
        cmap: cmap.unwrap_or_else(|| CMap::named(b"Identity-H").unwrap()),
        to_glyph: file.stream(child, "CIDToGIDMap").map(|s| file.unpack(&s).most(65536 * 2).into_owned()),
        japanese: ordering.as_deref() == Some(b"Japan1"),
        default: file.num(child, "DW").unwrap_or(1000.0) as f32 / 1000.0,
        widths: BTreeMap::new(),
        vertical: (height, advance),
        tall: BTreeMap::new(),
    };
    // 「最初の CID [幅 …]」か「最初 最後 幅」の並び
    let runs = |key: &str, size: usize, put: &mut dyn FnMut(u32, &[f32])| {
        let items = file.array(child, key).unwrap_or_default();
        let mut at = 0;
        while let Some(first) = items.get(at).and_then(Obj::int) {
            let first = first.clamp(0, 65535) as u32;
            if let Some(list) = items.get(at + 1).and_then(|v| file.items(v)) {
                let list: Vec<f32> = list.iter().map(|v| v.num().unwrap_or(0.0) as f32 / 1000.0).collect();
                (first..=65535).zip(list.chunks_exact(size)).for_each(|(cid, v)| put(cid, v));
                at += 2;
            } else {
                let Some(last) = items.get(at + 1).and_then(Obj::int) else { break };
                let Some(values) = items.get(at + 2..at + 2 + size) else { break };
                let values: Vec<f32> = values.iter().map(|v| v.num().unwrap_or(0.0) as f32 / 1000.0).collect();
                (first..=last.clamp(0, 65535) as u32).for_each(|cid| put(cid, &values));
                at += 2 + size;
            }
        }
    };
    runs("W", 1, &mut |cid, v| {
        out.widths.insert(cid, v[0]);
    });
    if out.cmap.vertical {
        runs("W2", 3, &mut |cid, v| {
            out.tall.insert(cid, [v[0], v[1], v[2]]);
        });
    }
    out
}
