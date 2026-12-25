//! 画像を、描く大きさまで縮めながら画素にする
use crate::bits::Bitmap;
use crate::color::{Rgb, Space};
use crate::file::{File, Unpack};
use crate::jpeg::Jpeg;
use crate::object::{Dict, Obj, Stream};
use crate::{ccitt, jbig2, jpx};
use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;
use core::ops::Range;
use tiny_skia::{IntSize, Pixmap};

const MAX_SIDE: usize = 1 << 20;
const MAX_BITMAP: usize = 96 << 23; // 白黒の画像の画素数（96 MB）
const MAX_PIXELS: usize = 8 << 20; // 縮めた後の画素数
const WIDE: usize = 4 << 20; // 見える所の周りも読むときの画素数

/// 壊れているか、大きすぎる画像
pub struct Unreadable;

type Result<T> = core::result::Result<T, Unreadable>;

// 1 行ずつ読む画像。値は 1 つ 1 byte で、16 ビットのものは上の 8 ビットだけ
struct Raw<'a> {
    width: usize,
    height: usize,
    parts: usize,
    bits: usize,
    rough: bool, // メモリが足りず、求めた細かさより粗い
    rows: Rows<'a>,
}

enum Rows<'a> {
    Plain(Unpack<'a>),
    Bitmap(Bitmap, bool), // 真なら、1 が 0（黒）
    Jpeg(Jpeg<'a>),
    Planes(Vec<Vec<u8>>),
}

type Sink<'s> = dyn FnMut(usize, &[u8]) -> bool + 's;

// 詰めて書かれた値を並べる
fn spread(row: &[u8], bits: usize, out: &mut [u8]) {
    match bits {
        8 => out.copy_from_slice(&row[..out.len()]),
        16 => out.iter_mut().zip(row.iter().step_by(2)).for_each(|(o, v)| *o = *v),
        bits => {
            let mask = ((1u16 << bits) - 1) as u8;
            for (out, b) in out.chunks_mut(8 / bits).zip(row) {
                out.iter_mut().enumerate().for_each(|(i, o)| *o = b >> (8 - bits - i * bits) & mask);
            }
        }
    }
}

impl Raw<'_> {
    fn top(&self) -> f32 {
        if self.bits >= 8 { 255.0 } else { ((1u16 << self.bits) - 1) as f32 }
    }

    // 上から 1 行ずつ渡す。from より上の行は、中身が違ってもよく、渡さないこともある。false が返ったら終わる。途中で切れている画像は、残りの行を渡さない
    fn run(self, from: usize, sink: &mut Sink) {
        let count = self.width * self.parts;
        let mut line = vec![0u8; count];
        match self.rows {
            Rows::Plain(unpack) => {
                let size = (count * self.bits).div_ceil(8);
                let mut held: Vec<u8> = Vec::with_capacity(size);
                let mut y = 0;
                unpack.run(&mut |mut data| {
                    while !data.is_empty() {
                        let (now, rest) = data.split_at((size - held.len()).min(data.len()));
                        data = rest;
                        held.extend_from_slice(now);
                        if held.len() < size {
                            break;
                        }
                        spread(&held, self.bits, &mut line);
                        held.clear();
                        y += 1;
                        if !sink(y - 1, &line) || y == self.height {
                            return false;
                        }
                    }
                    true
                });
                if !held.is_empty() && y < self.height {
                    held.resize(size, 0);
                    spread(&held, self.bits, &mut line);
                    sink(y, &line);
                }
            }
            Rows::Bitmap(bitmap, invert) => {
                let flip = u8::from(invert);
                for y in 0..self.height.min(bitmap.height) {
                    line.fill(0);
                    let n = count.min(bitmap.width);
                    spread(bitmap.row(y), 1, &mut line[..n]);
                    line.iter_mut().for_each(|v| *v ^= flip);
                    if !sink(y, &line) {
                        break;
                    }
                }
            }
            Rows::Jpeg(jpeg) => jpeg.run(from, sink),
            Rows::Planes(planes) => {
                for y in 0..self.height {
                    for (i, plane) in planes.iter().enumerate() {
                        let row = &plane[y * self.width..][..self.width];
                        line[i..].iter_mut().step_by(self.parts).zip(row).for_each(|(o, v)| *o = *v);
                    }
                    if !sink(y, &line) {
                        break;
                    }
                }
            }
        }
    }
}

fn entry(file: &File, dict: &Dict, long: &str, short: &str) -> Obj {
    match file.get(dict, long) {
        Obj::Null => file.get(dict, short),
        found => found,
    }
}

fn flag(file: &File, dict: &Dict, long: &str, short: &str) -> bool {
    matches!(entry(file, dict, long, short), Obj::Bool(true))
}

pub fn is_stencil(file: &File, stream: &Stream) -> bool {
    flag(file, &stream.dict, "ImageMask", "IM")
}

// size は、描く大きさ。透明度も書かれた画像なら、それも返す
type Read<'a> = (Raw<'a>, Option<Vec<u8>>, Option<u32>);

fn raw<'a>(
    file: &'a File,
    stream: &'a Stream,
    parts: Option<usize>,
    stencil: bool,
    indexed: bool,
    size: (f32, f32),
) -> Result<Read<'a>> {
    let dict = &stream.dict;
    let int = |long, short| entry(file, dict, long, short).int().and_then(|v| usize::try_from(v).ok());
    let mut unpack = file.unpack(stream);
    let image = unpack.image.take();
    let name = image.as_ref().map(|(name, _)| &name[..]);
    let enough = |w: usize, h: usize| w as f32 >= size.0 && h as f32 >= size.1;
    match name {
        Some(b"DCTDecode" | b"DCT") => {
            let param = image.as_ref().and_then(|(_, param)| param.dict());
            let transform = param.and_then(|d| file.int(d, "ColorTransform")).map(|v| v != 0);
            let jpeg = Jpeg::open(unpack.all(), &enough, transform).ok_or(Unreadable)?;
            let (width, height, parts) = (jpeg.width, jpeg.height, jpeg.parts);
            return Ok((Raw { width, height, parts, bits: 8, rough: jpeg.rough, rows: Rows::Jpeg(jpeg) }, None, None));
        }
        Some(b"JPXDecode") => {
            let image = jpx::decode(&unpack.all(), &enough, indexed).ok_or(Unreadable)?;
            let (width, height, bits, parts) = (image.width, image.height, image.bits, image.parts.len());
            let alpha = image.alpha.filter(|_| int("SMaskInData", "").is_some_and(|v| v > 0));
            return Ok((
                Raw { width, height, parts, bits, rough: image.rough, rows: Rows::Planes(image.parts) },
                alpha,
                image.space,
            ));
        }
        _ => {}
    }
    let side = |long, short| int(long, short).filter(|n| (1..=MAX_SIDE).contains(n)).ok_or(Unreadable);
    let (width, height) = (side("Width", "W")?, side("Height", "H")?);
    let Some((name, param)) = image else {
        let bits = if stencil { 1 } else { int("BitsPerComponent", "BPC").unwrap_or(8) };
        let parts = if stencil { 1 } else { parts.ok_or(Unreadable)? };
        // 色のない色空間（Pattern）の画像はない
        if !(1..=32).contains(&parts) || !matches!(bits, 1 | 2 | 4 | 8 | 16) {
            return Err(Unreadable);
        }
        return Ok((Raw { width, height, parts, bits, rough: false, rows: Rows::Plain(unpack) }, None, None));
    };
    if (width as u64) * (height as u64) > MAX_BITMAP as u64 {
        return Err(Unreadable);
    }
    let param = param.dict();
    let rows = match &name[..] {
        b"CCITTFaxDecode" | b"CCF" => {
            let int = |key, usual| param.and_then(|d| file.int(d, key)).unwrap_or(usual);
            let flag = |key| param.is_some_and(|d| matches!(file.get(d, key), Obj::Bool(true)));
            let columns = int("Columns", 1728).clamp(1, MAX_SIDE as i64) as usize;
            if columns as u64 * height as u64 > MAX_BITMAP as u64 {
                return Err(Unreadable);
            }
            let align = flag("EncodedByteAlign");
            let p = ccitt::Params { k: int("K", 0), width: columns, height: Some(height), align };
            Rows::Bitmap(ccitt::decode(&unpack.all(), &p).0, !flag("BlackIs1"))
        }
        b"JBIG2Decode" => {
            let globals = param.and_then(|d| file.stream(d, "JBIG2Globals"));
            let globals = globals.as_ref().map(|s| file.decode(s)).unwrap_or_default();
            Rows::Bitmap(jbig2::decode(&globals, &unpack.all(), width, height).ok_or(Unreadable)?, true)
        }
        _ => return Err(Unreadable),
    };
    Ok((Raw { width, height, parts: 1, bits: 1, rough: false, rows }, None, None))
}

// 縮める割合。描く大きさを下回らない
fn shrink(from: usize, to: f32) -> usize {
    (from / (to.max(1.0) as usize + 1)).max(1)
}

// 縮めた画像のうち、要る部分
struct Cells {
    by: (usize, usize),    // いくつの画素を 1 つにするか
    total: (usize, usize), // 全体の数
    x: Range<usize>,
    y: Range<usize>,
}

/// 画像のうち、画面に見える部分（左、上、右、下。全体が 0 から 1）
pub type Part = [f32; 4];

fn range(n: usize, from: f32, to: f32) -> Range<usize> {
    // なめらかに広げるときに、隣の画素も使う
    let start = ((from * n as f32) as usize).saturating_sub(2).min(n - 1);
    start..((to * n as f32) as usize + 3).clamp(start + 1, n)
}

// n のうちの range を、両側に、長さが most になるまで広げる
fn widen(range: Range<usize>, n: usize, most: usize) -> Range<usize> {
    let length = most.clamp(range.len(), n);
    let start = range.start.saturating_sub((length - range.len()) / 2).min(n - length);
    start..start + length
}

impl Cells {
    // wide なら、次に見える所も入るように、part の周りも読む
    fn new(width: usize, height: usize, size: (f32, f32), part: Part, wide: bool) -> Cells {
        let mut by = (shrink(width, size.0), shrink(height, size.1));
        loop {
            let total = (width.div_ceil(by.0), height.div_ceil(by.1));
            let (x, y) = (range(total.0, part[0], part[2]), range(total.1, part[1], part[3]));
            if x.len() * y.len() <= MAX_PIXELS {
                if !wide {
                    return Cells { by, total, x, y };
                }
                // 縦と横を同じ割合で広げ、片方が端まで届いたら、残りをもう片方に使う
                let more = libm::sqrtf(WIDE as f32 / (x.len() * y.len()) as f32).max(1.0);
                let most = (x.len() as f32 * more) as usize;
                let x = widen(x, total.0, most);
                let y = widen(y, total.1, WIDE / x.len());
                let x = widen(x, total.0, WIDE / y.len());
                return Cells { by, total, x, y };
            }
            if x.len() >= y.len() { by.0 += 1 } else { by.1 += 1 }
        }
    }

    fn len(&self) -> usize {
        self.x.len() * self.y.len()
    }

    // total に分けたときの（x, y）が、何番目の値にあたるか
    fn at(&self, x: usize, y: usize, total: (usize, usize)) -> usize {
        let place = |v: usize, from: usize, to: usize, range: &Range<usize>| {
            ((v as u64 * to as u64 / from as u64) as usize).clamp(range.start, range.end - 1) - range.start
        };
        place(y, total.1, self.total.1, &self.y) * self.x.len() + place(x, total.0, self.total.0, &self.x)
    }

    // 縮めた 1 行ごとに、その元になる行を add に渡し、集め終えたら done を呼ぶ
    fn run<S: Clone + Default>(
        &self,
        raw: Raw,
        mut add: impl FnMut(&mut S, &[u8]),
        mut done: impl FnMut(usize, &mut [S]),
    ) {
        let (height, parts) = (raw.height, raw.parts);
        let (left, right) = (self.x.start * self.by.0, (self.x.end * self.by.0).min(raw.width));
        let mut sums = vec![S::default(); self.x.len()];
        let mut now = None; // 集めている行
        raw.run(self.y.start * self.by.1, &mut |y, line| {
            let cell = y / self.by.1;
            if cell < self.y.start {
                return true;
            }
            if cell >= self.y.end {
                return false;
            }
            now = Some(cell - self.y.start);
            let line = &line[left * parts..right * parts];
            for (sum, samples) in sums.iter_mut().zip(line.chunks(self.by.0 * parts)) {
                samples.chunks_exact(parts).for_each(|sample| add(sum, sample));
            }
            if (y + 1) % self.by.1 == 0 || y + 1 == height {
                done(cell - self.y.start, &mut sums);
                sums.fill(S::default());
                now = None;
            }
            true
        });
        if let Some(row) = now {
            done(row, &mut sums);
        }
    }
}

struct Plane {
    data: Vec<u8>,
    cells: Cells,
    rough: bool,
}

// 1 成分の画像（濃さ）
fn plane(file: &File, stream: &Stream, size: (f32, f32), part: Part, stencil: bool, wide: bool) -> Result<Plane> {
    let raw = raw(file, stream, Some(1), stencil, false, size)?.0;
    let decode = entry(file, &stream.dict, "Decode", "D");
    let invert = file.items(&decode).and_then(|d| d.first()?.num()).unwrap_or(0.0) > 0.5;
    let rough = raw.rough;
    let cells = Cells::new(raw.width, raw.height, size, part, wide);
    let finish = |v: u8| if invert { 255 - v } else { v };
    let mut data = vec![finish(0); cells.len()];
    let top = raw.top() as u32;
    let add = |sum: &mut (u32, u32), sample: &[u8]| *sum = (sum.0 + u32::from(sample[0]), sum.1 + 1);
    cells.run(raw, add, |y, sums| {
        for (out, &mut (sum, n)) in data[y * sums.len()..].iter_mut().zip(sums) {
            *out = finish((u64::from(sum) * 255 / u64::from(n.max(1) * top)) as u8);
        }
    });
    Ok(Plane { data, cells, rough })
}

fn pixmap(data: Vec<u8>, width: usize, height: usize) -> Result<Pixmap> {
    let size = IntSize::from_wh(width as u32, height as u32).ok_or(Unreadable)?;
    Pixmap::from_vec(data, size).ok_or(Unreadable)
}

fn premultiply([r, g, b]: Rgb, a: u8) -> [u8; 4] {
    let part = |v: u8| ((u32::from(v) * u32::from(a) + 127) / 255) as u8;
    [part(r), part(g), part(b), a]
}

/// 縮めた画像。part は、入っている範囲
pub struct Loaded {
    pub pixmap: Pixmap,
    pub part: Part,
    pub rough: bool, // 求めた細かさより粗い
}

fn loaded(data: Vec<u8>, total: (usize, usize), x: Range<usize>, y: Range<usize>, rough: bool) -> Result<Loaded> {
    Ok(Loaded { pixmap: pixmap(data, x.len(), y.len())?, part: fractions(total, &x, &y), rough })
}

fn fractions(total: (usize, usize), x: &Range<usize>, y: &Range<usize>) -> Part {
    let at = |v: usize, n: usize| v as f32 / n as f32;
    [at(x.start, total.0), at(y.start, total.1), at(x.end, total.0), at(y.end, total.1)]
}

/// size は画面での大きさ（画素）、part は要る部分、color は型抜き（ImageMask）を塗る色
pub fn load(
    file: &File,
    stream: &Stream,
    resources: Option<&Dict>,
    size: (f32, f32),
    part: Part,
    color: Rgb,
) -> Result<Loaded> {
    let dict = &stream.dict;
    if is_stencil(file, stream) {
        // 0 の所を塗る
        let Plane { data, cells, rough } = plane(file, stream, size, part, true, true)?;
        let data = data.iter().flat_map(|&v| premultiply(color, 255 - v)).collect();
        return loaded(data, cells.total, cells.x, cells.y, rough);
    }
    let space = Space::read(file, &entry(file, dict, "ColorSpace", "CS"), resources);
    let (raw, clear, own) = {
        let indexed = matches!(space.as_deref(), Some(Space::Indexed { .. }));
        raw(file, stream, space.as_ref().map(|s| s.inputs()), false, indexed, size)?
    };
    let rough = raw.rough;
    let extra = matches!(raw.rows, Rows::Planes(_)); // JPEG 2000 には、余分な成分があることがある
    // 色空間が書かれていないか、画像と合わなければ、画像の中の決まりか、成分の数から決める
    let space = space.filter(|s| s.inputs() == raw.parts || extra && s.inputs() < raw.parts).unwrap_or_else(|| {
        Rc::new(match (own, raw.parts) {
            (Some(17), _) | (_, 1 | 2) => Space::Gray,
            (Some(16 | 18), _) | (_, 3) => Space::Rgb,
            _ => Space::Cmyk,
        })
    });
    let decode = file
        .items(&entry(file, dict, "Decode", "D"))
        .map(|d| d.iter().map(|v| v.num().unwrap_or(0.0) as f32).collect());
    let usual = space.decode(raw.bits.min(8));
    let decode: Vec<f32> = decode.filter(|d: &Vec<f32>| d.len() >= space.inputs() * 2).unwrap_or_else(|| usual.clone());
    let top = raw.top();
    let inputs = space.inputs().min(raw.parts).min(32);
    let convert = |sample: &[u8]| {
        let mut values = [0f32; 32];
        for (i, &v) in sample.iter().enumerate().take(inputs) {
            values[i] = decode[i * 2] + f32::from(v) / top * (decode[i * 2 + 1] - decode[i * 2]);
        }
        space.rgb(&values[..inputs])
    };
    // 1 成分なら、値は 256 通りしかない
    let single = raw.parts == 1;
    let table: Vec<Rgb> = if single { (0..=top as u8).map(|v| convert(&[v])).collect() } else { Vec::new() };
    let direct = matches!(*space, Space::Rgb) && raw.bits >= 8 && decode == usual;

    // 透かす色の範囲
    let mask = file.get(dict, "Mask");
    let key: Option<Vec<i64>> = file.items(&mask).map(|m| m.iter().map(|v| v.int().unwrap_or(0)).collect());
    let key = key.filter(|k| k.len() >= raw.parts * 2);
    let cells = Cells::new(raw.width, raw.height, size, part, true);
    let part = fractions(cells.total, &cells.x, &cells.y);
    let alpha = match (file.get(dict, "SMask"), &mask) {
        (Obj::Stream(soft), _) => plane(file, &soft, size, part, false, false).ok(),
        (_, Obj::Stream(hard)) => plane(file, hard, size, part, true, false).ok().map(|mut p| {
            p.data.iter_mut().for_each(|v| *v = 255 - *v);
            p
        }),
        _ => clear.map(|clear| {
            let raw = Raw {
                width: raw.width,
                height: raw.height,
                parts: 1,
                bits: 8,
                rough: false,
                rows: Rows::Planes(vec![clear]),
            };
            let cells = Cells::new(raw.width, raw.height, size, part, false);
            let mut data = vec![0; cells.len()];
            let add = |sum: &mut (u32, u32), sample: &[u8]| *sum = (sum.0 + u32::from(sample[0]), sum.1 + 1);
            cells.run(raw, add, |y, sums| {
                data[y * sums.len()..].iter_mut().zip(sums).for_each(|(out, sum)| *out = (sum.0 / sum.1.max(1)) as u8);
            });
            Plane { data, cells, rough }
        }),
    };

    let mut data = vec![0u8; cells.len() * 4];
    let mut last: (Vec<u8>, Rgb) = (Vec::new(), [0; 3]);
    // 色、見える数、全部の数
    let add = |sum: &mut [u32; 5], sample: &[u8]| {
        sum[4] += 1;
        if let Some(key) = &key
            && sample.iter().zip(key.chunks_exact(2)).all(|(&v, k)| (k[0]..=k[1]).contains(&i64::from(v)))
        {
            return;
        }
        let rgb = if direct {
            [sample[0], sample[1], sample[2]]
        } else if single {
            table[usize::from(sample[0])]
        } else {
            if last.0 != sample {
                last.0.clear();
                last.0.extend_from_slice(sample);
                last.1 = convert(sample);
            }
            last.1
        };
        (0..3).for_each(|i| sum[i] += u32::from(rgb[i]));
        sum[3] += 1;
    };
    cells.run(raw, add, |y, sums| {
        for (out, &mut [r, g, b, seen, all]) in data[y * sums.len() * 4..].chunks_exact_mut(4).zip(sums) {
            let n = seen.max(1);
            let color = [(r / n) as u8, (g / n) as u8, (b / n) as u8];
            out.copy_from_slice(&premultiply(color, (seen * 255 / all.max(1)) as u8));
        }
    });
    let Some(alpha) = alpha else { return loaded(data, cells.total, cells.x, cells.y, rough) };
    // 透明度のほうが細かければ、そちらに合わせる
    let mut total = (cells.total.0.max(alpha.cells.total.0), cells.total.1.max(alpha.cells.total.1));
    // 色は横だけ、透明度は縦だけ細かい画像を合わせると、大きくなりすぎる
    if range(total.0, part[0], part[2]).len() * range(total.1, part[1], part[3]).len() > MAX_PIXELS {
        total = cells.total;
    }
    if total == cells.total {
        for (i, color) in data.chunks_exact_mut(4).enumerate() {
            let (x, y) = (cells.x.start + i % cells.x.len(), cells.y.start + i / cells.x.len());
            let clear = alpha.data[alpha.cells.at(x, y, total)];
            color.copy_from_slice(&premultiply([color[0], color[1], color[2]], clear));
        }
        return loaded(data, total, cells.x, cells.y, rough);
    }
    let (x, y) = (range(total.0, part[0], part[2]), range(total.1, part[1], part[3]));
    let mut out = Vec::with_capacity(x.len() * y.len() * 4);
    for y in y.clone() {
        for x in x.clone() {
            let at = cells.at(x, y, total) * 4;
            let clear = alpha.data[alpha.cells.at(x, y, total)];
            out.extend(premultiply([data[at], data[at + 1], data[at + 2]], clear));
        }
    }
    loaded(out, total, x, y, rough)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_around_the_visible_part() {
        // 300dpi の A4 の一部。縦にも横にも余裕がある
        let cells = Cells::new(2480, 3508, (4000.0, 5600.0), [0.3, 0.4, 0.7, 0.6], true);
        assert!(cells.x.len() > 1600 && cells.y.len() > 1100 && cells.len() <= WIDE);
        assert!(cells.x.start < 500 && cells.x.end > 1980);
        // 横が端まで届けば、残りを縦に使う
        let cells = Cells::new(1000, 9000, (4000.0, 36000.0), [0.0, 0.4, 1.0, 0.5], true);
        assert!(cells.x == (0..1000) && cells.y.len() > 4000);
    }
}
