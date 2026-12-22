//! 画像を、描く大きさまで縮めながら画素にする
use crate::color::{Rgb, Space};
use crate::file::File;
use crate::filter::MAX_OUT;
use crate::object::{Dict, Obj, Stream};
use alloc::borrow::Cow;
use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;
use tiny_skia::{IntSize, Pixmap};
use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

const MAX_PIXELS: usize = 1 << 26;

/// 読めない画像（JPEG 2000、JBIG2、CCITT）か、壊れた画像
pub struct Unreadable;

type Result<T> = core::result::Result<T, Unreadable>;

// 圧縮を解いた画像
struct Raw<'a> {
    data: Cow<'a, [u8]>,
    width: usize,
    height: usize,
    parts: usize,
    bits: usize,
    row: usize, // 1 行のバイト数
}

impl Raw<'_> {
    // y 行目の値を並べる。16 ビットは上の 8 ビットだけ
    fn read(&self, y: usize, out: &mut [u8]) {
        let row = self.data.get(y * self.row..).unwrap_or(&[]);
        let at = |i: usize| row.get(i).copied().unwrap_or(0);
        match self.bits {
            8 => {
                let n = row.len().min(out.len());
                out[..n].copy_from_slice(&row[..n]);
                out[n..].fill(0);
            }
            16 => out.iter_mut().enumerate().for_each(|(i, o)| *o = at(i * 2)),
            bits => {
                let mask = ((1u16 << bits) - 1) as u8;
                out.iter_mut().enumerate().for_each(|(i, o)| *o = at(i * bits / 8) >> (8 - bits - i * bits % 8) & mask);
            }
        }
    }

    fn top(&self) -> f32 {
        if self.bits >= 8 { 255.0 } else { ((1u16 << self.bits) - 1) as f32 }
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

fn jpeg(data: &[u8]) -> Option<Raw<'static>> {
    let start = data.windows(2).position(|w| w == [0xFF, 0xD8])?;
    let options = DecoderOptions::default().set_max_width(1 << 15).set_max_height(1 << 15);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(&data[start..]), options);
    decoder.decode_headers().ok()?;
    let info = decoder.info()?;
    let (width, height) = (usize::from(info.width), usize::from(info.height));
    let input = decoder.input_colorspace()?;
    let (space, parts) = match input.num_components() {
        1 => (ColorSpace::Luma, 1),
        3 => (ColorSpace::RGB, 3),
        4 => (input, 4),
        _ => return None,
    };
    decoder.set_options(options.jpeg_set_out_colorspace(space));
    // 少しずつ細かくなる形式は、途中の値にも 2 倍ほどのメモリを使う
    let limit = if info.sof.is_progressive() { MAX_OUT / 2 } else { MAX_OUT };
    if width * height == 0 || width * height * parts > limit {
        return None;
    }
    let size = decoder.output_buffer_size().filter(|&n| n == width * height * parts)?;
    let mut out = vec![0u8; size];
    decoder.decode_into(&mut out).ok()?;
    if space == ColorSpace::YCCK {
        for p in out.chunks_exact_mut(4) {
            let (y, cb, cr) = (f32::from(p[0]), f32::from(p[1]) - 128.0, f32::from(p[2]) - 128.0);
            p[0] = (255.5 - (y + 1.402 * cr)).clamp(0.0, 255.0) as u8;
            p[1] = (255.5 - (y - 0.344_14 * cb - 0.714_14 * cr)).clamp(0.0, 255.0) as u8;
            p[2] = (255.5 - (y + 1.772 * cb)).clamp(0.0, 255.0) as u8;
        }
    }
    Some(Raw { data: Cow::Owned(out), width, height, parts, bits: 8, row: width * parts })
}

fn raw<'a>(file: &'a File, stream: &'a Stream, parts: Option<usize>, stencil: bool) -> Result<Raw<'a>> {
    let dict = &stream.dict;
    let int = |long, short| entry(file, dict, long, short).int().and_then(|v| usize::try_from(v).ok());
    let decoded = file.decode(stream);
    if let Some((name, _)) = &decoded.image {
        return if matches!(&name[..], b"DCTDecode" | b"DCT") {
            jpeg(&decoded.data).ok_or(Unreadable)
        } else {
            Err(Unreadable)
        };
    }
    let (width, height) = (int("Width", "W").ok_or(Unreadable)?, int("Height", "H").ok_or(Unreadable)?);
    let bits = if stencil { 1 } else { int("BitsPerComponent", "BPC").unwrap_or(8) };
    let parts = if stencil { 1 } else { parts.ok_or(Unreadable)? };
    let pixels = width.checked_mul(height).filter(|n| (1..=MAX_PIXELS).contains(n)).ok_or(Unreadable)?;
    // 色のない色空間（Pattern）の画像はない
    if parts == 0 || !matches!(bits, 1 | 2 | 4 | 8 | 16) || pixels as u64 * (parts * bits) as u64 / 8 > MAX_OUT as u64 {
        return Err(Unreadable);
    }
    let row = (width * parts * bits).div_ceil(8);
    Ok(Raw { data: decoded.data, width, height, parts, bits, row })
}

// 縮める割合。描く大きさを下回らない
fn shrink(from: usize, to: f32) -> usize {
    (from / (to.max(1.0) as usize + 1)).max(1)
}

struct Plane {
    data: Vec<u8>,
    width: usize,
    height: usize,
}

impl Plane {
    fn at(&self, x: usize, y: usize, (w, h): (usize, usize)) -> u8 {
        self.data[y * self.height / h * self.width + x * self.width / w]
    }
}

// 1 成分の画像（濃さ）
fn plane(file: &File, stream: &Stream, size: (f32, f32), stencil: bool) -> Result<Plane> {
    let raw = raw(file, stream, Some(1), stencil)?;
    let decode = entry(file, &stream.dict, "Decode", "D");
    let invert = file.items(&decode).and_then(|d| d.first()?.num()).unwrap_or(0.0) > 0.5;
    let (kx, ky) = (shrink(raw.width, size.0), shrink(raw.height, size.1));
    let (width, height) = (raw.width.div_ceil(kx), raw.height.div_ceil(ky));
    let mut data = Vec::with_capacity(width * height);
    let mut line = vec![0u8; raw.width * raw.parts];
    let top = raw.top() as u32;
    for y in 0..height {
        let mut sums = vec![(0u32, 0u32); width];
        for source in y * ky..((y + 1) * ky).min(raw.height) {
            raw.read(source, &mut line);
            for (x, v) in line.iter().step_by(raw.parts).enumerate() {
                let sum = &mut sums[x / kx];
                *sum = (sum.0 + u32::from(*v), sum.1 + 1);
            }
        }
        data.extend(sums.iter().map(|&(sum, n)| {
            let v = (u64::from(sum) * 255 / u64::from(n.max(1) * top)) as u8;
            if invert { 255 - v } else { v }
        }));
    }
    Ok(Plane { data, width, height })
}

fn pixmap(data: Vec<u8>, width: usize, height: usize) -> Result<Pixmap> {
    let size = IntSize::from_wh(width as u32, height as u32).ok_or(Unreadable)?;
    Pixmap::from_vec(data, size).ok_or(Unreadable)
}

fn premultiply([r, g, b]: Rgb, a: u8) -> [u8; 4] {
    let part = |v: u8| ((u32::from(v) * u32::from(a) + 127) / 255) as u8;
    [part(r), part(g), part(b), a]
}

/// size は画面での大きさ（画素）。color は型抜き（ImageMask）を塗る色
pub fn load(file: &File, stream: &Stream, resources: Option<&Dict>, size: (f32, f32), color: Rgb) -> Result<Pixmap> {
    let dict = &stream.dict;
    if is_stencil(file, stream) {
        // 0 の所を塗る
        let plane = plane(file, stream, size, true)?;
        let data = plane.data.iter().flat_map(|&v| premultiply(color, 255 - v)).collect();
        return pixmap(data, plane.width, plane.height);
    }
    let space = Space::read(file, &entry(file, dict, "ColorSpace", "CS"), resources);
    let raw = raw(file, stream, space.as_ref().map(|s| s.inputs()), false)?;
    // 色空間が書かれていないか、画像と合わなければ、成分の数から決める
    let space = space.filter(|s| s.inputs() == raw.parts).unwrap_or_else(|| {
        Rc::new(match raw.parts {
            1 => Space::Gray,
            3 => Space::Rgb,
            _ => Space::Cmyk,
        })
    });
    let decode = file
        .items(&entry(file, dict, "Decode", "D"))
        .map(|d| d.iter().map(|v| v.num().unwrap_or(0.0) as f32).collect());
    let usual = space.decode(raw.bits.min(8));
    let decode: Vec<f32> = decode.filter(|d: &Vec<f32>| d.len() >= raw.parts * 2).unwrap_or_else(|| usual.clone());
    let top = raw.top();
    let convert = |sample: &[u8]| {
        let mut values = [0f32; 32];
        for (i, &v) in sample.iter().enumerate().take(32) {
            values[i] = decode[i * 2] + f32::from(v) / top * (decode[i * 2 + 1] - decode[i * 2]);
        }
        space.rgb(&values[..sample.len().min(32)])
    };
    // 1 成分なら、値は 256 通りしかない
    let table: Vec<Rgb> = if raw.parts == 1 { (0..=top as u8).map(|v| convert(&[v])).collect() } else { Vec::new() };
    let direct = matches!(*space, Space::Rgb) && raw.bits >= 8 && decode == usual;

    // 透かす色の範囲
    let mask = file.get(dict, "Mask");
    let key: Option<Vec<i64>> = file.items(&mask).map(|m| m.iter().map(|v| v.int().unwrap_or(0)).collect());
    let key = key.filter(|k| k.len() >= raw.parts * 2);
    let alpha = match (file.get(dict, "SMask"), &mask) {
        (Obj::Stream(soft), _) => plane(file, &soft, size, false).ok(),
        (_, Obj::Stream(hard)) => plane(file, hard, size, true).ok().map(|mut p| {
            p.data.iter_mut().for_each(|v| *v = 255 - *v);
            p
        }),
        _ => None,
    };

    let (kx, ky) = (shrink(raw.width, size.0), shrink(raw.height, size.1));
    let (width, height) = (raw.width.div_ceil(kx), raw.height.div_ceil(ky));
    let mut data: Vec<u8> = Vec::with_capacity(width * height * 4);
    let mut line = vec![0u8; raw.width * raw.parts];
    let mut last: (Vec<u8>, Rgb) = (Vec::new(), [0; 3]);
    for y in 0..height {
        let mut sums = vec![[0u32; 5]; width]; // 色、見える数、全部の数
        for source in y * ky..((y + 1) * ky).min(raw.height) {
            if source * raw.row >= raw.data.len() {
                break; // 途中で切れている画像の残りは、透かす
            }
            raw.read(source, &mut line);
            for (x, sample) in line.chunks_exact(raw.parts).enumerate() {
                let sum = &mut sums[x / kx];
                sum[4] += 1;
                if let Some(key) = &key
                    && sample.iter().zip(key.chunks_exact(2)).all(|(&v, k)| (k[0]..=k[1]).contains(&i64::from(v)))
                {
                    continue;
                }
                let rgb = if direct {
                    [sample[0], sample[1], sample[2]]
                } else if raw.parts == 1 {
                    table[usize::from(sample[0])]
                } else {
                    if last.0 != sample {
                        last = (sample.to_vec(), convert(sample));
                    }
                    last.1
                };
                (0..3).for_each(|i| sum[i] += u32::from(rgb[i]));
                sum[3] += 1;
            }
        }
        for [r, g, b, seen, all] in sums {
            let n = seen.max(1);
            data.extend(premultiply([(r / n) as u8, (g / n) as u8, (b / n) as u8], (seen * 255 / all.max(1)) as u8));
        }
    }
    let Some(alpha) = alpha else { return pixmap(data, width, height) };
    // 透明度のほうが細かければ、そちらに合わせる
    let (w, h) = (width.max(alpha.width), height.max(alpha.height));
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let at = (y * height / h * width + x * width / w) * 4;
            out.extend(premultiply([data[at], data[at + 1], data[at + 2]], alpha.at(x, y, (w, h))));
        }
    }
    pixmap(out, w, h)
}
