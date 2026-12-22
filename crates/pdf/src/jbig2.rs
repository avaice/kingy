//! JBIG2（ITU-T T.88）。PDF の中の、ファイルの頭のない形を読む
use crate::bits::{Bitmap, Bits};
use crate::ccitt;
use crate::mq::Decoder;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;

const MAX_PIXELS: u64 = 600 << 20; // 600dpi の A0 が入る
const MAX_ALL: u64 = 1 << 30;
const MAX_SYMBOLS: usize = 1 << 20;

// 残りの仕事の量（画素）。小さなデータで止まらなくなるのを防ぐ
struct Budget(u64);

impl Budget {
    fn bitmap(&mut self, width: usize, height: usize) -> Option<Bitmap> {
        let size = (width as u64).checked_mul(height as u64).filter(|&n| n <= MAX_PIXELS)?;
        self.0 = self.0.checked_sub(size + 64)?;
        Some(Bitmap::new(width, height))
    }
}

// 読んだ区画の結果。後の区画が使う
enum Part {
    Symbols(Rc<Symbols>),
    Patterns(Vec<Bitmap>),
    Region(Bitmap),
    Table(Rc<Huffman>),
}

struct Symbols {
    list: Vec<Rc<Bitmap>>,
    contexts: Option<Contexts>, // 続きの辞書が引き継ぐ
}

#[derive(Clone)]
struct Contexts {
    generic: Vec<u8>,
    refine: Vec<u8>,
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn uint(&mut self, size: usize) -> Option<u32> {
        let bytes = self.data.get(self.at..self.at + size)?;
        self.at += size;
        Some(bytes.iter().fold(0, |v, &b| v << 8 | u32::from(b)))
    }

    fn int(&mut self) -> Option<i32> {
        self.uint(4).map(|v| v as i32)
    }

    // 近くの画素の場所（x, y）を n 個
    fn places(&mut self, n: usize) -> Option<Vec<(i32, i32)>> {
        (0..n).map(|_| Some((i32::from(self.uint(1)? as i8), i32::from(self.uint(1)? as i8)))).collect()
    }

    fn rest(&self) -> &'a [u8] {
        &self.data[self.at.min(self.data.len())..]
    }
}

/// 読めた所までの絵（1 が黒）。globals は、ページの間で共有する部分
pub fn decode(globals: &[u8], data: &[u8], width: usize, height: usize) -> Option<Bitmap> {
    let mut page =
        Page { out: None, blank: None, parts: BTreeMap::new(), how: 0, budget: Budget(MAX_ALL), size: (width, height) };
    for data in [globals, data] {
        let mut reader = Reader { data, at: 0 };
        while let Some(segment) = segment(&mut reader) {
            // 1 つの区画が壊れていても、ほかは見せる
            let _ = page.read(&segment);
        }
    }
    page.fill();
    page.out
}

struct Segment<'a> {
    number: u32,
    kind: u32,
    uses: Vec<u32>,
    data: &'a [u8],
}

fn segment<'a>(r: &mut Reader<'a>) -> Option<Segment<'a>> {
    let number = r.uint(4)?;
    let flags = r.uint(1)?;
    let mut count = r.uint(1)?;
    if count >> 5 == 7 {
        r.at -= 1;
        count = r.uint(4)? & 0x1FFF_FFFF;
        r.at += (count as usize + 1).div_ceil(8);
    } else {
        count >>= 5;
    }
    if count as usize > r.data.len() {
        return None;
    }
    let size = if number <= 256 {
        1
    } else if number <= 65536 {
        2
    } else {
        4
    };
    let uses = (0..count).map(|_| r.uint(size)).collect::<Option<Vec<_>>>()?;
    r.uint(if flags & 0x40 != 0 { 4 } else { 1 })?;
    let length = r.uint(4)?;
    let rest = r.rest();
    let kind = flags & 63;
    let length = if length == u32::MAX {
        // 長さの書かれていない絵。終わりの印の後に、行の数がある
        let mark: &[u8] = if rest.get(17)? & 1 != 0 { &[0, 0] } else { &[0xFF, 0xAC] };
        rest.windows(2).skip(18).position(|w| w == mark).map_or(rest.len(), |at| at + 18 + 2 + 4)
    } else {
        length as usize
    };
    r.at += length.min(rest.len());
    Some(Segment { number, kind, uses, data: &rest[..length.min(rest.len())] })
}

struct Info {
    width: usize,
    height: usize,
    x: i32,
    y: i32,
    how: u32,
}

fn info(r: &mut Reader) -> Option<Info> {
    let (width, height) = (r.uint(4)? as usize, r.uint(4)? as usize);
    Some(Info { width, height, x: r.int()?, y: r.int()?, how: r.uint(1)? & 7 })
}

struct Page {
    out: Option<Bitmap>,
    blank: Option<(usize, usize, bool)>, // まだ何も描いていないページの、幅、高さ、黒か
    parts: BTreeMap<u32, Part>,
    how: u32,
    budget: Budget,
    size: (usize, usize), // PDF に書かれた大きさ
}

impl Page {
    // まだなければ、ページの絵を作る
    fn fill(&mut self) {
        let Some((width, height, black)) = self.blank.take() else { return };
        self.out = self.budget.bitmap(width, height);
        if let (true, Some(out)) = (black, &mut self.out) {
            out.data.fill(0xFF);
        }
    }

    fn read(&mut self, s: &Segment) -> Option<()> {
        let mut r = Reader { data: s.data, at: 0 };
        match s.kind {
            0 => {
                let symbols = self.dictionary(s, &mut r)?;
                self.parts.insert(s.number, Part::Symbols(Rc::new(symbols)));
            }
            4 | 6 | 7 => {
                let info = info(&mut r)?;
                let region = self.text(s, &mut r, &info)?;
                self.put(s, info, region, s.kind == 4);
            }
            16 => {
                let patterns = self.patterns(&mut r)?;
                self.parts.insert(s.number, Part::Patterns(patterns));
            }
            20 | 22 | 23 => {
                let info = info(&mut r)?;
                let region = self.halftone(s, &mut r, &info)?;
                self.put(s, info, region, s.kind == 20);
            }
            36 | 38 | 39 => {
                let mut info = info(&mut r)?;
                info.height = info.height.min(self.size.1.max(match (&self.out, self.blank) {
                    (_, Some((_, height, _))) => height,
                    (out, _) => out.as_ref().map_or(0, |out| out.height),
                }));
                let flags = r.uint(1)?;
                let template = flags >> 1 & 3;
                let region = if flags & 1 != 0 {
                    mmr(r.rest(), info.width, info.height, &mut self.budget)?.0
                } else {
                    let near = r.places(if template == 0 { 4 } else { 1 })?;
                    let generic = Generic { template, typical: flags & 8 != 0, near: &near, skip: None };
                    let mut contexts = vec![0; 1 << 16];
                    let mut coder = Decoder::new(r.rest());
                    generic.decode(&mut coder, &mut contexts, info.width, info.height, &mut self.budget)?
                };
                self.put(s, info, region, s.kind == 36);
            }
            40 | 42 | 43 => {
                let info = info(&mut r)?;
                let flags = r.uint(1)?;
                let near = if flags & 1 == 0 { r.places(2)? } else { Vec::new() };
                let found = s.uses.iter().find_map(|n| match self.parts.get(n) {
                    Some(Part::Region(region)) => Some(region.clone()),
                    _ => None,
                });
                let below = match found {
                    Some(region) => region,
                    None => {
                        // 今のページの同じ所を直す
                        self.fill();
                        let mut part = self.budget.bitmap(info.width, info.height)?;
                        part.combine(self.out.as_ref()?, info.x.checked_neg()?, info.y.checked_neg()?, 4);
                        part
                    }
                };
                let refine =
                    Refine { template: flags & 1, typical: flags & 2 != 0, near: &near, below: &below, dx: 0, dy: 0 };
                let (mut coder, mut contexts) = (Decoder::new(r.rest()), vec![0; 1 << 13]);
                let region = refine.decode(&mut coder, &mut contexts, info.width, info.height, &mut self.budget)?;
                self.put(s, info, region, s.kind == 40);
            }
            48 => {
                let (width, height) = (r.uint(4)? as usize, r.uint(4)?);
                r.at += 8;
                let flags = r.uint(1)?;
                let height = if height == u32::MAX { self.size.1 } else { height as usize };
                self.how = flags >> 3 & 3;
                (self.out, self.blank) = (None, Some((width, height, flags & 4 != 0)));
            }
            53 => {
                let table = Huffman::parse(r.data)?;
                self.parts.insert(s.number, Part::Table(Rc::new(table)));
            }
            _ => {}
        }
        Some(())
    }

    fn put(&mut self, s: &Segment, info: Info, region: Bitmap, keep: bool) {
        if keep {
            self.parts.insert(s.number, Part::Region(region));
            return;
        }
        // 白いページの全体に描くなら、2 枚は持たない
        let whole = self.blank == Some((region.width, region.height, false)) && (info.x, info.y) == (0, 0);
        if whole && matches!(info.how, 0 | 2 | 4) {
            (self.out, self.blank) = (Some(region), None);
            return;
        }
        self.fill();
        if let Some(out) = &mut self.out {
            out.combine(&region, info.x, info.y, info.how);
        }
    }

    // 使う辞書の字をすべて並べたもの
    fn symbols(&self, s: &Segment) -> Vec<Rc<Bitmap>> {
        let lists = s.uses.iter().filter_map(|n| match self.parts.get(n) {
            Some(Part::Symbols(symbols)) => Some(symbols),
            _ => None,
        });
        lists.flat_map(|symbols| symbols.list.iter().cloned()).collect()
    }

    fn tables(&self, s: &Segment) -> Vec<Rc<Huffman>> {
        let tables = s.uses.iter().filter_map(|n| match self.parts.get(n) {
            Some(Part::Table(table)) => Some(table.clone()),
            _ => None,
        });
        tables.collect()
    }

    fn dictionary(&mut self, s: &Segment, r: &mut Reader) -> Option<Symbols> {
        let flags = r.uint(2)?;
        let (huff, aggregate) = (flags & 1 != 0, flags & 2 != 0);
        let (template, refine_template) = (flags >> 10 & 3, flags >> 12 & 1);
        let near = r.places(if huff {
            0
        } else if template == 0 {
            4
        } else {
            1
        })?;
        let refine_near = r.places(if aggregate && refine_template == 0 { 2 } else { 0 })?;
        let (exported, new) = (r.uint(4)? as usize, r.uint(4)? as usize);
        let mut list = self.symbols(s);
        let old = list.len();
        if new > MAX_SYMBOLS || old > MAX_SYMBOLS || exported > old + new {
            return None;
        }

        let mut own = self.tables(s).into_iter();
        let mut table = |choice: u32, standard: &[usize]| -> Option<Rc<Huffman>> {
            match standard.get(choice as usize) {
                Some(&n) => Some(Rc::new(Huffman::standard(n))),
                None => own.next(),
            }
        };
        let tables = if huff {
            let heights = table(flags >> 2 & 3, &[4, 5])?;
            let widths = table(flags >> 4 & 3, &[2, 3])?;
            let sizes = table(flags >> 6 & 1, &[1])?;
            let counts = table(flags >> 7 & 1, &[1])?;
            Some([heights, widths, sizes, counts])
        } else {
            None
        };

        let before = s.uses.iter().rev().find_map(|n| match self.parts.get(n) {
            Some(Part::Symbols(symbols)) => symbols.contexts.clone(),
            _ => None,
        });
        let fresh = || Contexts { generic: vec![0; 1 << 16], refine: vec![0; 1 << 13] };
        let mut contexts = before.filter(|_| flags & 0x100 != 0).unwrap_or_else(fresh);

        let data = r.rest();
        let mut bits = Bits::new(data);
        let mut coder = Decoder::new(data);
        let mut ints = Integers::new(code_length(old + new, huff));
        let generic = Generic { template, typical: false, near: &near, skip: None };
        let budget = &mut self.budget;

        let mut height = 0usize;
        while list.len() < old + new {
            let grow = match &tables {
                Some(t) => t[0].read(&mut bits)??,
                None => ints.read(&mut coder, DH)?,
            };
            height = usize::try_from(height as i64 + i64::from(grow)).ok().filter(|&h| h <= 1 << 16)?;
            let (mut width, mut total) = (0usize, 0usize);
            let mut widths = Vec::new();
            loop {
                if coder.is_lost() || bits.is_over() && huff {
                    return None;
                }
                let grow = match &tables {
                    Some(t) => t[1].read(&mut bits)?,
                    None => ints.read(&mut coder, DW),
                };
                let Some(grow) = grow else { break };
                if list.len() + widths.len() >= old + new {
                    return None;
                }
                width = usize::try_from(width as i64 + i64::from(grow)).ok().filter(|&w| w <= 1 << 16)?;
                total += width;
                if huff && !aggregate {
                    widths.push(width);
                    continue;
                }
                let symbol = if !aggregate {
                    generic.decode(&mut coder, &mut contexts.generic, width, height, budget)?
                } else {
                    let count = match &tables {
                        Some(t) => t[3].read(&mut bits)??,
                        None => ints.read(&mut coder, AI)?,
                    };
                    let mut text = Text {
                        refine: true,
                        strips: 0,
                        corner: 1,
                        transposed: false,
                        how: 0,
                        offset: 0,
                        template: refine_template,
                        near: &refine_near,
                        symbols: &list,
                        codes: None,
                        tables: None,
                    };
                    if huff {
                        let length = code_length(old + new, true) as u8;
                        text.codes = Some(Huffman::codes(&vec![length; old + new])?);
                        text.tables = Some([6, 8, 11, 15, 15, 15, 15, 1].map(|n| Rc::new(Huffman::standard(n))));
                    }
                    if count == 1 {
                        text.single(&mut coder, &mut bits, &mut ints, &mut contexts.refine, width, height, budget)?
                    } else {
                        let out = budget.bitmap(width, height)?;
                        text.decode(
                            &mut coder,
                            &mut bits,
                            &mut ints,
                            &mut contexts.refine,
                            count.max(0) as u32,
                            out,
                            budget,
                        )?
                    }
                };
                list.push(Rc::new(symbol));
            }
            if let Some(tables) = tables.as_ref().filter(|_| !aggregate) {
                // 同じ高さの字が、横に並んだ 1 枚の絵になっている
                let size = tables[2].read(&mut bits)?? as usize;
                bits.align();
                let rest = data.get(bits.at / 8..)?;
                let strip = if size == 0 {
                    let mut strip = budget.bitmap(total, height)?;
                    let bytes = rest.get(..strip.data.len())?;
                    strip.data.copy_from_slice(bytes);
                    bits.at += bytes.len() * 8;
                    strip
                } else {
                    bits.at += size.checked_mul(8)?;
                    mmr(rest.get(..size)?, total, height, budget)?.0
                };
                let mut at = 0;
                for width in widths {
                    list.push(Rc::new(strip.columns(at, width)));
                    at += width;
                }
            }
        }

        // 外に出す字。出さない数と出す数が、交互に並ぶ
        let (mut out, mut at, mut keep) = (Vec::with_capacity(exported), 0, false);
        let standard = Huffman::standard(1);
        let mut empty = 0;
        while at < list.len() {
            let count = if huff { standard.read(&mut bits)?? } else { ints.read(&mut coder, EX)? } as usize;
            empty = if count == 0 { empty + 1 } else { 0 };
            if empty > 4 {
                return None;
            }
            let part = list.get(at..at.checked_add(count)?)?;
            if keep {
                out.extend_from_slice(part);
            }
            at += count;
            keep = !keep;
        }
        Some(Symbols { list: out, contexts: (flags & 0x200 != 0).then_some(contexts) })
    }

    fn text(&mut self, s: &Segment, r: &mut Reader, info: &Info) -> Option<Bitmap> {
        let flags = r.uint(2)?;
        let (huff, refine) = (flags & 1 != 0, flags & 2 != 0);
        let choices = if huff { r.uint(2)? } else { 0 };
        let template = flags >> 15 & 1;
        let near = r.places(if refine && template == 0 { 2 } else { 0 })?;
        let count = r.uint(4)?;
        let symbols = self.symbols(s);
        if symbols.is_empty() {
            return None;
        }
        let data = r.rest();
        let mut bits = Bits::new(data);
        let (mut codes, mut tables) = (None, None);
        if huff {
            let mut own = self.tables(s).into_iter();
            let mut table = |shift: u32, width: u32, standard: &[usize]| -> Option<Rc<Huffman>> {
                match standard.get((choices >> shift & ((1 << width) - 1)) as usize) {
                    Some(&n) => Some(Rc::new(Huffman::standard(n))),
                    None => own.next(),
                }
            };
            tables = Some([
                table(0, 2, &[6, 7])?,
                table(2, 2, &[8, 9, 10])?,
                table(4, 2, &[11, 12, 13])?,
                table(6, 2, &[14, 15])?,
                table(8, 2, &[14, 15])?,
                table(10, 2, &[14, 15])?,
                table(12, 2, &[14, 15])?,
                table(14, 1, &[1])?,
            ]);
            codes = Some(symbol_codes(&mut bits, symbols.len())?);
        }
        let offset = (flags >> 10 & 31) as i32;
        let text = Text {
            refine,
            strips: flags >> 2 & 3,
            corner: flags >> 4 & 3,
            transposed: flags & 0x40 != 0,
            how: flags >> 7 & 3,
            offset: if offset > 15 { offset - 32 } else { offset },
            template,
            near: &near,
            symbols: &symbols,
            codes,
            tables,
        };
        let mut out = self.budget.bitmap(info.width, info.height)?;
        if flags & 0x200 != 0 {
            out.data.fill(0xFF);
        }
        let mut ints = Integers::new(code_length(symbols.len(), huff));
        let mut contexts = vec![0; 1 << 13];
        text.decode(&mut Decoder::new(data), &mut bits, &mut ints, &mut contexts, count, out, &mut self.budget)
    }

    fn patterns(&mut self, r: &mut Reader) -> Option<Vec<Bitmap>> {
        let flags = r.uint(1)?;
        let (width, height) = (r.uint(1)? as usize, r.uint(1)? as usize);
        let count = r.uint(4)? as usize + 1;
        if width == 0 || height == 0 || count > 1 << 16 {
            return None;
        }
        let all = if flags & 1 != 0 {
            mmr(r.rest(), width * count, height, &mut self.budget)?.0
        } else {
            let near = [(-(width as i32), 0), (-3, -1), (2, -2), (-2, -2)];
            let generic = Generic { template: flags >> 1 & 3, typical: false, near: &near, skip: None };
            let mut coder = Decoder::new(r.rest());
            generic.decode(&mut coder, &mut vec![0; 1 << 16], width * count, height, &mut self.budget)?
        };
        Some((0..count).map(|i| all.columns(i * width, width)).collect())
    }

    // 濃さの格子を、模様の並びで描く
    fn halftone(&mut self, s: &Segment, r: &mut Reader, info: &Info) -> Option<Bitmap> {
        let flags = r.uint(1)?;
        let (columns, rows) = (r.uint(4)? as usize, r.uint(4)? as usize);
        let (x, y) = (i64::from(r.int()?), i64::from(r.int()?));
        let (dx, dy) = (i64::from(r.uint(2)?), i64::from(r.uint(2)?));
        let Some(Part::Patterns(patterns)) = s.uses.first().and_then(|n| self.parts.get(n)) else { return None };
        let budget = &mut self.budget;
        let mut out = budget.bitmap(info.width, info.height)?;
        if flags & 0x80 != 0 {
            out.data.fill(0xFF);
        }
        let place = |column: usize, row: usize| {
            let (m, n) = (row as i64, column as i64);
            ((x + m * dy + n * dx) >> 8, (y + m * dx - n * dy) >> 8)
        };
        let first = patterns.first()?;
        let skip = if flags & 8 != 0 {
            let mut skip = budget.bitmap(columns, rows)?;
            for row in 0..rows {
                for column in 0..columns {
                    let (x, y) = place(column, row);
                    if x + first.width as i64 <= 0
                        || x >= info.width as i64
                        || y + first.height as i64 <= 0
                        || y >= info.height as i64
                    {
                        Bitmap::fill(skip.row_mut(row), column, column + 1);
                    }
                }
            }
            Some(skip)
        } else {
            None
        };
        let template = flags >> 1 & 3;
        let near = [(if template <= 1 { 3 } else { 2 }, -1), (-3, -1), (2, -2), (-2, -2)];
        let generic = Generic { template, typical: false, near: &near, skip: skip.as_ref() };
        let mut coder = Decoder::new(r.rest());
        let mut contexts = vec![0; 1 << 16];
        let mut rest = r.rest();
        let depth = patterns.len().next_power_of_two().trailing_zeros();
        if (columns as u64).checked_mul(rows as u64)? > MAX_PIXELS / 16 {
            return None;
        }
        let mut values = vec![0u16; columns * rows];
        for _ in 0..depth {
            let plane = if flags & 1 != 0 {
                let (plane, used) = mmr(rest, columns, rows, budget)?;
                rest = &rest[used..];
                plane
            } else {
                generic.decode(&mut coder, &mut contexts, columns, rows, budget)?
            };
            // 1 つ上のビットとの違いで書かれている
            for (i, value) in values.iter_mut().enumerate() {
                let bit = plane.get((i % columns) as i32, (i / columns) as i32) as u16;
                *value = *value << 1 | (bit ^ *value & 1);
            }
        }
        for (i, &value) in values.iter().enumerate() {
            let (x, y) = place(i % columns, i / columns);
            let pattern = patterns.get(usize::from(value)).or(patterns.last())?;
            if let (Ok(x), Ok(y)) = (i32::try_from(x), i32::try_from(y)) {
                out.combine(pattern, x, y, flags >> 4 & 7);
            }
        }
        Some(out)
    }
}

fn mmr(data: &[u8], width: usize, height: usize, budget: &mut Budget) -> Option<(Bitmap, usize)> {
    budget.bitmap(width, height)?;
    Some(ccitt::decode(data, &ccitt::Params { k: -1, width, height: Some(height), align: false }))
}

// 字の番号のビット数
fn code_length(count: usize, huff: bool) -> u32 {
    count.max(1).next_power_of_two().trailing_zeros().max(u32::from(huff))
}

struct Generic<'a> {
    template: u32,
    typical: bool,          // 上と同じ行を省いている
    near: &'a [(i32, i32)], // 位置を選べる画素
    skip: Option<&'a Bitmap>,
}

// 近くの画素の並べ方。前の行までの何画素を、文脈のどのビットに置くか
struct Shape {
    same: u32,                          // 同じ行の、左の画素の数
    above: [(i32, u32); 2],             // 1 つ上と 2 つ上の行の（右端の画素, 画素の数）
    chosen: &'static [(u32, i32, i32)], // 位置を選べる画素の（ビット, ふつうの位置）
    typical: usize,
}

const SHAPES: [Shape; 4] = [
    Shape {
        same: 4,
        above: [(3, 7), (2, 5)],
        chosen: &[(4, 3, -1), (10, -3, -1), (11, 2, -2), (15, -2, -2)],
        typical: 0x9B25,
    },
    Shape { same: 3, above: [(3, 6), (2, 4)], chosen: &[(3, 3, -1)], typical: 0x0795 },
    Shape { same: 2, above: [(2, 5), (1, 3)], chosen: &[(2, 2, -1)], typical: 0x00E5 },
    Shape { same: 4, above: [(2, 6), (0, 0)], chosen: &[(4, 2, -1)], typical: 0x0195 },
];

impl Generic<'_> {
    fn decode(
        &self,
        coder: &mut Decoder,
        contexts: &mut [u8],
        width: usize,
        height: usize,
        budget: &mut Budget,
    ) -> Option<Bitmap> {
        let mut out = budget.bitmap(width, height)?;
        let shape = &SHAPES[self.template as usize];
        let moved: Vec<(u32, i32, i32)> = shape
            .chosen
            .iter()
            .zip(self.near)
            .filter(|((_, x, y), near)| (*x, *y) != **near)
            .map(|((bit, ..), &(x, y))| (*bit, x, y))
            .collect();
        let fixed = moved.iter().fold(usize::MAX, |mask, (bit, ..)| mask & !(1 << bit));
        let [(right1, count1), (right2, count2)] = shape.above;
        let (shift1, shift2) = (shape.same, shape.same + count1);
        let (mask0, mask1, mask2) = ((1usize << shape.same) - 1, (1usize << count1) - 1, (1usize << count2) - 1);
        // 1 画素 1 byte にした行。右に余白を付ける
        let mut lines = [vec![0u8; width + 4], vec![0u8; width + 4], vec![0u8; width + 4]];
        let mut same = false;
        for y in 0..height {
            if coder.is_lost() {
                break;
            }
            if self.typical {
                same ^= coder.bit(&mut contexts[shape.typical]) == 1;
                if same {
                    if y > 0 {
                        out.data.copy_within((y - 1) * out.stride..y * out.stride, y * out.stride);
                    }
                    lines.rotate_right(1);
                    let [line, above, _] = &mut lines;
                    line.copy_from_slice(above);
                    continue;
                }
            }
            lines.rotate_right(1);
            let [line, above, higher] = &mut lines;
            let mut left = 0usize;
            let mut one = above[..right1 as usize].iter().fold(0, |v, &b| v << 1 | usize::from(b));
            let mut two = higher[..right2 as usize].iter().fold(0, |v, &b| v << 1 | usize::from(b));
            for x in 0..width {
                one = (one << 1 | usize::from(above[x + right1 as usize])) & mask1;
                two = (two << 1 | usize::from(higher[x + right2 as usize])) & mask2;
                let mut context = left & mask0 | one << shift1 | two << shift2;
                if !moved.is_empty() {
                    context &= fixed;
                    for &(bit, dx, dy) in &moved {
                        let (x, y) = (x as i32 + dx, y as i32 + dy);
                        let value = if dy == 0 {
                            usize::try_from(x).map_or(0, |x| usize::from(line.get(x).copied().unwrap_or(0)))
                        } else {
                            out.get(x, y) as usize
                        };
                        context |= value << bit;
                    }
                }
                let skipped = self.skip.is_some_and(|skip| skip.get(x as i32, y as i32) == 1);
                let value = if skipped { 0 } else { coder.bit(&mut contexts[context]) as u8 };
                line[x] = value;
                left = left << 1 | usize::from(value);
            }
            for (byte, eight) in out.row_mut(y).iter_mut().zip(line[..width].chunks(8)) {
                *byte = eight.iter().enumerate().fold(0, |v, (i, &b)| v | b << (7 - i));
            }
        }
        Some(out)
    }
}

// ほかの絵との違いで書かれた絵
struct Refine<'a> {
    template: u32,
    typical: bool,
    near: &'a [(i32, i32)],
    below: &'a Bitmap,
    dx: i32, // below の位置
    dy: i32,
}

impl Refine<'_> {
    fn decode(
        &self,
        coder: &mut Decoder,
        contexts: &mut [u8],
        width: usize,
        height: usize,
        budget: &mut Budget,
    ) -> Option<Bitmap> {
        let mut out = budget.bitmap(width, height)?;
        let mut same = false;
        for y in 0..height as i32 {
            if coder.is_lost() {
                break;
            }
            if self.typical {
                same ^= coder.bit(&mut contexts[if self.template == 0 { 0x0100 } else { 0x0080 }]) == 1;
            }
            for x in 0..width as i32 {
                let (bx, by) = (x.wrapping_sub(self.dx), y.wrapping_sub(self.dy));
                let below = |dx: i32, dy: i32| self.below.get(bx.wrapping_add(dx), by.wrapping_add(dy));
                if same {
                    let middle = below(0, 0);
                    if (0..9).all(|i| below(i % 3 - 1, i / 3 - 1) == middle) {
                        if middle == 1 {
                            Bitmap::fill(out.row_mut(y as usize), x as usize, x as usize + 1);
                        }
                        continue;
                    }
                }
                let here = |dx: i32, dy: i32| out.get(x + dx, y + dy);
                let bits: [u32; 13] = if self.template == 0 {
                    let (a, b) = (self.near[0], self.near[1]);
                    [
                        here(-1, 0),
                        here(1, -1),
                        here(0, -1),
                        here(a.0, a.1),
                        below(1, 1),
                        below(0, 1),
                        below(-1, 1),
                        below(1, 0),
                        below(0, 0),
                        below(-1, 0),
                        below(1, -1),
                        below(0, -1),
                        below(b.0, b.1),
                    ]
                } else {
                    [
                        here(-1, 0),
                        here(1, -1),
                        here(0, -1),
                        here(-1, -1),
                        below(1, 1),
                        below(0, 1),
                        below(1, 0),
                        below(0, 0),
                        below(-1, 0),
                        below(0, -1),
                        0,
                        0,
                        0,
                    ]
                };
                let context = bits.iter().rev().fold(0, |v, b| v << 1 | b) as usize;
                if coder.bit(&mut contexts[context]) == 1 {
                    Bitmap::fill(out.row_mut(y as usize), x as usize, x as usize + 1);
                }
            }
        }
        Some(out)
    }
}

// 辞書の字を並べた絵
struct Text<'a> {
    refine: bool,
    strips: u32, // 1 度に置く行の数（2 の何乗か）
    corner: u32, // 字のどの角の位置が書かれているか（左下、左上、右下、右上）
    transposed: bool,
    how: u32,
    offset: i32,
    template: u32,
    near: &'a [(i32, i32)],
    symbols: &'a [Rc<Bitmap>],
    codes: Option<Huffman>,           // 字の番号
    tables: Option<[Rc<Huffman>; 8]>, // 行の頭、字の間、行の中の位置、大きさと位置の違い 4 つ、データの大きさ
}

impl Text<'_> {
    #[allow(clippy::too_many_arguments)]
    fn decode(
        &self,
        coder: &mut Decoder,
        bits: &mut Bits,
        ints: &mut Integers,
        contexts: &mut [u8],
        count: u32,
        mut out: Bitmap,
        budget: &mut Budget,
    ) -> Option<Bitmap> {
        let huff = self.tables.as_ref();
        let strip = 1i32 << self.strips;
        let read = |bits: &mut Bits, coder: &mut Decoder, ints: &mut Integers, table: usize, kind: usize| match huff {
            Some(tables) => tables[table].read(bits)?,
            None => ints.read(coder, kind),
        };
        let mut top = read(bits, coder, ints, 2, DT)?.checked_mul(-strip)?;
        let (mut first, mut done) = (0i32, 0);
        while done < count {
            top = top.checked_add(read(bits, coder, ints, 2, DT)?.checked_mul(strip)?)?;
            first = first.checked_add(read(bits, coder, ints, 0, FS)?)?;
            let mut at = first;
            loop {
                if coder.is_lost() || huff.is_some() && bits.is_over() {
                    return Some(out);
                }
                let inside = match (self.strips, huff) {
                    (0, _) => 0,
                    (n, Some(_)) => bits.read(n as usize) as i32,
                    _ => ints.read(coder, IT)?,
                };
                let t = top.checked_add(inside)?;
                let id = match &self.codes {
                    Some(codes) => codes.read(bits)?? as usize,
                    None => ints.id(coder),
                };
                let mut symbol = self.symbols.get(id).cloned();
                let refined =
                    self.refine && if huff.is_some() { bits.read(1) == 1 } else { ints.read(coder, RI)? != 0 };
                if refined {
                    let mut next = |i: usize| read(bits, coder, ints, 3 + i, RDW + i);
                    let (dw, dh, dx, dy) = (next(0)?, next(1)?, next(2)?, next(3)?);
                    let below = symbol.as_ref()?;
                    let width = usize::try_from(below.width as i64 + i64::from(dw)).ok()?;
                    let height = usize::try_from(below.height as i64 + i64::from(dh)).ok()?;
                    let (dx, dy) = ((dw >> 1).checked_add(dx)?, (dh >> 1).checked_add(dy)?);
                    let made = self.refined(below, (dx, dy), coder, bits, contexts, width, height, budget)?;
                    symbol = Some(Rc::new(made));
                }
                if let Some(symbol) = &symbol {
                    let (w, h) = (symbol.width as i32 - 1, symbol.height as i32 - 1);
                    let (right, bottom) = (self.corner >= 2, self.corner % 2 == 0);
                    let along = if self.transposed { h } else { w };
                    let before = if self.transposed { bottom } else { right };
                    if before {
                        at = at.checked_add(along)?;
                    }
                    let (x, y) = if self.transposed { (t, at) } else { (at, t) };
                    let (x, y) =
                        (x.checked_sub(if right { w } else { 0 })?, y.checked_sub(if bottom { h } else { 0 })?);
                    budget.0 = budget.0.checked_sub((symbol.data.len() as u64).min(out.data.len() as u64) + 8)?;
                    out.combine(symbol, x, y, self.how);
                    if !before {
                        at = at.checked_add(along)?;
                    }
                }
                done += 1;
                match read(bits, coder, ints, 1, DS) {
                    Some(gap) if done < count => at = at.checked_add(gap)?.checked_add(self.offset)?,
                    _ => break,
                }
            }
        }
        Some(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn refined(
        &self,
        below: &Bitmap,
        (dx, dy): (i32, i32),
        coder: &mut Decoder,
        bits: &mut Bits,
        contexts: &mut [u8],
        width: usize,
        height: usize,
        budget: &mut Budget,
    ) -> Option<Bitmap> {
        let refine = Refine { template: self.template, typical: false, near: self.near, below, dx, dy };
        let Some(tables) = &self.tables else { return refine.decode(coder, contexts, width, height, budget) };
        let size = tables[7].read(bits)?? as usize;
        bits.align();
        let from = bits.at / 8;
        let data = bits.data.get(from..from.checked_add(size)?)?;
        bits.at += size * 8;
        refine.decode(&mut Decoder::new(data), contexts, width, height, budget)
    }

    // 1 つの字を直しただけの字
    #[allow(clippy::too_many_arguments)]
    fn single(
        &self,
        coder: &mut Decoder,
        bits: &mut Bits,
        ints: &mut Integers,
        contexts: &mut [u8],
        width: usize,
        height: usize,
        budget: &mut Budget,
    ) -> Option<Bitmap> {
        let (id, dx, dy) = match (&self.codes, &self.tables) {
            (Some(codes), Some(tables)) => {
                (codes.read(bits)?? as usize, tables[5].read(bits)??, tables[6].read(bits)??)
            }
            _ => (ints.id(coder), ints.read(coder, RDW + 2)?, ints.read(coder, RDW + 3)?),
        };
        let below = self.symbols.get(id)?;
        self.refined(below, (dx, dy), coder, bits, contexts, width, height, budget)
    }
}

// 整数の種類
const DH: usize = 0;
const DW: usize = 1;
const EX: usize = 2;
const AI: usize = 3;
const DT: usize = 4;
const FS: usize = 5;
const DS: usize = 6;
const IT: usize = 7;
const RI: usize = 8;
const RDW: usize = 9; // 続けて、高さ、横の位置、縦の位置

// 算術符号で書かれた整数
struct Integers {
    contexts: Vec<[u8; 512]>,
    ids: Vec<u8>,
    length: u32,
}

impl Integers {
    fn new(length: u32) -> Integers {
        Integers { contexts: vec![[0; 512]; 13], ids: vec![0; 1 << length], length }
    }

    // None は、並びの終わり
    fn read(&mut self, coder: &mut Decoder, kind: usize) -> Option<i32> {
        let contexts = &mut self.contexts[kind];
        let mut before = 1usize;
        let mut bit = || {
            let bit = coder.bit(&mut contexts[before]);
            before = if before < 256 { before << 1 | bit as usize } else { (before << 1 | bit as usize) & 511 | 256 };
            bit
        };
        let negative = bit() == 1;
        const SIZES: [(u32, u32); 6] = [(2, 0), (4, 4), (6, 20), (8, 84), (12, 340), (32, 4436)];
        let mut size = 0;
        while size < 5 && bit() == 1 {
            size += 1;
        }
        let (count, base) = SIZES[size];
        let value = (0..count).fold(0u32, |v, _| v << 1 | bit()).wrapping_add(base) as i32;
        match (negative, value) {
            (true, 0) => None,
            (true, _) => Some(value.wrapping_neg()),
            _ => Some(value),
        }
    }

    fn id(&mut self, coder: &mut Decoder) -> usize {
        let mut before = 1usize;
        for _ in 0..self.length {
            before = before << 1 | coder.bit(&mut self.ids[before]) as usize;
        }
        before - (1 << self.length)
    }
}

// 1 行は（符号の長さ, 続けて読むビット数, 値の始まり）
struct Line {
    length: u8,
    extra: u8,
    base: i32,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Plain,
    Lower, // base から下へ
    End,   // 並びの終わり
}

struct Huffman {
    lines: Vec<(u32, Line)>, // 符号と、その意味
}

// 標準の表（B.1〜B.15）。L は下に続く行、E は並びの終わり
const STANDARD: [&str; 15] = [
    "1,4,0 2,8,16 3,16,272 3,32,65808",
    "1,0,0 2,0,1 3,0,2 4,3,3 5,6,11 6,32,75 6E",
    "8,8,-256 1,0,0 2,0,1 3,0,2 4,3,3 5,6,11 8L,32,-257 7,32,75 6E",
    "1,0,1 2,0,2 3,0,3 4,3,4 5,6,12 5,32,76",
    "7,8,-255 1,0,1 2,0,2 3,0,3 4,3,4 5,6,12 7L,32,-256 6,32,76",
    "5,10,-2048 4,9,-1024 4,8,-512 4,7,-256 5,6,-128 5,5,-64 4,5,-32 2,7,0 3,7,128 3,8,256 4,9,512 4,10,1024 \
     6L,32,-2049 6,32,2048",
    "4,9,-1024 3,8,-512 4,7,-256 5,6,-128 5,5,-64 4,5,-32 4,5,0 5,5,32 5,6,64 4,7,128 3,8,256 3,9,512 3,10,1024 \
     5L,32,-1025 5,32,2048",
    "8,3,-15 9,1,-7 8,1,-5 9,0,-3 7,0,-2 4,0,-1 2,1,0 5,0,2 6,0,3 3,4,4 6,1,20 4,4,22 4,5,38 5,6,70 5,7,134 6,7,262 \
     7,8,390 6,10,646 9L,32,-16 9,32,1670 2E",
    "8,4,-31 9,2,-15 8,2,-11 9,1,-7 7,1,-5 4,1,-3 3,1,-1 3,1,1 5,1,3 6,1,5 3,5,7 6,2,39 4,5,43 4,6,75 5,7,139 5,8,267 \
     6,8,523 7,9,779 6,11,1291 9L,32,-32 9,32,3339 2E",
    "7,4,-21 8,0,-5 7,0,-4 5,0,-3 2,2,-2 5,0,2 6,0,3 7,0,4 8,0,5 2,6,6 5,5,70 6,5,102 6,6,134 6,7,198 6,8,326 6,9,582 \
     6,10,1094 7,11,2118 8L,32,-22 8,32,4166 2E",
    "1,0,1 2,1,2 4,0,4 4,1,5 5,1,7 5,2,9 6,2,13 7,2,17 7,3,21 7,4,29 7,5,45 7,6,77 7,32,141",
    "1,0,1 2,0,2 3,1,3 5,0,5 5,1,6 6,1,8 7,0,10 7,1,11 7,2,13 7,3,17 7,4,25 8,5,41 8,32,73",
    "1,0,1 3,0,2 4,0,3 5,0,4 4,1,5 3,3,7 6,1,15 6,2,17 6,3,21 6,4,29 6,5,45 7,6,77 7,32,141",
    "3,0,-2 3,0,-1 1,0,0 3,0,1 3,0,2",
    "7,4,-24 6,2,-8 5,1,-4 4,0,-2 3,0,-1 1,0,0 3,0,1 4,0,2 5,1,3 6,2,5 7,4,9 7L,32,-25 7,32,25",
];

impl Huffman {
    fn standard(number: usize) -> Huffman {
        let line = |text: &str| {
            let mut parts = text.split(',');
            let head = parts.next().unwrap_or("");
            let kind = if head.ends_with('L') {
                Kind::Lower
            } else if head.ends_with('E') {
                Kind::End
            } else {
                Kind::Plain
            };
            let length = head.trim_end_matches(['L', 'E']).parse().unwrap_or(0);
            let mut number = || parts.next().and_then(|v| v.parse::<i32>().ok()).unwrap_or(0);
            Line { length, extra: number() as u8, base: number(), kind }
        };
        Huffman::build(STANDARD[number - 1].split(' ').map(line).collect())
    }

    // 長さの短い順、同じ長さなら並んだ順に、符号を割り当てる
    fn build(lines: Vec<Line>) -> Huffman {
        let mut order: Vec<Line> = lines.into_iter().filter(|line| line.length > 0).collect();
        order.sort_by_key(|line| line.length);
        let (mut code, mut length) = (0u32, 0);
        let mut out = Vec::with_capacity(order.len());
        for line in order {
            code = code.checked_shl(u32::from(line.length - length)).unwrap_or(0);
            length = line.length;
            out.push((code, line));
            code = code.wrapping_add(1);
        }
        Huffman { lines: out }
    }

    // 番号ごとの符号の長さから作る
    fn codes(lengths: &[u8]) -> Option<Huffman> {
        let line = |(i, &length): (usize, &u8)| Line { length, extra: 0, base: i as i32, kind: Kind::Plain };
        Some(Huffman::build(lengths.iter().enumerate().map(line).collect()))
    }

    // データに書かれた表（区画の種類 53）
    fn parse(data: &[u8]) -> Option<Huffman> {
        let mut r = Reader { data, at: 0 };
        let flags = r.uint(1)?;
        let (low, high) = (r.int()?, r.int()?);
        let (length_size, extra_size) = ((flags >> 1 & 7) as usize + 1, (flags >> 4 & 7) as usize + 1);
        let mut bits = Bits::new(r.rest());
        let mut lines = Vec::new();
        let mut at = i64::from(low);
        while at < i64::from(high) {
            if bits.is_over() || lines.len() > 1 << 16 {
                return None;
            }
            let (length, extra) = (bits.read(length_size) as u8, bits.read(extra_size) as u8);
            if extra > 32 {
                return None;
            }
            lines.push(Line { length, extra, base: at as i32, kind: Kind::Plain });
            at += 1i64 << extra;
        }
        let mut length = || bits.read(length_size) as u8;
        lines.push(Line { length: length(), extra: 32, base: low.wrapping_sub(1), kind: Kind::Lower });
        lines.push(Line { length: length(), extra: 32, base: high, kind: Kind::Plain });
        if flags & 1 != 0 {
            lines.push(Line { length: length(), extra: 0, base: 0, kind: Kind::End });
        }
        Some(Huffman::build(lines))
    }

    fn line(&self, bits: &mut Bits) -> Option<&Line> {
        let (mut code, mut length, mut from) = (0u32, 0u8, 0);
        loop {
            let (_, line) = self.lines.get(from)?;
            if bits.is_over() {
                return None;
            }
            code = code << (line.length - length) | bits.read(usize::from(line.length - length));
            length = line.length;
            // 同じ長さの符号は、続いた番号になっている
            let same = self.lines[from..].partition_point(|(_, l)| l.length == length);
            let index = code.wrapping_sub(self.lines[from].0) as usize;
            if index < same {
                return Some(&self.lines[from + index].1);
            }
            from += same;
        }
    }

    // 外の None は壊れたデータ、中の None は並びの終わり
    fn read(&self, bits: &mut Bits) -> Option<Option<i32>> {
        let line = self.line(bits)?;
        let extra = bits.read(usize::from(line.extra)) as i32;
        Some(match line.kind {
            Kind::Plain => Some(line.base.wrapping_add(extra)),
            Kind::Lower => Some(line.base.wrapping_sub(extra)),
            Kind::End => None,
        })
    }
}

// 字の番号の符号。長さの並びも、符号で書かれている
fn symbol_codes(bits: &mut Bits, count: usize) -> Option<Huffman> {
    let lengths: Vec<u8> = (0..35).map(|_| bits.read(4) as u8).collect();
    let runs = Huffman::codes(&lengths)?;
    let mut out: Vec<u8> = Vec::with_capacity(count);
    while out.len() < count {
        let code = runs.read(bits)??;
        let (value, times) = match code {
            32 => (*out.last()?, bits.read(2) + 3),
            33 => (0, bits.read(3) + 3),
            34 => (0, bits.read(7) + 11),
            _ => (code as u8, 1),
        };
        out.extend((0..times).map(|_| value));
    }
    out.truncate(count);
    bits.align();
    Huffman::codes(&out)
}
