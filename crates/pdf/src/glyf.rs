//! TrueType（OpenType）のファイルから、字の番号と輪郭を引く
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;
use tiny_skia::{Path, PathBuilder, Transform};

pub fn u16_at(d: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

pub fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

fn i16_at(d: &[u8], at: usize) -> Option<i16> {
    u16_at(d, at).map(|v| v as i16)
}

const MAX_POINTS: usize = 200_000; // 1 字の輪郭の長さ

#[derive(Clone, Copy, Default)]
struct Table(usize, usize); // 場所、長さ

pub struct TrueType {
    data: Vec<u8>,
    glyf: Table,
    loca: Table,
    long: bool,
    pub upem: f32,
    pub glyphs: usize,
    pub cff: Option<(usize, usize)>, // 「CFF 」の表の場所と長さ
    cmaps: Vec<(u16, u16, usize)>,   // platform、encoding、場所
    names: Vec<String>,              // post の名前
    points: Cell<u32>,               // 最後に輪郭を作ったときに読んだ、点と部品の数
}

impl TrueType {
    pub fn open(data: Vec<u8>) -> Option<TrueType> {
        let start = if data.starts_with(b"ttcf") { u32_at(&data, 12)? as usize } else { 0 };
        let count = u16_at(&data, start + 4)?;
        let table = |name: &[u8]| {
            (0..usize::from(count)).find_map(|i| {
                let at = start + 12 + i * 16;
                (data.get(at..at + 4)? == name).then_some(())?;
                let (from, len) = (u32_at(&data, at + 8)? as usize, u32_at(&data, at + 12)? as usize);
                (from < data.len()).then(|| Table(from, len.min(data.len() - from)))
            })
        };
        let head = table(b"head");
        let upem = head.and_then(|t| u16_at(&data, t.0 + 18)).filter(|&v| v > 0).unwrap_or(1000);
        let long = head.and_then(|t| u16_at(&data, t.0 + 50)) == Some(1);
        let loca = table(b"loca").unwrap_or_default();
        let entries = (loca.1 / if long { 4 } else { 2 }).saturating_sub(1);
        let glyphs = table(b"maxp").and_then(|t| u16_at(&data, t.0 + 4)).map_or(entries, usize::from);
        let mut cmaps = Vec::new();
        if let Some(Table(at, _)) = table(b"cmap") {
            for i in 0..usize::from(u16_at(&data, at + 2).unwrap_or(0)) {
                let record = at + 4 + i * 8;
                let (Some(platform), Some(encoding), Some(offset)) =
                    (u16_at(&data, record), u16_at(&data, record + 2), u32_at(&data, record + 4))
                else {
                    break;
                };
                cmaps.push((platform, encoding, at.saturating_add(offset as usize)));
            }
        }
        let names = table(b"post").and_then(|t| post(data.get(t.0..t.0 + t.1)?)).unwrap_or_default();
        let glyf = table(b"glyf").unwrap_or_default();
        let cff = table(b"CFF ").map(|t| (t.0, t.1));
        if glyf.1 == 0 && cff.is_none() {
            return None;
        }
        let upem = f32::from(upem);
        Some(TrueType { glyf, loca, long, upem, glyphs, cff, cmaps, names, points: Cell::new(0), data })
    }

    /// 使っているメモリの目安
    pub fn size(&self) -> usize {
        self.data.len() + self.cmaps.len() * 16 + self.names.iter().map(|name| name.len() + 32).sum::<usize>()
    }

    /// 最後に作った字の手間。番号を引くのに、表と名前を順に見る分も含む
    pub fn steps(&self) -> u32 {
        self.points.get() + (self.cmaps.len() + self.names.len() / 16) as u32
    }

    pub fn table_data(&self, (at, len): (usize, usize)) -> &[u8] {
        self.data.get(at..at + len).unwrap_or(&[])
    }

    pub fn has_cmap(&self, platform: u16, encoding: u16) -> bool {
        self.cmaps.iter().any(|&(p, e, _)| (p, e) == (platform, encoding))
    }

    /// cmap で字の番号を引く。なければ 0
    pub fn glyph(&self, platform: u16, encoding: u16, code: u32) -> u16 {
        let found = self.cmaps.iter().filter(|&&(p, e, _)| (p, e) == (platform, encoding));
        found.filter_map(|&(_, _, at)| self.lookup(at, code)).find(|&g| g != 0).unwrap_or(0)
    }

    /// Unicode の字の番号
    pub fn unicode(&self, c: char) -> u16 {
        [(3, 10), (0, 4), (0, 6), (3, 1), (0, 3), (0, 2), (0, 1), (0, 0)]
            .iter()
            .map(|&(p, e)| self.glyph(p, e, c as u32))
            .find(|&g| g != 0)
            .unwrap_or(0)
    }

    pub fn named(&self, name: &str) -> u16 {
        self.names.iter().position(|n| n == name).unwrap_or(0) as u16
    }

    fn lookup(&self, at: usize, code: u32) -> Option<u16> {
        let d = &self.data;
        match u16_at(d, at)? {
            0 => d.get(at + 6 + usize::try_from(code).ok().filter(|&c| c < 256)?).map(|&g| u16::from(g)),
            4 => {
                let code = u16::try_from(code).ok()?;
                let segments = usize::from(u16_at(d, at + 6)?) / 2;
                let (ends, starts) = (at + 14, at + 16 + segments * 2);
                let (mut low, mut high) = (0, segments);
                while low < high {
                    let middle = (low + high) / 2;
                    if u16_at(d, ends + middle * 2)? < code { low = middle + 1 } else { high = middle }
                }
                let start = u16_at(d, starts + low * 2)?;
                if low == segments || code < start {
                    return None;
                }
                let delta = u16_at(d, starts + (segments + low) * 2)?;
                let place = starts + (segments * 2 + low) * 2;
                match u16_at(d, place)? {
                    0 => Some(code.wrapping_add(delta)),
                    offset => {
                        let g = u16_at(d, place + usize::from(offset) + usize::from(code - start) * 2)?;
                        Some(if g == 0 { 0 } else { g.wrapping_add(delta) })
                    }
                }
            }
            6 => {
                let index = code.checked_sub(u32::from(u16_at(d, at + 6)?))?;
                (index < u32::from(u16_at(d, at + 8)?)).then(|| u16_at(d, at + 10 + index as usize * 2))?
            }
            12 => {
                let count = u32_at(d, at + 12)? as usize;
                let (mut low, mut high) = (0, count.min(d.len() / 12));
                while low < high {
                    let middle = (low + high) / 2;
                    if u32_at(d, at + 16 + middle * 12 + 4)? < code { low = middle + 1 } else { high = middle }
                }
                let group = at + 16 + low * 12;
                let start = u32_at(d, group)?;
                (low < count && code >= start).then(|| Some((u32_at(d, group + 8)? + (code - start)) as u16))?
            }
            _ => None,
        }
    }

    /// 字の輪郭（フォント単位）
    pub fn outline(&self, gid: u16) -> Option<Path> {
        let mut out = PathBuilder::new();
        let mut budget = 256;
        self.points.set(0);
        self.add(gid, Transform::identity(), 0, &mut budget, &mut out);
        out.finish()
    }

    fn add(&self, gid: u16, ts: Transform, depth: u32, budget: &mut u32, out: &mut PathBuilder) -> Option<()> {
        *budget = budget.checked_sub(1).filter(|_| out.len() < MAX_POINTS)?;
        let gid = usize::from(gid);
        let place = |i: usize| {
            if self.long {
                u32_at(&self.data, self.loca.0 + i * 4).map(|v| v as usize)
            } else {
                u16_at(&self.data, self.loca.0 + i * 2).map(|v| usize::from(v) * 2)
            }
        };
        let (from, to) = (place(gid)?, place(gid + 1).unwrap_or(self.glyf.1).min(self.glyf.1));
        let d = self.data.get(self.glyf.0..self.glyf.0 + self.glyf.1)?.get(from..to)?;
        let contours = i16_at(d, 0)?;
        if contours >= 0 {
            // 途中で失敗しても数える
            let count = u16_at(d, 8 + contours as usize * 2).map_or(0, u32::from);
            self.points.update(|v| v + 1 + contours as u32 + count);
            return simple(d, contours as usize, ts, out);
        }
        let mut at = 10;
        while depth < 8 {
            self.points.update(|v| v + 1);
            let (flags, child) = (u16_at(d, at)?, u16_at(d, at + 2)?);
            at += 4;
            let (dx, dy) = if flags & 1 != 0 {
                at += 4;
                (i16_at(d, at - 4)?, i16_at(d, at - 2)?)
            } else {
                at += 2;
                (i16::from(*d.get(at - 2)? as i8), i16::from(*d.get(at - 1)? as i8))
            };
            let mut unit = || {
                at += 2;
                i16_at(d, at - 2).map(|v| f32::from(v) / 16384.0)
            };
            let (mut a, mut b, mut c, mut e) = (1.0, 0.0, 0.0, 1.0);
            if flags & 0x08 != 0 {
                a = unit()?;
                e = a;
            } else if flags & 0x40 != 0 {
                (a, e) = (unit()?, unit()?);
            } else if flags & 0x80 != 0 {
                (a, b, c, e) = (unit()?, unit()?, unit()?, unit()?);
            }
            // 点の番号で合わせる形（flags の 2 がないもの）は、動かさない
            let (dx, dy) = if flags & 2 != 0 { (f32::from(dx), f32::from(dy)) } else { (0.0, 0.0) };
            self.add(child, ts.pre_concat(Transform::from_row(a, b, c, e, dx, dy)), depth + 1, budget, out);
            if flags & 0x20 == 0 {
                break;
            }
        }
        Some(())
    }
}

fn simple(d: &[u8], contours: usize, ts: Transform, out: &mut PathBuilder) -> Option<()> {
    let count = if contours == 0 { return Some(()) } else { usize::from(u16_at(d, 8 + contours * 2)?) + 1 };
    let mut at = 10 + contours * 2;
    at += 2 + usize::from(u16_at(d, at)?);
    let mut flags = Vec::with_capacity(count);
    while flags.len() < count {
        let flag = *d.get(at)?;
        at += 1;
        flags.push(flag);
        if flag & 8 != 0 {
            let repeat = usize::from(*d.get(at)?).min(count - flags.len());
            at += 1;
            flags.resize(flags.len() + repeat, flag);
        }
    }
    let mut axis = |short: u8, same: u8| {
        let mut value = 0i32;
        let mut list = Vec::with_capacity(count);
        for flag in &flags {
            if flag & short != 0 {
                let delta = i32::from(*d.get(at)?);
                at += 1;
                value += if flag & same != 0 { delta } else { -delta };
            } else if flag & same == 0 {
                value += i32::from(i16_at(d, at)?);
                at += 2;
            }
            list.push(value as f32);
        }
        Some(list)
    };
    let (xs, ys) = (axis(2, 16)?, axis(4, 32)?);
    let point = |i: usize| {
        let mut p = tiny_skia::Point::from_xy(xs[i], ys[i]);
        ts.map_point(&mut p);
        (p.x, p.y, flags[i] & 1 != 0)
    };
    let mut start = 0;
    for contour in 0..contours {
        let end = usize::from(u16_at(d, 10 + contour * 2)?) + 1;
        if end > count || end < start {
            return None;
        }
        let points: Vec<(f32, f32, bool)> = (start..end).map(point).collect();
        start = end;
        if points.len() < 2 {
            continue;
        }
        let middle = |a: (f32, f32, bool), b: (f32, f32, bool)| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
        // 線の上の点から始める
        let first = points.iter().position(|p| p.2);
        let (x0, y0) =
            first.map_or_else(|| middle(points[0], points[points.len() - 1]), |i| (points[i].0, points[i].1));
        out.move_to(x0, y0);
        let mut control: Option<(f32, f32, bool)> = None;
        let from = first.map_or(0, |i| i + 1);
        let rest = points.len() - usize::from(first.is_some());
        for i in 0..rest {
            let p = points[(from + i) % points.len()];
            match (control, p.2) {
                (None, true) => out.line_to(p.0, p.1),
                (Some(c), true) => {
                    out.quad_to(c.0, c.1, p.0, p.1);
                    control = None;
                }
                (None, false) => control = Some(p),
                (Some(c), false) => {
                    let (x, y) = middle(c, p);
                    out.quad_to(c.0, c.1, x, y);
                    control = Some(p);
                }
            }
        }
        if let Some(c) = control {
            out.quad_to(c.0, c.1, x0, y0);
        }
        out.close();
    }
    Some(())
}

// 字の名前（形式 2 だけ）。先頭の 258 個は標準の名前で、番号のまま入れる
fn post(d: &[u8]) -> Option<Vec<String>> {
    if u32_at(d, 0)? != 0x20000 {
        return None;
    }
    let count = usize::from(u16_at(d, 32)?);
    let mut own = Vec::new();
    let mut at = 34 + count * 2;
    while let Some(&len) = d.get(at).filter(|_| own.len() < 65536) {
        let Some(name) = d.get(at + 1..at + 1 + usize::from(len)) else { break };
        own.push(String::from_utf8_lossy(name).into_owned());
        at += 1 + usize::from(len);
    }
    let name = |i| {
        let index = usize::from(u16_at(d, 34 + i * 2)?);
        Some(index.checked_sub(258).and_then(|i| own.get(i)).cloned().unwrap_or_default())
    };
    (0..count).map(name).collect()
}
