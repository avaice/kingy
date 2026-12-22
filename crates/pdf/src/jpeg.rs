//! JPEG（ITU-T T.81 の、基本の形と、少しずつ細かくなる形）。上から 1 行ずつ渡すので、大きな画像でもメモリを使いすぎない
use alloc::borrow::Cow;
use alloc::vec;
use alloc::vec::Vec;

/// 少しずつ細かくなる形の、途中の値に使うメモリ
const MAX_KEPT: u64 = 80 << 20;

const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21,
    28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54,
    47, 55, 62, 63,
];

const FAST: u32 = 9;

struct Huffman {
    fast: Vec<(u8, u8)>, // 次の 9 ビットから引く（値, 長さ）。長さが 0 なら、もっと長い
    ends: [u32; 17],     // 長さごとの、最後の符号の次（16 ビットに揃えたもの）
    starts: [i32; 17],   // 符号に足すと、値の番号になる
    values: Vec<u8>,
}

impl Huffman {
    fn new(counts: &[u8], values: &[u8]) -> Huffman {
        let mut out =
            Huffman { fast: vec![(0, 0); 1 << FAST], ends: [0; 17], starts: [0; 17], values: values.to_vec() };
        let (mut code, mut index) = (0u32, 0usize);
        for length in 1..=16u32 {
            out.starts[length as usize] = index as i32 - code as i32;
            for _ in 0..counts[length as usize - 1] {
                if length <= FAST && code < 1 << length {
                    let first = (code << (FAST - length)) as usize;
                    out.fast[first..first + (1 << (FAST - length))].fill((values[index], length as u8));
                }
                code += 1;
                index += 1;
            }
            out.ends[length as usize] = code << (16 - length);
            code <<= 1;
        }
        out
    }
}

// 圧縮されたビット。印（0xFF と 0 以外）で止まり、その先は 0 とする
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    held: u64,
    count: u32,
    past: u32, // 終わりの後に足した byte
}

impl Bits<'_> {
    fn fill(&mut self) {
        while self.count <= 48 {
            let byte = match (self.data.get(self.at), self.data.get(self.at + 1)) {
                (Some(0xFF), Some(0)) => {
                    self.at += 2;
                    0xFF
                }
                (Some(0xFF), _) | (None, _) => {
                    self.past += 1;
                    0
                }
                (Some(&byte), _) => {
                    self.at += 1;
                    byte
                }
            };
            self.held = self.held << 8 | u64::from(byte);
            self.count += 8;
        }
    }

    #[inline]
    fn peek(&mut self, n: u32) -> u32 {
        if self.count < n {
            self.fill();
        }
        (self.held >> (self.count - n)) as u32 & ((1u32 << n) - 1)
    }

    #[inline]
    fn read(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let value = self.peek(n);
        self.count -= n;
        value
    }

    #[inline]
    fn code(&mut self, table: &Huffman) -> u8 {
        let next = self.peek(16);
        let (value, length) = table.fast[(next >> (16 - FAST)) as usize];
        if length > 0 {
            self.count -= u32::from(length);
            return value;
        }
        for length in FAST as usize + 1..=16 {
            if next < table.ends[length] {
                self.count -= length as u32;
                let index = (next >> (16 - length)) as i32 + table.starts[length];
                return table.values.get(index as usize).copied().unwrap_or(0);
            }
        }
        self.count -= 16; // 壊れている
        0
    }

    // n ビットで書かれた、正か負の値
    #[inline]
    fn signed(&mut self, n: u32) -> i32 {
        let value = self.read(n) as i32;
        if n > 0 && value < 1 << (n - 1) { value - (1 << n) + 1 } else { value }
    }

    // もうデータがない
    fn is_over(&self) -> bool {
        self.past * 8 > self.count + 64
    }

    // 区切りの印（RST）まで進む
    fn restart(&mut self) {
        (self.held, self.count, self.past) = (0, 0, 0);
        while let Some(pair) = self.data.get(self.at..self.at + 2) {
            match pair {
                [0xFF, 0xD0..=0xD7] => {
                    self.at += 2;
                    return;
                }
                [0xFF, 0 | 0xFF] => self.at += 1,
                [0xFF, _] => return,
                _ => self.at += 1,
            }
        }
    }
}

// 1 つの成分
struct Part {
    id: u8,
    h: usize,
    v: usize,
    table: usize,           // 量子化の表
    across: usize,          // 詰め物も入れた、横のブロックの数
    blocks: (usize, usize), // 詰め物のない、ブロックの数
    size: (usize, usize),   // 1 つのブロックを何画素にするか
    strip: Vec<u8>,         // 今の段の画素
    before: Vec<u8>,        // 1 つ前の段。その前の段の最後の行が、頭にある
    kept: Vec<i16>,         // 途中の値（size の分だけ）
    seen: Vec<u64>,         // 途中の値が 0 でない所
}

impl Part {
    fn stride(&self) -> usize {
        self.across * self.size.0
    }
}

// 1 回分のデータ（SOS）の決まり
struct Scan {
    parts: Vec<(usize, usize, usize)>, // 成分、DC の表、AC の表
    first: usize,
    last: usize,
    high: u32,
    low: u32,
}

pub struct Jpeg<'a> {
    data: Cow<'a, [u8]>,
    at: usize,        // 最初の SOS の印の後ろ
    pub width: usize, // 縮めた後の大きさ
    pub height: usize,
    pub parts: usize,
    pub rough: bool,      // メモリが足りず、求めた細かさより粗い
    full: (usize, usize), // 元の大きさ
    list: Vec<Part>,
    most: (usize, usize), // いちばん細かい成分の、間引き
    tables: Tables,
    whole: bool, // 全部を読むまで、画素にならない
    transform: bool,
}

struct Tables {
    quant: [[u16; 64]; 4],
    dc: [Option<Huffman>; 4],
    ac: [Option<Huffman>; 4],
    interval: usize,
}

impl Tables {
    fn read(&mut self, marker: u8, mut body: &[u8]) -> Option<()> {
        match marker {
            0xDB => {
                while let Some((&head, rest)) = body.split_first() {
                    let table = self.quant.get_mut(usize::from(head & 15))?;
                    let wide = usize::from(head >> 4 != 0) + 1;
                    for (i, value) in rest.get(..64 * wide)?.chunks_exact(wide).enumerate() {
                        table[usize::from(ZIGZAG[i])] = value.iter().fold(0, |v, &b| v << 8 | u16::from(b));
                    }
                    body = &rest[64 * wide..];
                }
            }
            0xC4 => {
                while let Some((&head, rest)) = body.split_first() {
                    let counts = rest.get(..16)?;
                    let count = counts.iter().map(|&n| usize::from(n)).sum::<usize>();
                    let table = Huffman::new(counts, rest.get(16..16 + count)?);
                    let list = if head >> 4 == 0 { &mut self.dc } else { &mut self.ac };
                    *list.get_mut(usize::from(head & 15))? = Some(table);
                    body = &rest[16 + count..];
                }
            }
            0xDD => self.interval = usize::from(u16::from_be_bytes(body.get(..2)?.try_into().ok()?)),
            _ => {}
        }
        Some(())
    }
}

// 次の印と、その中身
fn segment<'a>(data: &'a [u8], at: &mut usize) -> Option<(u8, &'a [u8])> {
    loop {
        *at += data.get(*at..)?.iter().position(|&b| b == 0xFF)? + 1;
        let marker = *data.get(*at)?;
        match marker {
            0 | 0xFF | 1 | 0xD0..=0xD8 => {}
            0xD9 => return None,
            _ => {
                let size = usize::from(u16::from_be_bytes(data.get(*at + 1..*at + 3)?.try_into().ok()?));
                let body = data.get(*at + 3..(*at + 1 + size.max(2)).min(data.len()))?;
                *at += 1 + size;
                return Some((marker, body));
            }
        }
    }
}

// 最初の SOS の中身
fn first_scan(data: &[u8]) -> Option<&[u8]> {
    let mut at = 0;
    loop {
        let (marker, body) = segment(data, &mut at)?;
        if marker == 0xDA {
            return Some(body);
        }
    }
}

impl<'a> Jpeg<'a> {
    /// enough は、縮めた絵の幅と高さで足りるか。transform は、色の変換をするか（ファイルに書かれていないとき）
    pub fn open(
        data: Cow<'a, [u8]>,
        enough: &dyn Fn(usize, usize) -> bool,
        transform: Option<bool>,
    ) -> Option<Jpeg<'a>> {
        let bytes = &data[..];
        let mut at = 0;
        let mut tables = Tables { quant: [[1; 64]; 4], dc: Default::default(), ac: Default::default(), interval: 0 };
        let mut frame = None;
        let mut adobe = None;
        let scan = loop {
            let (marker, body) = segment(bytes, &mut at)?;
            match marker {
                0xC0..=0xC2 => frame = Some((marker == 0xC2, body)),
                0xC3 | 0xC5..=0xC7 | 0xC9..=0xCF => return None,
                0xEE if body.starts_with(b"Adobe") => adobe = body.get(11).copied(),
                0xDA => break body,
                _ => tables.read(marker, body)?,
            }
        };
        let (progressive, frame) = frame?;
        let [8, y1, y0, x1, x0, count, specs @ ..] = frame else { return None };
        let full = (usize::from(*x1) << 8 | usize::from(*x0), usize::from(*y1) << 8 | usize::from(*y0));
        // 高さが 0 なら、最初のデータの後ろ（DNL）に書かれている
        let full = if full.1 == 0 {
            let line = bytes[at..].windows(6).find(|w| w.starts_with(&[0xFF, 0xDC, 0, 4]))?;
            (full.0, usize::from(line[4]) << 8 | usize::from(line[5]))
        } else {
            full
        };
        let count = usize::from(*count);
        if full.0 == 0 || full.1 == 0 || !matches!(count, 1 | 3 | 4) || specs.len() < count * 3 {
            return None;
        }
        let mut list: Vec<Part> = specs
            .chunks_exact(3)
            .take(count)
            .map(|s| Part {
                id: s[0],
                h: usize::from(s[1] >> 4),
                v: usize::from(s[1] & 15),
                table: usize::from(s[2] & 3),
                across: 0,
                blocks: (0, 0),
                size: (8, 8),
                strip: Vec::new(),
                before: Vec::new(),
                kept: Vec::new(),
                seen: Vec::new(),
            })
            .collect();
        if list.iter().any(|p| !(1..=4).contains(&p.h) || !(1..=4).contains(&p.v)) {
            return None;
        }
        if let [one] = &mut list[..] {
            (one.h, one.v) = (1, 1); // 1 つだけなら、間引きは意味がない
        }
        let most = (list.iter().map(|p| p.h).max()?, list.iter().map(|p| p.v).max()?);
        let units = (full.0.div_ceil(most.0 * 8), full.1.div_ceil(most.1 * 8));
        for part in &mut list {
            part.across = units.0 * part.h;
            let blocks = |size: usize, own: usize, most: usize| (size * own).div_ceil(most).div_ceil(8);
            part.blocks = (blocks(full.0, part.h, most.0), blocks(full.1, part.v, most.1));
        }
        let whole = progressive || usize::from(*scan.first()?) < count;
        // 1 つのブロックを、縦横 8、4、2、1 画素のどれにするか。drop は、色だけをさらに粗くする段数
        let shape = |at: usize, unit: usize, drop: u32| {
            let part = &list[at];
            let side = |most: usize, own: usize| {
                let side = 1 << (unit * most / own).clamp(unit, 8).ilog2();
                if at == 0 { side } else { (side >> drop).max(1) }
            };
            (side(most.0, part.h), side(most.1, part.v))
        };
        let fits = |unit: usize, drop: u32| {
            let kept = list.iter().enumerate().map(|(at, part)| {
                let (w, h) = shape(at, unit, drop);
                (part.across * units.1 * part.v) as u64 * (w * h * 2 + 8) as u64
            });
            !whole || kept.sum::<u64>() <= MAX_KEPT
        };
        let small = |unit: usize| ((full.0 * unit).div_ceil(8), (full.1 * unit).div_ceil(8));
        let mut unit = 8;
        while unit > 1 && enough(small(unit / 2).0, small(unit / 2).1) {
            unit /= 2;
        }
        let drop = loop {
            match (0..=2).find(|&drop| fits(unit, drop)) {
                Some(drop) => break drop,
                None if unit == 1 => return None,
                None => unit /= 2,
            }
        };
        let ids: Vec<u8> = list.iter().map(|p| p.id).collect();
        let usual = count == 3 && ids != *b"RGB";
        let transform = adobe.map(|kind| kind != 0).or(transform).unwrap_or(usual) && count >= 3;
        let shapes: Vec<_> = (0..count).map(|at| shape(at, unit, drop)).collect();
        list.iter_mut().zip(shapes).for_each(|(part, shape)| part.size = shape);
        let (width, height) = small(unit);
        let rough = unit < 8 && !enough(width, height);
        Some(Jpeg { rough, data, at, width, height, parts: count, full, list, most, tables, whole, transform })
    }

    fn scan(&self, body: &[u8]) -> Option<Scan> {
        let (&count, body) = body.split_first()?;
        let count = usize::from(count);
        let mut parts = Vec::new();
        for spec in body.get(..count * 2)?.chunks_exact(2) {
            let index = self.list.iter().position(|part| part.id == spec[0])?;
            parts.push((index, usize::from(spec[1] >> 4 & 3), usize::from(spec[1] & 3)));
        }
        let rest = body.get(count * 2..count * 2 + 3)?;
        let (first, last) = (usize::from(rest[0]), usize::from(rest[1]));
        let good = (1..=4).contains(&count) && first <= last && last < 64;
        good.then_some(Scan { parts, first, last, high: u32::from(rest[2] >> 4), low: u32::from(rest[2] & 15) })
    }

    fn units(&self) -> (usize, usize) {
        (self.full.0.div_ceil(self.most.0 * 8), self.full.1.div_ceil(self.most.1 * 8))
    }

    /// 上から 1 行ずつ渡す。false が返ったら終わる。途中で切れている画像は、残りの行を渡さない
    /// from より上の行は渡さなくてよい
    pub fn run(mut self, from: usize, sink: &mut dyn FnMut(usize, &[u8]) -> bool) {
        for part in &mut self.list {
            part.strip = vec![0; part.stride() * part.v * part.size.1];
            part.before = vec![0; part.stride() * (part.v * part.size.1 + 1)];
        }
        let data = core::mem::take(&mut self.data);
        let Some(scan) = first_scan(&data).and_then(|body| self.scan(body)) else { return };
        let mut writer = Writer::new(&self, from);
        if self.whole {
            self.collect(&data, scan);
            let down = self.units().1;
            for row in 0..down {
                for part in &mut self.list {
                    if writer.needs(row) {
                        part.draw_kept(row, &self.tables.quant[part.table]);
                    }
                }
                if !writer.push(&mut self.list, row == down - 1, sink) {
                    return;
                }
            }
            return;
        }
        let mut bits = Bits { data: &data, at: self.at, held: 0, count: 0, past: 0 };
        let mut last = [0i32; 4];
        let (across, down) = self.units();
        let mut left = self.tables.interval;
        for row in 0..down {
            let needed = writer.needs(row);
            for column in 0..across {
                if self.tables.interval > 0 {
                    if left == 0 {
                        bits.restart();
                        (last, left) = ([0; 4], self.tables.interval);
                    }
                    left -= 1;
                }
                for &(index, dc, ac) in &scan.parts {
                    let part = &mut self.list[index];
                    let (Some(dc), Some(ac)) = (&self.tables.dc[dc], &self.tables.ac[ac]) else { return };
                    let quant = &self.tables.quant[part.table];
                    for i in 0..part.h * part.v {
                        let mut block = [0i32; 64];
                        let size = u32::from(bits.code(dc)).min(16);
                        last[index] = last[index].wrapping_add(bits.signed(size));
                        block[0] = last[index].wrapping_mul(i32::from(quant[0]));
                        let mut k = 1;
                        while k < 64 {
                            let code = bits.code(ac);
                            let (skip, size) = (usize::from(code >> 4), u32::from(code & 15));
                            if size == 0 {
                                if skip < 15 {
                                    break;
                                }
                                k += 16;
                                continue;
                            }
                            k += skip;
                            let value = bits.signed(size);
                            if k < 64 {
                                let at = usize::from(ZIGZAG[k]);
                                block[at] = value.wrapping_mul(i32::from(quant[at]));
                            }
                            k += 1;
                        }
                        if !needed {
                            continue;
                        }
                        let stride = part.stride();
                        let (w, h) = part.size;
                        let at = (i / part.h * h) * stride + (column * part.h + i % part.h) * w;
                        draw(&mut block, part.size, &mut part.strip[at..], stride);
                    }
                }
            }
            if !writer.push(&mut self.list, row == down - 1 || bits.is_over(), sink) || bits.is_over() {
                return;
            }
        }
    }

    // 全部のデータを読んで、途中の値を集める
    fn collect(&mut self, data: &[u8], first: Scan) {
        let down = self.units().1;
        for part in &mut self.list {
            let blocks = part.across * down * part.v;
            part.kept = vec![0; blocks * part.size.0 * part.size.1];
            part.seen = vec![0; blocks];
        }
        let mut at = self.at;
        let mut scan = first;
        loop {
            let mut bits = Bits { data, at, held: 0, count: 0, past: 0 };
            self.collect_scan(&scan, &mut bits);
            at = bits.at;
            loop {
                let Some((marker, body)) = segment(data, &mut at) else { return };
                if marker == 0xDA {
                    let Some(next) = self.scan(body) else { return };
                    scan = next;
                    break;
                }
                if self.tables.read(marker, body).is_none() {
                    return;
                }
            }
        }
    }

    fn collect_scan(&mut self, scan: &Scan, bits: &mut Bits) {
        let units = self.units();
        let single = scan.parts.len() == 1;
        let (across, down) = if single { self.list[scan.parts[0].0].blocks } else { units };
        let (mut last, mut skip) = ([0i32; 4], 0u32); // skip は、続けて何も書かれていないブロックの数
        let mut left = self.tables.interval;
        for unit in 0..across * down {
            if bits.is_over() {
                return;
            }
            if self.tables.interval > 0 {
                if left == 0 {
                    bits.restart();
                    (last, skip, left) = ([0; 4], 0, self.tables.interval);
                }
                left -= 1;
            }
            let (column, row) = (unit % across, unit / across);
            for &(index, dc, ac) in &scan.parts {
                let part = &mut self.list[index];
                let (h, v) = if single { (1, 1) } else { (part.h, part.v) };
                for i in 0..h * v {
                    let block = (row * v + i / h) * part.across + column * h + i % h;
                    let count = part.size.0 * part.size.1;
                    let mut kept = Kept {
                        values: &mut part.kept[block * count..][..count],
                        seen: &mut part.seen[block],
                        size: part.size,
                    };
                    if scan.first == 0 {
                        if scan.high == 0 {
                            let Some(dc) = &self.tables.dc[dc] else { return };
                            let size = u32::from(bits.code(dc)).min(16);
                            last[index] = last[index].wrapping_add(bits.signed(size));
                            kept.set(0, last[index] << scan.low);
                        } else if bits.read(1) == 1 {
                            kept.values[0] |= 1 << scan.low;
                        }
                    }
                    if scan.last > 0 {
                        let Some(ac) = &self.tables.ac[ac] else { return };
                        let first = scan.first.max(1);
                        if scan.high == 0 {
                            kept.first(bits, ac, first..scan.last + 1, scan.low, &mut skip);
                        } else {
                            kept.refine(bits, ac, first..scan.last + 1, scan.low, &mut skip);
                        }
                    }
                }
            }
        }
    }
}

// 途中の値の 1 ブロック分。見せる細かさに要る分だけを持つ
struct Kept<'a> {
    values: &'a mut [i16],
    seen: &'a mut u64,
    size: (usize, usize),
}

impl Kept<'_> {
    // 並び順の k 番目の値の場所
    fn place(&self, k: usize) -> Option<usize> {
        let at = usize::from(ZIGZAG[k]);
        let (x, y) = (at % 8, at / 8);
        (x < self.size.0 && y < self.size.1).then(|| y * self.size.0 + x)
    }

    fn set(&mut self, k: usize, value: i32) {
        *self.seen |= 1 << k;
        if let Some(at) = self.place(k) {
            self.values[at] = value as i16;
        }
    }

    fn first(&mut self, bits: &mut Bits, table: &Huffman, range: core::ops::Range<usize>, low: u32, skip: &mut u32) {
        if *skip > 0 {
            *skip -= 1;
            return;
        }
        let mut k = range.start;
        while k < range.end {
            let code = bits.code(table);
            let (run, size) = (u32::from(code >> 4), u32::from(code & 15));
            if size == 0 {
                if run < 15 {
                    *skip = (1 << run) - 1 + bits.read(run);
                    break;
                }
                k += 16;
                continue;
            }
            k += run as usize;
            let value = bits.signed(size);
            if k < range.end {
                self.set(k, value << low);
            }
            k += 1;
        }
    }

    // もう 0 でない値の、次のビット
    fn correct(&mut self, bits: &mut Bits, k: usize, low: u32) {
        if bits.read(1) == 1
            && let Some(at) = self.place(k)
        {
            let value = &mut self.values[at];
            *value = value.wrapping_add(if *value < 0 { -1 << low } else { 1 << low });
        }
    }

    fn refine(&mut self, bits: &mut Bits, table: &Huffman, range: core::ops::Range<usize>, low: u32, skip: &mut u32) {
        let mut k = range.start;
        while *skip == 0 && k < range.end {
            let code = bits.code(table);
            let (mut run, size) = (u32::from(code >> 4), u32::from(code & 15));
            let mut value = 0;
            if size == 0 {
                if run < 15 {
                    *skip = (1 << run) + bits.read(run);
                    break;
                }
            } else {
                value = if bits.read(1) == 1 { 1 << low } else { -1 << low };
            }
            while k < range.end {
                if *self.seen >> k & 1 == 1 {
                    self.correct(bits, k, low);
                } else if run == 0 {
                    if value != 0 {
                        self.set(k, value);
                    }
                    k += 1;
                    break;
                } else {
                    run -= 1;
                }
                k += 1;
            }
        }
        if *skip > 0 {
            for k in k..range.end {
                if *self.seen >> k & 1 == 1 {
                    self.correct(bits, k, low);
                }
            }
            *skip -= 1;
        }
    }
}

impl Part {
    // 集めた値の 1 段を画素にする
    fn draw_kept(&mut self, row: usize, quant: &[u16; 64]) {
        let (w, h) = self.size;
        let stride = self.stride();
        for i in 0..self.across * self.v {
            let index = row * self.v * self.across + i;
            let values = &self.kept[index * w * h..][..w * h];
            let mut block = [0i32; 64];
            for (y, line) in values.chunks_exact(w).enumerate() {
                for (x, &v) in line.iter().enumerate() {
                    block[y * 8 + x] = i32::from(v) * i32::from(quant[y * 8 + x]);
                }
            }
            let at = i / self.across * h * stride + i % self.across * w;
            draw(&mut block, self.size, &mut self.strip[at..], stride);
        }
    }
}

// 1 ブロックを画素に戻す（逆 DCT）。8 画素より小さければ、低い周波数だけを使う
fn draw(block: &mut [i32; 64], size: (usize, usize), out: &mut [u8], stride: usize) {
    let byte = |v: i32| v.clamp(0, 255) as u8;
    if block[1..].iter().all(|&v| v == 0) {
        let value = byte((block[0].saturating_add(4) >> 3) + 128);
        for y in 0..size.1 {
            out[y * stride..][..size.0].fill(value);
        }
        return;
    }
    if size == (8, 8) {
        for x in 0..8 {
            if (1..8).all(|y| block[y * 8 + x] == 0) {
                let value = block[x].wrapping_mul(1 << 2);
                (0..8).for_each(|y| block[y * 8 + x] = value);
                continue;
            }
            let column = wave(core::array::from_fn(|y| block[y * 8 + x]));
            // 3 ビット余分に細かく持つ
            for y in 0..8 {
                block[y * 8 + x] = column[y].wrapping_add(1 << 10) >> 11;
            }
        }
        for y in 0..8 {
            let row = wave(core::array::from_fn(|x| block[y * 8 + x]));
            let out = &mut out[y * stride..][..8];
            for (out, v) in out.iter_mut().zip(row) {
                *out = byte((v.wrapping_add(1 << 17) >> 18) + 128);
            }
        }
        return;
    }
    let (across, down) = (waves(size.0), waves(size.1));
    let mut half = [0f32; 64];
    for x in 0..size.0 {
        for (y, wave) in down.iter().enumerate().take(size.1) {
            half[y * 8 + x] = (0..size.1).map(|v| wave[v] * block[v * 8 + x] as f32).sum();
        }
    }
    for y in 0..size.1 {
        for (x, wave) in across.iter().enumerate().take(size.0) {
            let sum: f32 = (0..size.0).map(|u| wave[u] * half[y * 8 + u]).sum();
            out[y * stride + x] = byte((sum + 128.5) as i32);
        }
    }
}

// 8 つの値の逆 DCT（13 ビットの固定小数点。結果は 2√2 倍）
#[inline]
fn wave(v: [i32; 8]) -> [i32; 8] {
    const fn fix(v: f64) -> i32 {
        (v * 8192.0 + 0.5) as i32
    }
    let mul = |a: i32, b: i32| a.wrapping_mul(b);
    let v = v.map(|v| v.clamp(-1 << 16, 1 << 16));
    // 偶数番目
    let both = mul(v[2] + v[6], fix(0.541196100));
    let (low, high) = (both.wrapping_add(mul(v[2], fix(0.765366865))), both.wrapping_sub(mul(v[6], fix(1.847759065))));
    let (sum, gap) = (mul(v[0] + v[4], 8192), mul(v[0] - v[4], 8192));
    let even = [sum.wrapping_add(low), gap.wrapping_add(high), gap.wrapping_sub(high), sum.wrapping_sub(low)];
    // 奇数番目
    let (a, b, c, d) = (v[7], v[5], v[3], v[1]);
    let all = mul(a + b + c + d, fix(1.175875602));
    let (z1, z2) = (mul(a + d, -fix(0.899976223)), mul(b + c, -fix(2.562915447)));
    let z3 = all.wrapping_sub(mul(a + c, fix(1.961570560)));
    let z4 = all.wrapping_sub(mul(b + d, fix(0.390180644)));
    let odd = [
        mul(d, fix(1.501321110)).wrapping_add(z1).wrapping_add(z4),
        mul(c, fix(3.072711026)).wrapping_add(z2).wrapping_add(z3),
        mul(b, fix(2.053119869)).wrapping_add(z2).wrapping_add(z4),
        mul(a, fix(0.298631336)).wrapping_add(z1).wrapping_add(z3),
    ];
    core::array::from_fn(|i| if i < 4 { even[i].wrapping_add(odd[i]) } else { even[7 - i].wrapping_sub(odd[7 - i]) })
}

// n 画素にするときの、画素ごとの波の重み
fn waves(n: usize) -> [[f32; 8]; 8] {
    // cos(π / 16 × i)
    const COS: [f32; 32] = {
        let q = [
            1.0,
            0.980_785_25,
            0.923_879_5,
            0.831_469_6,
            0.707_106_77,
            0.555_570_2,
            0.382_683_43,
            0.195_090_32,
            0.0f32,
        ];
        let mut out = [0.0; 32];
        let mut i = 0;
        while i < 32 {
            let near = if i <= 16 { i } else { 32 - i };
            out[i] = if near <= 8 { q[near] } else { -q[16 - near] };
            i += 1;
        }
        out
    };
    core::array::from_fn(|x| {
        core::array::from_fn(|u| {
            let size = if u == 0 { 0.353_553_4 } else { 0.5 };
            if x < n && u < n { size * COS[(2 * x + 1) * u * (8 / n) % 32] } else { 0.0 }
        })
    })
}

// 段ごとの画素から、成分の揃った行を作る
struct Writer {
    width: usize,
    height: usize,
    row: usize,  // 次に渡す行
    rows: usize, // 1 段の行の数
    from: usize, // これより上の行は作らない
    transform: bool,
    first: bool,
    places: Vec<Vec<(u32, u32)>>, // 成分ごとの、（左の画素, その右の画素の重み（16 分のいくつ））
    lines: Vec<Vec<u8>>,
    out: Vec<u8>,
}

// 間引かれた値を、間をなめらかにつないで広げるときの（場所, 次の場所の重み）
fn between(at: usize, own: usize, whole: usize) -> (i32, u32) {
    let v = ((2 * at + 1) * own * 16 / whole) as i32 - 16; // 32 分のいくつか
    (v >> 5, (v & 31) as u32 / 2)
}

impl Writer {
    fn new(jpeg: &Jpeg, from: usize) -> Writer {
        // 全体の画素に対する、成分の画素の割合
        let unit = jpeg.list.iter().map(|part| part.h * part.size.0).max().unwrap_or(8);
        let place = |part: &Part| {
            let last = (part.stride() - 1).min((jpeg.width * part.h * part.size.0).div_ceil(unit) - 1) as i32;
            (0..jpeg.width)
                .map(|x| {
                    let (at, weight) = between(x, part.h * part.size.0, unit);
                    if at < 0 {
                        (0, 0)
                    } else if at >= last {
                        (last as u32, 0)
                    } else {
                        (at as u32, weight)
                    }
                })
                .collect()
        };
        Writer {
            width: jpeg.width,
            height: jpeg.height,
            row: 0,
            from,
            rows: jpeg.list.iter().map(|part| part.v * part.size.1).max().unwrap_or(8),
            transform: jpeg.transform,
            first: true,
            places: jpeg.list.iter().map(place).collect(),
            lines: vec![vec![0; jpeg.width]; jpeg.list.len()],
            out: vec![0; jpeg.width * jpeg.list.len()],
        }
    }

    // 渡す行に使う段か（すぐ上の段の、最後の行も使う）
    fn needs(&self, row: usize) -> bool {
        (row + 2) * self.rows > self.from
    }

    // 次の段ができた。下の段の画素も使うので、1 つ前の段を渡す
    fn push(&mut self, parts: &mut [Part], last: bool, sink: &mut dyn FnMut(usize, &[u8]) -> bool) -> bool {
        if !self.first && !self.give(parts, false, sink) {
            return false;
        }
        self.first = false;
        for part in parts.iter_mut() {
            let (stride, size) = (part.stride(), part.before.len());
            part.before.copy_within(size - stride.., 0);
            part.before[stride..].copy_from_slice(&part.strip);
        }
        !last || self.give(parts, true, sink)
    }

    fn give(&mut self, parts: &[Part], last: bool, sink: &mut dyn FnMut(usize, &[u8]) -> bool) -> bool {
        let count = parts.len();
        if self.row + self.rows <= self.from && !last {
            self.row += self.rows;
            return true;
        }
        for y in 0..self.rows {
            if self.row >= self.height {
                return false;
            }
            for ((part, line), places) in parts.iter().zip(&mut self.lines).zip(&self.places) {
                let (stride, own) = (part.stride(), part.v * part.size.1);
                let (at, weight) = between(y, own, self.rows);
                // before の頭には、上の段の最後の行がある
                let above = if self.row == y { at.max(0) } else { at };
                let end = (self.height * own).div_ceil(self.rows) as i32 - 1 - (self.row / self.rows * own) as i32;
                let next = (at + 1).min(end).max(above);
                let upper = &part.before[(above + 1) as usize * stride..][..stride];
                let lower = if next < own as i32 {
                    &part.before[(next + 1) as usize * stride..][..stride]
                } else if last {
                    upper
                } else {
                    &part.strip[..stride]
                };
                if weight == 0 && places.iter().all(|p| p.1 == 0) {
                    line.iter_mut().zip(places).for_each(|(out, p)| *out = upper[p.0 as usize]);
                    continue;
                }
                let mix = |x: usize| u32::from(upper[x]) * (16 - weight) + u32::from(lower[x]) * weight;
                for (out, &(x, right)) in line.iter_mut().zip(places) {
                    let x = x as usize;
                    let value = if right == 0 { mix(x) * 16 } else { mix(x) * (16 - right) + mix(x + 1) * right };
                    *out = ((value + 128) >> 8) as u8;
                }
            }
            if count == 1 {
                self.out.copy_from_slice(&self.lines[0]);
            } else {
                for (i, line) in self.lines.iter().enumerate() {
                    self.out[i..].iter_mut().step_by(count).zip(line).for_each(|(out, v)| *out = *v);
                }
            }
            if self.transform {
                for p in self.out.chunks_exact_mut(count) {
                    let (l, cb, cr) = (i32::from(p[0]) << 16 | 1 << 15, i32::from(p[1]) - 128, i32::from(p[2]) - 128);
                    let byte = |v: i32| (v >> 16).clamp(0, 255) as u8;
                    p[0] = byte(l + 91881 * cr);
                    p[1] = byte(l - 22554 * cb - 46802 * cr);
                    p[2] = byte(l + 116130 * cb);
                    if count == 4 {
                        p[..3].iter_mut().for_each(|v| *v = 255 - *v);
                    }
                }
            }
            if !sink(self.row, &self.out[..self.width * count]) {
                return false;
            }
            self.row += 1;
        }
        true
    }
}
