//! JPEG 2000（ITU-T T.800）。小さく見せるときは、細かい段階を読まずに縮めた絵を作る
use crate::mq::Decoder;
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

const MAX_WORK: u64 = 100 << 20; // 1 枚のタイルを開くのに使うメモリ
const MAX_BLOCKS: usize = 1 << 20;

pub struct Image {
    pub width: usize,
    pub height: usize,
    pub bits: usize,         // 8 まで
    pub parts: Vec<Vec<u8>>, // 成分ごとの値
    pub alpha: Option<Vec<u8>>,
    pub rough: bool,        // メモリが足りず、求めた細かさより粗い
    pub space: Option<u32>, // ファイルに書かれた色空間の番号（16 は RGB、17 は灰色、18 は YCC、12 は CMYK）
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn uint(&mut self, size: usize) -> Option<u32> {
        let bytes = self.data.get(self.at..self.at.checked_add(size)?)?;
        self.at += size;
        Some(bytes.iter().fold(0, |v, &b| v << 8 | u32::from(b)))
    }
}

// JP2 の箱に書かれた、色の決まり
#[derive(Default)]
struct Head {
    space: Option<u32>,
    palette: Vec<Vec<u8>>,             // 列ごとの値
    maps: Vec<(usize, Option<usize>)>, // 出力ごとの（成分, パレットの列）
    kinds: Vec<(usize, u32, u32)>,     // （出力, 種類, 結び付く色）
}

fn boxes<'a>(data: &'a [u8], found: &mut dyn FnMut(&[u8], &'a [u8])) {
    let mut r = Reader { data, at: 0 };
    while let (Some(size), Some(kind)) = (r.uint(4), data.get(r.at..r.at + 4)) {
        r.at += 4;
        let size = match size {
            0 => data.len() - r.at,
            1 => {
                let high = r.uint(4).unwrap_or(0);
                let low = r.uint(4).unwrap_or(0) as usize;
                if high != 0 { data.len() } else { low.saturating_sub(16) }
            }
            n => (n as usize).saturating_sub(8),
        };
        let end = r.at.saturating_add(size).min(data.len());
        found(kind, &data[r.at.min(end)..end]);
        r.at = end;
    }
}

impl Head {
    fn read(&mut self, kind: &[u8], data: &[u8]) -> Option<()> {
        let mut r = Reader { data, at: 0 };
        match kind {
            b"colr" if self.space.is_none() && r.uint(1)? == 1 => {
                r.at = 3;
                self.space = r.uint(4);
            }
            b"pclr" => {
                let (rows, columns) = (r.uint(2)? as usize, r.uint(1)? as usize);
                let bits: Vec<u32> = (0..columns).map(|_| r.uint(1).map(|b| (b & 0x7F) + 1)).collect::<Option<_>>()?;
                self.palette = vec![Vec::with_capacity(rows); columns];
                for _ in 0..rows {
                    for (column, &bits) in self.palette.iter_mut().zip(&bits) {
                        let value = r.uint(bits.div_ceil(8) as usize)?;
                        column
                            .push(if bits >= 8 { value >> (bits - 8) } else { value * 255 / ((1 << bits) - 1) } as u8);
                    }
                }
            }
            b"cmap" => {
                while let (Some(part), Some(kind), Some(column)) = (r.uint(2), r.uint(1), r.uint(1)) {
                    self.maps.push((part as usize, (kind == 1).then_some(column as usize)));
                }
            }
            b"cdef" => {
                r.at = 2;
                while let (Some(part), Some(kind), Some(color)) = (r.uint(2), r.uint(2), r.uint(2)) {
                    self.kinds.push((part as usize, kind, color));
                }
            }
            _ => {}
        }
        Some(())
    }
}

/// enough は、縮めた絵の幅と高さで足りるか。exact なら縮めない（値が色の番号のとき）
pub fn decode(data: &[u8], enough: &dyn Fn(usize, usize) -> bool, exact: bool) -> Option<Image> {
    let mut head = Head::default();
    let mut code = None;
    if data.starts_with(&[0xFF, 0x4F]) {
        code = Some(data);
    } else {
        boxes(data, &mut |kind, body| match kind {
            b"jp2h" => boxes(body, &mut |kind, body| {
                let _ = head.read(kind, body);
            }),
            b"jp2c" => code = code.or(Some(body)),
            _ => {}
        });
    }
    let stream = Stream::read(code?)?;
    let exact = exact || !head.palette.is_empty();
    let (mut parts, width, height, mut bits, rough) = stream.decode(enough, exact)?;

    if !head.palette.is_empty() {
        let maps = if head.maps.is_empty() {
            (0..head.palette.len()).map(|i| (0, Some(i))).collect()
        } else {
            core::mem::take(&mut head.maps)
        };
        let look = |&(part, column): &(usize, Option<usize>)| {
            let part = parts.get(part)?;
            let Some(column) = column else { return Some(part.clone()) };
            let column = head.palette.get(column)?;
            let last = column.last().copied().unwrap_or(0);
            Some(part.iter().map(|&v| column.get(usize::from(v)).copied().unwrap_or(last)).collect())
        };
        parts = maps.iter().map(look).collect::<Option<Vec<_>>>()?;
        bits = 8;
    }
    // 透明度と、色の並び
    let mut alpha = None;
    if !head.kinds.is_empty() && head.kinds.iter().all(|k| k.0 < parts.len()) {
        let mut colors: Vec<(u32, usize)> = head.kinds.iter().filter(|k| k.1 == 0).map(|k| (k.2, k.0)).collect();
        colors.sort_unstable();
        let clear = head.kinds.iter().find(|k| k.1 == 1 && k.2 == 0).map(|k| k.0);
        alpha = clear.map(|i| core::mem::take(&mut parts[i]));
        parts = colors.iter().map(|&(_, i)| core::mem::take(&mut parts[i])).filter(|p| !p.is_empty()).collect();
    }
    if head.space == Some(18) && parts.len() == 3 && bits == 8 {
        let [y, b, r] = &mut parts[..] else { return None };
        for ((y, b), r) in y.iter_mut().zip(b).zip(r) {
            let (l, cb, cr) = (f32::from(*y), f32::from(*b) - 128.0, f32::from(*r) - 128.0);
            *y = byte(l + 1.402 * cr);
            *b = byte(l - 0.344_14 * cb - 0.714_14 * cr);
            *r = byte(l + 1.772 * cb);
        }
    }
    (!parts.is_empty()).then_some(Image { width, height, bits, parts, alpha, rough, space: head.space })
}

fn byte(v: f32) -> u8 {
    (v + 0.5).clamp(0.0, 255.0) as u8
}

// 成分の細かさと、間引き
#[derive(Clone, Copy)]
struct Part {
    bits: u32,
    signed: bool,
    dx: u32,
    dy: u32,
}

// 圧縮の仕方（COD、COC）
#[derive(Clone)]
struct Coding {
    levels: usize,
    block: (u32, u32), // 2 の何乗か
    style: u32,
    exact: bool,                // 5/3 の変換（元に戻せる）
    precincts: Vec<(u32, u32)>, // 段階ごとの、まとまりの大きさ（2 の何乗か）
}

impl Coding {
    fn precinct(&self, level: usize) -> (u32, u32) {
        self.precincts.get(level).copied().unwrap_or((15, 15))
    }
}

// 値の刻み（QCD、QCC）
#[derive(Clone, Default)]
struct Steps {
    kind: u32,
    guard: u32,
    list: Vec<(u32, u32)>, // 指数、仮数
}

#[derive(Clone)]
struct Settings {
    order: u32,
    layers: u32,
    mix: bool, // 初めの 3 つの成分が、色の違いに直してある
    marks: u32,
    coding: Vec<Option<Coding>>, // 先頭は全体の、その後は成分ごとの決まり
    steps: Vec<Option<Steps>>,
    shifts: Vec<u32>, // 成分ごとの、注目する所のずらし
    changes: Vec<Change>,
}

// 並べ方の変更（POC）
#[derive(Clone, Copy)]
struct Change {
    levels: (usize, usize),
    parts: (usize, usize),
    layers: u32,
    order: u32,
}

struct Tile<'a> {
    settings: Settings,
    data: Vec<&'a [u8]>,
}

struct Stream<'a> {
    size: [u32; 8], // 右端、下端、左、上、タイルの幅、高さ、タイルの左、上
    parts: Vec<Part>,
    tiles: BTreeMap<u32, Tile<'a>>,
}

impl Settings {
    fn coding(&self, part: usize) -> Option<&Coding> {
        self.coding.get(part + 1)?.as_ref().or(self.coding[0].as_ref())
    }

    fn steps(&self, part: usize) -> Option<&Steps> {
        self.steps.get(part + 1)?.as_ref().or(self.steps[0].as_ref())
    }

    fn read(&mut self, marker: u32, data: &[u8]) -> Option<()> {
        let mut r = Reader { data, at: 0 };
        let parts = self.shifts.len();
        let wide = if parts < 257 { 1 } else { 2 };
        match marker {
            0xFF52 => {
                let flags = r.uint(1)?;
                (self.marks, self.order) = (flags, r.uint(1)?);
                (self.layers, self.mix) = (r.uint(2)?, r.uint(1)? != 0);
                self.coding[0] = Some(coding(&mut r, flags & 1 != 0)?);
            }
            0xFF53 => {
                let part = r.uint(wide)? as usize;
                let flags = r.uint(1)?;
                let read = coding(&mut r, flags & 1 != 0)?;
                *self.coding.get_mut(part + 1)? = Some(read);
            }
            0xFF5C => self.steps[0] = Some(steps(&mut r)?),
            0xFF5D => {
                let part = r.uint(wide)? as usize;
                let read = steps(&mut r)?;
                *self.steps.get_mut(part + 1)? = Some(read);
            }
            0xFF5E => {
                let part = r.uint(wide)? as usize;
                r.uint(1)?;
                *self.shifts.get_mut(part)? = r.uint(1)?.min(31);
            }
            0xFF5F => {
                while r.at < data.len() {
                    let (level, part) = (r.uint(1)? as usize, r.uint(wide)? as usize);
                    let (layers, level_end) = (r.uint(2)?, r.uint(1)? as usize);
                    let part_end = r.uint(wide)? as usize;
                    let part_end = if part_end == 0 { parts } else { part_end };
                    let order = r.uint(1)?;
                    self.changes.push(Change { levels: (level, level_end), parts: (part, part_end), layers, order });
                }
            }
            _ => {}
        }
        Some(())
    }
}

fn coding(r: &mut Reader, sized: bool) -> Option<Coding> {
    let levels = r.uint(1)? as usize;
    let block = (r.uint(1)? + 2, r.uint(1)? + 2);
    let (style, exact) = (r.uint(1)?, r.uint(1)? == 1);
    if levels > 32 || block.0 > 10 || block.1 > 10 || block.0 + block.1 > 12 {
        return None;
    }
    let read = |r: &mut Reader| r.uint(1).map(|v| (v & 15, v >> 4));
    let precincts = if sized { (0..=levels).map(|_| read(r)).collect::<Option<_>>()? } else { Vec::new() };
    Some(Coding { levels, block, style, exact, precincts })
}

fn steps(r: &mut Reader) -> Option<Steps> {
    let flags = r.uint(1)?;
    let kind = flags & 31;
    let mut list = Vec::new();
    if kind == 0 {
        while let Some(v) = r.uint(1) {
            list.push((v >> 3, 0));
        }
    } else {
        while let Some(v) = r.uint(2) {
            list.push((v >> 11, v & 0x7FF));
        }
    }
    (!list.is_empty()).then_some(Steps { kind, guard: flags >> 5, list })
}

fn up(v: u32, by: u32) -> u32 {
    v.div_ceil(by.max(1))
}

// 2 の by 乗で割って切り上げる
fn halve(v: u32, by: usize) -> u32 {
    if by >= 32 { u32::from(v > 0) } else { ((u64::from(v) + (1u64 << by) - 1) >> by) as u32 }
}

impl<'a> Stream<'a> {
    fn read(data: &'a [u8]) -> Option<Stream<'a>> {
        let mut r = Reader { data, at: 2 };
        let mut size = [0; 8];
        let mut parts: Vec<Part> = Vec::new();
        let mut settings: Option<Settings> = None;
        let mut tiles: BTreeMap<u32, Tile> = BTreeMap::new();
        while let Some(marker) = r.uint(2) {
            if marker == 0xFFD9 {
                break;
            }
            let start = r.at;
            let Some(length) = r.uint(2) else { break };
            let end = start + length as usize;
            let Some(body) = data.get(r.at..end) else { break };
            r.at = end;
            if marker == 0xFF51 {
                let mut r = Reader { data: body, at: 2 };
                for v in &mut size {
                    *v = r.uint(4)?;
                }
                for _ in 0..r.uint(2)? {
                    let bits = r.uint(1)?;
                    let (dx, dy) = (r.uint(1)?, r.uint(1)?);
                    parts.push(Part { bits: (bits & 127) + 1, signed: bits & 128 != 0, dx, dy });
                }
                if parts.is_empty() || parts.iter().any(|p| p.dx == 0 || p.dy == 0 || p.bits > 24) {
                    return None;
                }
                let n = parts.len();
                settings = Some(Settings {
                    order: 0,
                    layers: 1,
                    mix: false,
                    marks: 0,
                    coding: vec![None; n + 1],
                    steps: vec![None; n + 1],
                    shifts: vec![0; n],
                    changes: Vec::new(),
                });
                continue;
            }
            let settings = settings.as_mut()?;
            if marker != 0xFF90 {
                // PPM（まとめて書かれたヘッダ）は読めない
                if marker == 0xFF60 {
                    return None;
                }
                settings.read(marker, body)?;
                continue;
            }
            // タイルの一部
            let mut head = Reader { data: body, at: 0 };
            let (number, length) = (head.uint(2)?, head.uint(4)? as usize);
            let end = if length == 0 { data.len() } else { (start - 2).saturating_add(length).min(data.len()) };
            let tile = tiles.entry(number).or_insert_with(|| Tile { settings: settings.clone(), data: Vec::new() });
            let mut fresh = true;
            while let Some(marker) = r.uint(2) {
                if marker == 0xFF93 {
                    tile.data.push(&data[r.at.min(end)..end]);
                    break;
                }
                if marker == 0xFF61 {
                    return None;
                }
                let from = r.at;
                let length = r.uint(2)? as usize;
                let body = data.get(r.at..from + length)?;
                r.at = from + length;
                // タイルの決まりは、全体の、成分ごとの決まりより優先する
                if marker == 0xFF52 && tile.data.is_empty() {
                    tile.settings.coding[1..].fill(None);
                }
                if marker == 0xFF5C && tile.data.is_empty() {
                    tile.settings.steps[1..].fill(None);
                }
                if marker == 0xFF5F && core::mem::take(&mut fresh) && tile.data.is_empty() {
                    tile.settings.changes.clear();
                }
                tile.settings.read(marker, body)?;
            }
            r.at = end;
        }
        let [x1, y1, x0, y0, tw, th, tx, ty] = size;
        let good = x1 > x0 && y1 > y0 && tw > 0 && th > 0 && tx <= x0 && ty <= y0 && x1.max(y1) < 1 << 30;
        (good && !tiles.is_empty()).then_some(Stream { size, parts, tiles })
    }

    // 成分ごとの値、幅、高さ、ビット数、粗いか
    fn decode(
        &self,
        enough: &dyn Fn(usize, usize) -> bool,
        exact: bool,
    ) -> Option<(Vec<Vec<u8>>, usize, usize, usize, bool)> {
        let [x1, y1, x0, y0, tw, th, tx, ty] = self.size;
        let area = |part: &Part, less: usize| {
            [x0, y0, x1, y1]
                .iter()
                .zip([part.dx, part.dy, part.dx, part.dy])
                .map(|(&v, by)| halve(up(v, by), less))
                .collect::<Vec<u32>>()
        };
        let levels = self
            .tiles
            .values()
            .flat_map(|tile| (0..self.parts.len()).map(|i| tile.settings.coding(i).map_or(0, |c| c.levels)));
        let most = levels.min().unwrap_or(0);
        let finest = self.parts.iter().min_by_key(|p| p.dx * p.dy)?;
        let sides = |less: usize| {
            let a = area(finest, less);
            ((a[2] - a[0]) as usize, (a[3] - a[1]) as usize)
        };
        let (tile_width, tile_height) = (tw.min(x1 - x0), th.min(y1 - y0));
        let count = self.parts.len() as u64;
        let fits = |less: usize| {
            let (w, h) = sides(less);
            let tile = u64::from(halve(tile_width, less)) * u64::from(halve(tile_height, less));
            tile * (4 + 2 * count) <= MAX_WORK && w as u64 * h as u64 * count <= crate::filter::MAX_OUT as u64
        };
        let mut less = 0;
        while less < most && !exact && (!fits(less) || enough(sides(less + 1).0, sides(less + 1).1)) {
            less += 1;
        }
        if !fits(less) {
            return None;
        }
        let (width, height) = sides(less);
        if width == 0 || height == 0 {
            return None;
        }
        let bits = self.parts.iter().map(|p| p.bits).max()?.min(8);
        let areas: Vec<Vec<u32>> = self.parts.iter().map(|p| area(p, less)).collect();
        let mut out: Vec<Vec<u8>> =
            areas.iter().map(|a| vec![0; (a[2] - a[0]) as usize * (a[3] - a[1]) as usize]).collect();
        let columns = (x1 - tx).div_ceil(tw);
        for (&number, tile) in &self.tiles {
            let (column, row) = (number % columns, number / columns);
            let left = u64::from(tx) + u64::from(column) * u64::from(tw);
            let top = u64::from(ty) + u64::from(row) * u64::from(th);
            let clip = |v: u64, low: u32, high: u32| v.clamp(u64::from(low), u64::from(high)) as u32;
            let place = [
                clip(left, x0, x1),
                clip(top, y0, y1),
                clip(left + u64::from(tw), x0, x1),
                clip(top + u64::from(th), y0, y1),
            ];
            if place[0] >= place[2] || place[1] >= place[3] {
                continue;
            }
            let Some(planes) = self.tile(tile, place, less) else { continue };
            for (((plane, part), out), all) in planes.iter().zip(&self.parts).zip(&mut out).zip(&areas) {
                let stride = (all[2] - all[0]) as usize;
                let (dx, dy) = ((plane.area[0] - all[0]) as usize, (plane.area[1] - all[1]) as usize);
                let middle = if part.signed { 0 } else { 1i32 << (part.bits - 1) };
                let (low, high) = if part.signed {
                    (-(1i32 << (part.bits - 1)), (1i32 << (part.bits - 1)) - 1)
                } else {
                    (0, (1i32 << part.bits) - 1)
                };
                for (y, line) in plane.data.chunks_exact(plane.width().max(1)).enumerate() {
                    let to = &mut out[(dy + y) * stride + dx..][..line.len()];
                    for (to, &v) in to.iter_mut().zip(line) {
                        let v = unscale(v, part.bits).saturating_add(middle).clamp(low, high) - low;
                        *to = if part.bits > bits as u32 {
                            v >> (part.bits - bits as u32)
                        } else if part.bits < bits as u32 {
                            v * ((1 << bits) - 1) / ((1 << part.bits) - 1)
                        } else {
                            v
                        } as u8;
                    }
                }
            }
        }
        // 間引かれた成分を広げる
        for (part, a) in out.iter_mut().zip(&areas) {
            let (w, h) = ((a[2] - a[0]) as usize, (a[3] - a[1]) as usize);
            if (w, h) != (width, height) {
                if w == 0 || h == 0 {
                    *part = vec![0; width * height];
                    continue;
                }
                let wide = (0..height).flat_map(|y| {
                    let row = &part[y * h / height * w..][..w];
                    (0..width).map(move |x| row[x * w / width])
                });
                *part = wide.collect();
            }
        }
        Some((out, width, height, bits as usize, less > 0 && !enough(width, height)))
    }

    fn tile(&self, tile: &Tile, place: [u32; 4], less: usize) -> Option<Vec<Plane>> {
        let settings = &tile.settings;
        let mut levels: Vec<Vec<Level>> = Vec::new();
        let mut blocks = 0;
        for (i, part) in self.parts.iter().enumerate() {
            levels.push(layout(part, settings.coding(i)?, place, &mut blocks)?);
        }
        let data =
            if let [one] = tile.data[..] { alloc::borrow::Cow::Borrowed(one) } else { tile.data.concat().into() };
        packets(settings, &self.parts, place, &data, &mut levels);
        let mut planes = Vec::new();
        for (i, (part, levels)) in self.parts.iter().zip(&levels).enumerate() {
            let (coding, steps) = (settings.coding(i)?, settings.steps(i)?);
            let keep = coding.levels - less;
            let bands = Bands { part, coding, steps, shift: settings.shifts[i], data: &data };
            planes.push(if coding.exact {
                bands.build::<i32>(&levels[..=keep])?
            } else {
                bands.build::<f32>(&levels[..=keep])?
            });
        }
        if settings.mix
            && planes.len() >= 3
            && planes[1].data.len() == planes[0].data.len()
            && planes[2].data.len() == planes[0].data.len()
        {
            let exact = settings.coding(0)?.exact;
            let [a, b, c, ..] = &mut planes[..] else { return None };
            // 縮尺を成分の間で揃えてある（どれも同じビット数）
            for ((a, b), c) in a.data.iter_mut().zip(&mut b.data).zip(&mut c.data) {
                let (y, u, v) = (i32::from(*a), i32::from(*b), i32::from(*c));
                let (red, green, blue) = if exact {
                    let green = y - floor_quarter(u + v, self.parts[0].bits);
                    (v + green, green, u + green)
                } else {
                    let (y, u, v) = (y as f32, u as f32, v as f32);
                    ((y + 1.402 * v) as i32, (y - 0.344_13 * u - 0.714_14 * v) as i32, (y + 1.772 * u) as i32)
                };
                let small = |v: i32| v.clamp(-32768, 32767) as i16;
                (*a, *b, *c) = (small(red), small(green), small(blue));
            }
        }
        Some(planes)
    }
}

// 値は 16 ビットに収まるように、成分のビット数に合わせてずらして持つ
fn spare(bits: u32) -> i32 {
    13 - bits as i32
}

fn unscale(v: i16, bits: u32) -> i32 {
    let spare = spare(bits);
    if spare > 0 { (i32::from(v) + (1 << (spare - 1))) >> spare } else { i32::from(v) << -spare }
}

// ずらした値の和を 4 で割り、元の値の整数に切り捨てる
fn floor_quarter(v: i32, bits: u32) -> i32 {
    let spare = spare(bits);
    if spare > 0 { v >> (2 + spare) << spare } else { v >> 2 }
}

struct Plane {
    area: [u32; 4],
    data: Vec<i16>,
}

impl Plane {
    fn width(&self) -> usize {
        (self.area[2] - self.area[0]) as usize
    }
}

// 解像度の段階
struct Level {
    area: [u32; 4],
    precinct: (u32, u32),
    columns: usize,
    precincts: Vec<Precinct>,
    bands: Vec<Band>,
}

struct Band {
    area: [u32; 4],
    kind: usize,  // 0: 縦横とも低い、1: 横が高い、2: 縦が高い、3: 両方が高い
    depth: usize, // 何回分けたものか
}

struct Precinct {
    layers: u32, // 読んだ層
    groups: Vec<Group>,
}

// まとまりの中の、1 つの帯域の分
struct Group {
    columns: usize,
    blocks: Vec<Block>,
    seen: Tree,
    zeros: Tree,
}

#[derive(Default)]
struct Block {
    area: [u32; 4],
    known: bool,
    zeros: u32, // 上の、すべて 0 のビット
    length_bits: u32,
    pieces: Vec<Piece>,
}

// 続けて復号する分
#[derive(Default)]
struct Piece {
    passes: u32,
    most: u32,
    data: Vec<(usize, usize)>,
}

fn layout(part: &Part, coding: &Coding, place: [u32; 4], blocks: &mut usize) -> Option<Vec<Level>> {
    let whole = [up(place[0], part.dx), up(place[1], part.dy), up(place[2], part.dx), up(place[3], part.dy)];
    let mut out = Vec::new();
    for r in 0..=coding.levels {
        let depth = coding.levels - r;
        let area = whole.map(|v| halve(v, depth));
        let (px, py) = coding.precinct(r);
        if r > 0 && (px == 0 || py == 0) {
            return None;
        }
        let kinds = if r == 0 { 0..1 } else { 1..4 };
        let depth = if r == 0 { depth } else { depth + 1 };
        let bands: Vec<Band> = kinds
            .map(|kind| {
                let cut = |v: u32, high: usize| {
                    let off = if high == 1 { 1u64 << (depth - 1) } else { 0 };
                    let v = u64::from(v).saturating_sub(off);
                    ((v + (1u64 << depth) - 1) >> depth) as u32
                };
                let (h, v) = (kind & 1, kind >> 1);
                Band { area: [cut(whole[0], h), cut(whole[1], v), cut(whole[2], h), cut(whole[3], v)], kind, depth }
            })
            .collect();
        let empty = area[0] >= area[2] || area[1] >= area[3];
        let count = |low: u32, high: u32, p: u32| (halve(high, p as usize) - (low >> p)) as usize;
        let (columns, rows) = if empty { (0, 0) } else { (count(area[0], area[2], px), count(area[1], area[3], py)) };
        if columns.checked_mul(rows)? > MAX_BLOCKS {
            return None;
        }
        // 帯域の中での、まとまりとブロックの大きさ
        let (bx, by) = if r == 0 { (px, py) } else { (px - 1, py - 1) };
        let (cx, cy) = (coding.block.0.min(bx), coding.block.1.min(by));
        let mut precincts = Vec::new();
        for p in 0..columns * rows {
            let column = u64::from(area[0] >> px) + (p % columns) as u64;
            let row = u64::from(area[1] >> py) + (p / columns) as u64;
            let mut groups = Vec::new();
            for band in &bands {
                let clip = |v: u64, low: u32, high: u32| v.clamp(u64::from(low), u64::from(high.max(low))) as u32;
                let [x0, y0, x1, y1] = band.area;
                let left = clip(column << bx, x0, x1);
                let right = clip((column + 1) << bx, x0, x1);
                let top = clip(row << by, y0, y1);
                let bottom = clip((row + 1) << by, y0, y1);
                let (across, down) = if left >= right || top >= bottom {
                    (0, 0)
                } else {
                    (count(left, right, cx), count(top, bottom, cy))
                };
                *blocks += across * down + 1;
                if *blocks > MAX_BLOCKS {
                    return None;
                }
                let block = |i: usize| {
                    let x = u64::from(left >> cx) + (i % across) as u64;
                    let y = u64::from(top >> cy) + (i / across) as u64;
                    let area = [
                        clip(x << cx, left, right),
                        clip(y << cy, top, bottom),
                        clip((x + 1) << cx, left, right),
                        clip((y + 1) << cy, top, bottom),
                    ];
                    Block { area, length_bits: 3, ..Block::default() }
                };
                groups.push(Group {
                    columns: across,
                    blocks: (0..across * down).map(block).collect(),
                    seen: Tree::new(across, down),
                    zeros: Tree::new(across, down),
                });
            }
            precincts.push(Precinct { layers: 0, groups });
        }
        out.push(Level { area, precinct: (px, py), columns, precincts, bands });
    }
    Some(out)
}

// 数の並びを、2×2 ずつまとめた最小値の木で表したもの
struct Tree {
    levels: Vec<(usize, usize)>, // 段ごとの幅と、始まり
    nodes: Vec<(u32, u32)>,      // 値（分からなければ最大）、分かっている下限
}

impl Tree {
    fn new(mut width: usize, mut height: usize) -> Tree {
        let (mut levels, mut count) = (Vec::new(), 0);
        while width * height > 0 {
            levels.push((width, count));
            count += width * height;
            if width * height == 1 {
                break;
            }
            (width, height) = (width.div_ceil(2), height.div_ceil(2));
        }
        Tree { levels, nodes: vec![(u32::MAX, 0); count] }
    }

    // 値が limit より小さいか
    fn read(&mut self, bits: &mut HeadBits, x: usize, y: usize, limit: u32) -> bool {
        let mut low = 0;
        let mut value = u32::MAX;
        for (i, &(width, start)) in self.levels.iter().enumerate().rev() {
            let node = &mut self.nodes[start + (y >> i) * width + (x >> i)];
            low = low.max(node.1);
            while low < limit && low < node.0 {
                if bits.bit() == 1 {
                    node.0 = low;
                } else {
                    low += 1;
                }
            }
            node.1 = low;
            value = node.0;
        }
        value < limit
    }
}

// パケットの頭のビット。0xFF の次の byte は 7 ビットしかない
struct HeadBits<'a> {
    data: &'a [u8],
    at: usize,
    byte: u32,
    left: u32,
}

impl HeadBits<'_> {
    fn bit(&mut self) -> u32 {
        if self.left == 0 {
            let stuffed = self.byte == 0xFF;
            self.byte = u32::from(self.data.get(self.at).copied().unwrap_or(0));
            self.at += 1;
            self.left = if stuffed { 7 } else { 8 };
        }
        self.left -= 1;
        self.byte >> self.left & 1
    }

    // ブロックの中の、符号化されていないビット。足りない分は 1
    fn plain(&mut self) -> u32 {
        if self.left == 0 && self.at >= self.data.len() { 1 } else { self.bit() }
    }

    fn read(&mut self, n: u32) -> u32 {
        (0..n).fold(0, |v, _| v << 1 | self.bit())
    }

    // 終わりの場所
    fn end(&self) -> usize {
        self.at + usize::from(self.byte == 0xFF)
    }
}

// パケットを順に読んで、ブロックごとのデータの場所を集める
fn packets(settings: &Settings, parts: &[Part], place: [u32; 4], data: &[u8], levels: &mut [Vec<Level>]) {
    let all = Change { levels: (0, 33), parts: (0, parts.len()), layers: settings.layers, order: settings.order };
    let changes = if settings.changes.is_empty() { vec![all] } else { settings.changes.clone() };
    let mut at = 0;
    for change in changes {
        // （段階, 成分, まとまり, 縦の位置, 横の位置）
        let mut list: Vec<[u64; 5]> = Vec::new();
        for (c, levels) in levels.iter().enumerate().take(change.parts.1).skip(change.parts.0) {
            for (r, level) in levels.iter().enumerate().take(change.levels.1).skip(change.levels.0) {
                let depth = levels.len() - 1 - r;
                for p in 0..level.precincts.len() {
                    let spot = |low: u32, index: usize, size: u32, by: u32, edge: u32| {
                        let v = u128::from(u64::from(low >> size) + index as u64) << (size as usize + depth);
                        (v * u128::from(by)).clamp(u128::from(edge), u128::from(u64::MAX)) as u64
                    };
                    let x = spot(level.area[0], p % level.columns, level.precinct.0, parts[c].dx, place[0]);
                    let y = spot(level.area[1], p / level.columns, level.precinct.1, parts[c].dy, place[1]);
                    list.push([r as u64, c as u64, p as u64, y, x]);
                }
            }
        }
        list.sort_by_key(|&[r, c, p, y, x]| match change.order {
            0 | 1 => [r, c, p, 0, 0],
            2 => [r, y, x, c, p],
            3 => [y, x, c, r, p],
            _ => [c, y, x, r, p],
        });
        let layers = change.layers.min(settings.layers);
        let mut visit = |[r, c, p, ..]: [u64; 5], layer: u32| {
            let level = &mut levels[c as usize][r as usize];
            let precinct = &mut level.precincts[p as usize];
            if precinct.layers != layer {
                return Some(());
            }
            precinct.layers += 1;
            let style = settings.coding(c as usize)?.style;
            at = packet(data, at, precinct, layer, style, settings.marks)?;
            Some(())
        };
        let done = match change.order {
            0 => (0..layers).try_for_each(|l| list.iter().try_for_each(|&e| visit(e, l))),
            1 => list
                .chunk_by(|a, b| a[0] == b[0])
                .try_for_each(|same| (0..layers).try_for_each(|l| same.iter().try_for_each(|&e| visit(e, l)))),
            _ => list.iter().try_for_each(|&e| (0..layers).try_for_each(|l| visit(e, l))),
        };
        if done.is_none() {
            return;
        }
    }
}

fn packet(data: &[u8], mut at: usize, precinct: &mut Precinct, layer: u32, style: u32, marks: u32) -> Option<usize> {
    if at >= data.len() {
        return None;
    }
    if marks & 2 != 0 && data[at..].starts_with(&[0xFF, 0x91]) {
        at += 6;
    }
    let mut bits = HeadBits { data, at, byte: 0, left: 0 };
    // （帯域, ブロック, 続き, 長さ）
    let mut bodies: Vec<(usize, usize, usize, usize)> = Vec::new();
    if bits.bit() == 1 {
        for (g, group) in precinct.groups.iter_mut().enumerate() {
            for b in 0..group.blocks.len() {
                let (x, y) = (b % group.columns, b / group.columns);
                let block = &mut group.blocks[b];
                let used = if block.known { bits.bit() == 1 } else { group.seen.read(&mut bits, x, y, layer + 1) };
                if !used {
                    continue;
                }
                if !block.known {
                    block.known = true;
                    while !group.zeros.read(&mut bits, x, y, block.zeros + 1) {
                        block.zeros += 1;
                        if block.zeros > 64 {
                            return None;
                        }
                    }
                }
                let mut passes = match () {
                    () if bits.bit() == 0 => 1,
                    () if bits.bit() == 0 => 2,
                    () => match bits.read(2) {
                        3 => match bits.read(5) {
                            31 => 37 + bits.read(7),
                            n => 6 + n,
                        },
                        n => 3 + n,
                    },
                };
                while bits.bit() == 1 {
                    block.length_bits += 1;
                    if block.length_bits > 31 {
                        return None;
                    }
                }
                while passes > 0 {
                    if block.pieces.last().is_none_or(|p| p.passes == p.most) {
                        let most = match (style, block.pieces.len()) {
                            _ if style & 4 != 0 => 1,
                            _ if style & 1 == 0 => u32::MAX,
                            (_, 0) => 10,
                            (_, n) => {
                                if n % 2 == 1 {
                                    2
                                } else {
                                    1
                                }
                            }
                        };
                        block.pieces.push(Piece { most, ..Piece::default() });
                    }
                    let index = block.pieces.len() - 1;
                    let piece = &mut block.pieces[index];
                    let now = passes.min(piece.most - piece.passes);
                    let length = bits.read((block.length_bits + now.ilog2()).min(32)) as usize;
                    piece.passes += now;
                    passes -= now;
                    bodies.push((g, b, index, length));
                }
            }
        }
    }
    if bits.at > data.len() {
        return None;
    }
    at = bits.end().min(data.len());
    if marks & 4 != 0 && data[at..].starts_with(&[0xFF, 0x92]) {
        at += 2;
    }
    for (g, b, index, length) in bodies {
        let end = at.saturating_add(length).min(data.len());
        precinct.groups[g].blocks[b].pieces[index].data.push((at, end));
        at = end;
    }
    Some(at)
}

// 変換の途中の値。5/3 は整数、9/7 は小数
trait Sample: Copy + Default {
    // value は、2 倍した値
    fn from_coded(value: i32, step: f32) -> Self;
    fn undo(line: &mut [Self], odd: bool);
    fn to_small(self, bits: u32) -> i16;
}

// 左右の隣との和に f を掛けたものを足す。端は折り返す
#[inline]
fn lift<T: Copy>(line: &mut [T], first: usize, f: impl Fn(T, T, T) -> T) {
    let n = line.len();
    for i in (first..n).step_by(2) {
        let before = if i > 0 { line[i - 1] } else { line[1] };
        let after = if i + 1 < n { line[i + 1] } else { line[n - 2] };
        line[i] = f(line[i], before, after);
    }
}

impl Sample for i32 {
    fn from_coded(value: i32, _step: f32) -> i32 {
        value / 2
    }

    fn undo(line: &mut [i32], odd: bool) {
        if line.len() == 1 {
            if odd {
                line[0] >>= 1;
            }
            return;
        }
        let low = usize::from(odd);
        lift(line, low, |v, a, b| v.wrapping_sub(a.wrapping_add(b).wrapping_add(2) >> 2));
        lift(line, 1 - low, |v, a, b| v.wrapping_add(a.wrapping_add(b) >> 1));
    }

    fn to_small(self, bits: u32) -> i16 {
        let spare = spare(bits);
        let v = if spare > 0 { self.saturating_mul(1 << spare) } else { self >> -spare };
        v.clamp(-32768, 32767) as i16
    }
}

impl Sample for f32 {
    fn from_coded(value: i32, step: f32) -> f32 {
        value as f32 * 0.5 * step
    }

    fn undo(line: &mut [f32], odd: bool) {
        if line.len() == 1 {
            if odd {
                line[0] *= 0.5;
            }
            return;
        }
        const K: f32 = 1.230_174_1;
        let low = usize::from(odd);
        line.iter_mut().skip(low).step_by(2).for_each(|v| *v *= K);
        line.iter_mut().skip(1 - low).step_by(2).for_each(|v| *v *= 1.0 / K);
        lift(line, low, |v, a, b| v - 0.443_506_85 * (a + b));
        lift(line, 1 - low, |v, a, b| v - 0.882_911_1 * (a + b));
        lift(line, low, |v, a, b| v + 0.052_980_12 * (a + b));
        lift(line, 1 - low, |v, a, b| v + 1.586_134_3 * (a + b));
    }

    fn to_small(self, bits: u32) -> i16 {
        let spare = spare(bits);
        let scale = if spare > 0 { (1 << spare) as f32 } else { 1.0 / (1 << -spare) as f32 };
        (self * scale) as i16
    }
}

struct Bands<'a> {
    part: &'a Part,
    coding: &'a Coding,
    steps: &'a Steps,
    shift: u32,
    data: &'a [u8],
}

impl Bands<'_> {
    // 低い段階から順に、細かい絵に戻す
    fn build<T: Sample>(&self, levels: &[Level]) -> Option<Plane> {
        let area = levels.last()?.area;
        let (width, height) = ((area[2] - area[0]) as usize, (area[3] - area[1]) as usize);
        let mut out = vec![T::default(); width * height];
        if out.is_empty() {
            return Some(Plane { area, data: Vec::new() });
        }
        let mut coder = Blocks::default();
        let mut inner = [0usize; 2]; // 1 つ下の段階の大きさ
        for (r, level) in levels.iter().enumerate() {
            let size = [(level.area[2] - level.area[0]) as usize, (level.area[3] - level.area[1]) as usize];
            for (b, band) in level.bands.iter().enumerate() {
                let index = if r == 0 { 0 } else { r * 3 - 2 + b };
                let (exponent, mantissa) = if self.steps.kind == 1 {
                    let (e, m) = self.steps.list[0];
                    (e.saturating_sub((self.coding.levels - band.depth) as u32), m)
                } else {
                    *self.steps.list.get(index)?
                };
                let planes = (self.steps.guard + exponent).checked_sub(1)?;
                let gain = [0, 1, 1, 2][band.kind];
                let power = (self.part.bits + gain) as i32 - exponent as i32;
                let step = libm::ldexpf(1.0 + mantissa as f32 / 2048.0, power);
                // 帯域ごとに、絵の中の決まった四角に置く
                let left = if band.kind & 1 == 1 { inner[0] } else { 0 };
                let top = if band.kind & 2 == 2 { inner[1] } else { 0 };
                for block in level.precincts.iter().flat_map(|p| &p.groups[b].blocks).filter(|b| b.known) {
                    let x = (block.area[0] - band.area[0]) as usize + left;
                    let y = (block.area[1] - band.area[1]) as usize + top;
                    let w = (block.area[2] - block.area[0]) as usize;
                    coder.decode(block, self.data, planes + self.shift, band.kind, self.coding.style);
                    for (row, line) in coder.values(w).enumerate() {
                        let to = &mut out[(y + row) * width + x..][..w];
                        for (to, &v) in to.iter_mut().zip(line) {
                            let high = self.shift > 0 && v.unsigned_abs() >> self.shift > 1;
                            *to = T::from_coded(if high { v / (1 << self.shift) } else { v }, step);
                        }
                    }
                }
            }
            if r > 0 {
                merge(&mut out, width, size, inner, [level.area[0] % 2 == 1, level.area[1] % 2 == 1]);
            }
            inner = size;
        }
        let bits = self.part.bits;
        Some(Plane { area, data: out.iter().map(|v| v.to_small(bits)).collect() })
    }
}

// 4 つの帯域を、1 段細かい絵にする
fn merge<T: Sample>(data: &mut [T], stride: usize, [w, h]: [usize; 2], low: [usize; 2], odd: [bool; 2]) {
    if w == 0 || h == 0 {
        return;
    }
    // 低いほうは偶数、高いほうは奇数の場所に入る。place は並べ直した後の場所
    let place = |i: usize, low: usize, odd: bool| {
        if i < low { i * 2 + usize::from(odd) } else { (i - low) * 2 + usize::from(!odd) }
    };
    let mut line = vec![T::default(); w];
    for row in data.chunks_mut(stride).take(h) {
        for (i, &v) in row[..w].iter().enumerate() {
            line[place(i, low[0], odd[0])] = v;
        }
        T::undo(&mut line, odd[0]);
        row[..w].copy_from_slice(&line);
    }
    // 縦は、何列かずつまとめて読む
    const SIDE: usize = 16;
    let mut lines = vec![T::default(); h * SIDE];
    for x in (0..w).step_by(SIDE) {
        let n = SIDE.min(w - x);
        for y in 0..h {
            let to = place(y, low[1], odd[1]);
            for (i, &v) in data[y * stride + x..][..n].iter().enumerate() {
                lines[i * h + to] = v;
            }
        }
        lines.chunks_exact_mut(h).take(n).for_each(|line| T::undo(line, odd[1]));
        for y in 0..h {
            for (i, to) in data[y * stride + x..][..n].iter_mut().enumerate() {
                *to = lines[i * h + y];
            }
        }
    }
}

// ブロックの復号。周りに 1 画素の余白を付けて持つ
#[derive(Default)]
struct Blocks {
    width: usize,
    height: usize,
    flags: Vec<u8>,
    sizes: Vec<u32>, // 値の 2 倍。まだ読んでいない下のビットは、真ん中の値にしておく
    values: Vec<i32>,
    bytes: Vec<u8>,
}

const FOUND: u8 = 1; // 0 でないと分かった
const MINUS: u8 = 2;
const VISITED: u8 = 4; // 今のビットで、もう読んだ
const REFINED: u8 = 8; // 2 つ目以降のビットを読んだ

enum Source<'a> {
    Coded(Decoder<'a>),
    Plain(HeadBits<'a>), // 符号化されていないビット
}

impl Blocks {
    fn values(&self, width: usize) -> impl Iterator<Item = &[i32]> {
        self.values.chunks_exact(width)
    }

    // 復号して、values に置く
    fn decode(&mut self, block: &Block, data: &[u8], planes: u32, kind: usize, style: u32) {
        (self.width, self.height) =
            ((block.area[2] - block.area[0]) as usize, (block.area[3] - block.area[1]) as usize);
        let cells = (self.width + 2) * (self.height + 2);
        self.flags.clear();
        self.flags.resize(cells, 0);
        self.sizes.clear();
        self.sizes.resize(cells, 0);
        if let Some(top) = planes.checked_sub(block.zeros + 1).filter(|&top| top < 30) {
            self.passes(block, data, top, kind, style);
        }
        self.values.clear();
        for y in 0..self.height {
            let from = (y + 1) * (self.width + 2) + 1;
            let line = self.sizes[from..from + self.width].iter().zip(&self.flags[from..]);
            self.values
                .extend(line.map(|(&size, &flags)| if flags & MINUS != 0 { -(size as i32) } else { size as i32 }));
        }
    }

    fn passes(&mut self, block: &Block, data: &[u8], top: u32, kind: usize, style: u32) {
        let fresh = || {
            let mut contexts = [0u8; 19];
            (contexts[0], contexts[17], contexts[18]) = (4 << 1, 3 << 1, 46 << 1);
            contexts
        };
        let mut contexts = fresh();
        let (mut plane, mut step) = (top, 2); // 0: 見つける、1: 細かくする、2: 残り
        let mut index = 0;
        for piece in &block.pieces {
            let mut bytes = core::mem::take(&mut self.bytes);
            bytes.clear();
            piece.data.iter().for_each(|&(from, to)| bytes.extend_from_slice(&data[from..to]));
            let plain = style & 1 != 0 && index >= 10 && step != 2;
            let mut source = if plain {
                Source::Plain(HeadBits { data: &bytes, at: 0, byte: 0, left: 0 })
            } else {
                Source::Coded(Decoder::new(&bytes))
            };
            for _ in 0..piece.passes {
                if matches!(&source, Source::Coded(coder) if coder.is_lost()) {
                    break;
                }
                match step {
                    0 => self.find(&mut source, &mut contexts, plane, kind, style),
                    1 => self.refine(&mut source, &mut contexts, plane, style),
                    _ => {
                        if let Source::Coded(coder) = &mut source {
                            self.clean(coder, &mut contexts, plane, kind, style);
                        }
                    }
                }
                index += 1;
                step += 1;
                if step == 3 {
                    if plane == 0 {
                        return;
                    }
                    (step, plane) = (0, plane - 1);
                }
                if style & 2 != 0 {
                    contexts = fresh();
                }
            }
            self.bytes = bytes;
        }
    }

    // 周りの（左右, 上下, 斜め）の、0 でない数。last なら、下の行を見ない
    #[inline]
    fn around(&self, at: usize, last: bool) -> (u8, u8, u8) {
        let f = &self.flags;
        let stride = self.width + 2;
        let on = |i: usize| f[i] & FOUND;
        let below = |i: usize| if last { 0 } else { f[i] & FOUND };
        (
            on(at - 1) + on(at + 1),
            on(at - stride) + below(at + stride),
            on(at - stride - 1) + on(at - stride + 1) + below(at + stride - 1) + below(at + stride + 1),
        )
    }

    #[inline]
    fn context(&self, at: usize, kind: usize, last: bool) -> usize {
        let (mut h, mut v, d) = self.around(at, last);
        if kind == 3 {
            let near = h + v;
            return match (d, near) {
                (3.., _) => 8,
                (2, 1..) => 7,
                (2, 0) => 6,
                (1, 2..) => 5,
                (1, 1) => 4,
                (1, 0) => 3,
                (0, 2..) => 2,
                (0, n) => usize::from(n),
            };
        }
        if kind == 1 {
            (h, v) = (v, h);
        }
        match (h, v, d) {
            (2.., ..) => 8,
            (1, 1.., _) => 7,
            (1, 0, 1..) => 6,
            (1, 0, 0) => 5,
            (0, 2.., _) => 4,
            (0, 1, _) => 3,
            (0, 0, 2..) => 2,
            (0, 0, d) => usize::from(d),
        }
    }

    fn sign(&mut self, coder: &mut Decoder, contexts: &mut [u8; 19], at: usize, last: bool) -> bool {
        let stride = self.width + 2;
        let one = |i: usize| match self.flags[i] & (FOUND | MINUS) {
            FOUND => 1i32,
            0 | MINUS => 0,
            _ => -1,
        };
        let h = (one(at - 1) + one(at + 1)).signum();
        let v = (one(at - stride) + if last { 0 } else { one(at + stride) }).signum();
        let (context, flip) = match (h, v) {
            (1, 1) => (13, 0),
            (1, 0) => (12, 0),
            (1, _) => (11, 0),
            (0, 1) => (10, 0),
            (0, 0) => (9, 0),
            (0, _) => (10, 1),
            (_, 1) => (11, 1),
            (_, 0) => (12, 1),
            _ => (13, 1),
        };
        coder.bit(&mut contexts[context]) ^ flip == 1
    }

    fn set(&mut self, at: usize, plane: u32, minus: bool) {
        self.sizes[at] = 3 << plane;
        self.flags[at] |= FOUND | if minus { MINUS } else { 0 };
    }

    // 4 行ずつの帯を、左の列から上下に見る。f は（場所, 帯のいちばん下で、下を見ない決まりか）
    fn scan(&mut self, style: u32, mut f: impl FnMut(&mut Self, usize, bool)) {
        for top in (0..self.height).step_by(4) {
            for x in 0..self.width {
                for y in top..(top + 4).min(self.height) {
                    f(self, (y + 1) * (self.width + 2) + x + 1, style & 8 != 0 && y == top + 3);
                }
            }
        }
    }

    // 周りに 0 でないものがある所
    fn find(&mut self, source: &mut Source, contexts: &mut [u8; 19], plane: u32, kind: usize, style: u32) {
        self.scan(style, |s, at, last| {
            if s.flags[at] & FOUND != 0 {
                return;
            }
            let context = s.context(at, kind, last);
            if context == 0 {
                return;
            }
            s.flags[at] |= VISITED;
            match source {
                Source::Coded(coder) => {
                    if coder.bit(&mut contexts[context]) == 1 {
                        let minus = s.sign(coder, contexts, at, last);
                        s.set(at, plane, minus);
                    }
                }
                Source::Plain(plain) => {
                    if plain.plain() == 1 {
                        let minus = plain.plain() == 1;
                        s.set(at, plane, minus);
                    }
                }
            }
        });
    }

    // もう 0 でないと分かっている所の、次のビット
    fn refine(&mut self, source: &mut Source, contexts: &mut [u8; 19], plane: u32, style: u32) {
        self.scan(style, |s, at, last| {
            if s.flags[at] & (FOUND | VISITED) != FOUND {
                return;
            }
            let bit = match source {
                Source::Coded(coder) => {
                    let context =
                        if s.flags[at] & REFINED != 0 { 16 } else { 14 + usize::from(s.around(at, last) != (0, 0, 0)) };
                    coder.bit(&mut contexts[context])
                }
                Source::Plain(plain) => plain.plain(),
            };
            s.sizes[at] = s.sizes[at] & !(2 << plane) | bit << (plane + 1) | 1 << plane;
            s.flags[at] |= REFINED;
        });
    }

    // 残り。4 つ続けて 0 の所は、まとめて書かれている
    fn clean(&mut self, coder: &mut Decoder, contexts: &mut [u8; 19], plane: u32, kind: usize, style: u32) {
        let stride = self.width + 2;
        for top in (0..self.height).step_by(4) {
            let bottom = (top + 4).min(self.height);
            for x in 0..self.width {
                let at = |y: usize| (y + 1) * stride + x + 1;
                let last = |y: usize| style & 8 != 0 && y == top + 3;
                let mut from = top;
                let mut found = false;
                let quiet =
                    |y: usize| self.flags[at(y)] & (FOUND | VISITED) == 0 && self.around(at(y), last(y)) == (0, 0, 0);
                if bottom - top == 4 && (top..bottom).all(quiet) {
                    if coder.bit(&mut contexts[17]) == 0 {
                        continue;
                    }
                    let skip = coder.bit(&mut contexts[18]) << 1;
                    from = top + (skip | coder.bit(&mut contexts[18])) as usize;
                    found = true;
                }
                for y in from..bottom {
                    let at = at(y);
                    if !found {
                        if self.flags[at] & (FOUND | VISITED) != 0 {
                            continue;
                        }
                        let context = self.context(at, kind, last(y));
                        if coder.bit(&mut contexts[context]) == 0 {
                            continue;
                        }
                    }
                    found = false;
                    let minus = self.sign(coder, contexts, at, last(y));
                    self.set(at, plane, minus);
                }
            }
        }
        self.flags.iter_mut().for_each(|f| *f &= !VISITED);
        if style & 32 != 0 {
            // 区切りの印
            for _ in 0..4 {
                coder.bit(&mut contexts[18]);
            }
        }
    }
}
