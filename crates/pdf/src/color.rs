//! 色空間
use crate::file::File;
use crate::func::Function;
use crate::object::{Dict, Obj};
use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;

pub type Rgb = [u8; 3];

pub enum Space {
    Gray,
    Rgb,
    Cmyk,
    Lab { white: [f32; 3], range: [f32; 4] },
    Indexed { base: Rc<Space>, top: usize, table: Vec<u8> },
    Tint { inputs: usize, base: Rc<Space>, function: Option<Function>, none: bool }, // Separation と DeviceN
    Pattern(Option<Rc<Space>>),
}

fn byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// 印刷の 4 色を画面の色にする。インクの重なり 16 通りの色を、量に応じて混ぜる
pub fn cmyk([c, m, y, k]: [f32; 4]) -> Rgb {
    // K のないときの色。並びは C + 2M + 4Y
    const INKS: [[f32; 3]; 8] = [
        [255.0, 255.0, 255.0],
        [0.0, 174.0, 239.0],
        [236.0, 0.0, 140.0],
        [46.0, 49.0, 146.0],
        [255.0, 242.0, 0.0],
        [0.0, 166.0, 81.0],
        [237.0, 28.0, 36.0],
        [54.0, 54.0, 57.0],
    ];
    const BLACK: [f32; 3] = [35.0 / 255.0, 31.0 / 255.0, 32.0 / 255.0]; // K だけのときの明るさ
    let [c, m, y, k] = [c, m, y, k].map(|v| v.clamp(0.0, 1.0));
    let mut out = [0.0; 3];
    for (i, ink) in INKS.iter().enumerate() {
        let part = |bit: usize, v: f32| if i >> bit & 1 == 1 { v } else { 1.0 - v };
        let weight = part(0, c) * part(1, m) * part(2, y);
        out.iter_mut().zip(ink).for_each(|(o, v)| *o += weight * v);
    }
    core::array::from_fn(|i| (out[i] * (1.0 - k + k * BLACK[i]) + 0.5) as u8)
}

impl Space {
    pub fn read(file: &File, obj: &Obj, resources: Option<&Dict>) -> Option<Rc<Space>> {
        Self::read_at(file, obj, resources, 0)
    }

    fn read_at(file: &File, obj: &Obj, resources: Option<&Dict>, depth: usize) -> Option<Rc<Space>> {
        if depth > 8 {
            return None;
        }
        let obj = file.resolve(obj);
        if let Some(name) = obj.name() {
            return Some(Rc::new(match name {
                b"DeviceGray" | b"G" | b"CalGray" => Space::Gray,
                b"DeviceRGB" | b"RGB" | b"CalRGB" => Space::Rgb,
                b"DeviceCMYK" | b"CMYK" => Space::Cmyk,
                b"Pattern" => Space::Pattern(None),
                _ => {
                    let spaces = file.dict(resources?, "ColorSpace")?;
                    let named = spaces.raw(core::str::from_utf8(name).ok()?)?;
                    return Self::read_at(file, named, None, depth + 1);
                }
            }));
        }
        let items = file.items(&obj)?;
        let inner = |i: usize| Self::read_at(file, items.get(i)?, resources, depth + 1);
        Some(Rc::new(match items.first()?.name()? {
            b"ICCBased" => {
                let dict = items.get(1)?.dict()?;
                match file.int(dict, "N") {
                    Some(1) => Space::Gray,
                    Some(3) => {
                        // Lab を元にしたものだけは、RGB として読めない
                        let base = dict.raw("Alternate").and_then(|a| Self::read_at(file, a, resources, depth + 1));
                        return Some(base.filter(|b| matches!(**b, Space::Lab { .. })).unwrap_or(Rc::new(Space::Rgb)));
                    }
                    Some(4) => Space::Cmyk,
                    _ => return Self::read_at(file, dict.raw("Alternate")?, resources, depth + 1),
                }
            }
            b"Lab" => {
                let dict = items.get(1)?.dict()?;
                let [a, b, c, d] =
                    file.floats::<4>(dict, "Range").unwrap_or([-100.0, 100.0, -100.0, 100.0]).map(|v| v as f32);
                Space::Lab {
                    white: file.floats::<3>(dict, "WhitePoint").unwrap_or([0.9505, 1.0, 1.089]).map(|v| v as f32),
                    range: [a.min(b), a.max(b), c.min(d), c.max(d)],
                }
            }
            b"Indexed" | b"I" => {
                let base = inner(1).filter(|b| !matches!(**b, Space::Indexed { .. } | Space::Pattern(_)))?;
                let top = items.get(2)?.int()?.clamp(0, 255) as usize;
                let size = (top + 1) * base.inputs();
                let table = match items.get(3)? {
                    Obj::Str(text) => text[..text.len().min(size)].to_vec(),
                    Obj::Stream(stream) => file.unpack(stream).most(size).into_owned(),
                    _ => return None,
                };
                Space::Indexed { base, top, table }
            }
            b"Separation" | b"DeviceN" => {
                let names = items.get(1)?;
                let inputs = if let Obj::Arr(names) = names { names.len() } else { 1 };
                if inputs == 0 || inputs > 32 {
                    return None;
                }
                Space::Tint {
                    inputs,
                    base: inner(2)?,
                    function: Function::read(file, items.get(3)?),
                    none: names.name() == Some(b"None"),
                }
            }
            b"Pattern" => Space::Pattern(inner(1)),
            _ => return Self::read_at(file, items.first()?, None, depth + 1),
        }))
    }

    pub fn inputs(&self) -> usize {
        match self {
            Space::Gray | Space::Indexed { .. } => 1,
            Space::Rgb | Space::Lab { .. } => 3,
            Space::Cmyk => 4,
            Space::Tint { inputs, .. } => *inputs,
            Space::Pattern(base) => base.as_ref().map_or(0, |b| b.inputs()),
        }
    }

    /// 使っているメモリの目安
    pub fn size(&self) -> usize {
        size_of::<Space>()
            + match self {
                Space::Indexed { base, table, .. } => base.size() + table.len(),
                Space::Tint { base, function, .. } => base.size() + function.as_ref().map_or(0, Function::size),
                Space::Pattern(Some(base)) => base.size(),
                _ => 0,
            }
    }

    /// 最初の色
    pub fn initial(&self) -> Vec<f32> {
        match self {
            Space::Cmyk => vec![0.0, 0.0, 0.0, 1.0],
            Space::Tint { inputs, .. } => vec![1.0; *inputs],
            _ => vec![0.0; self.inputs()],
        }
    }

    /// 画像の値の範囲
    pub fn decode(&self, bits: usize) -> Vec<f32> {
        match self {
            Space::Lab { range, .. } => [&[0.0, 100.0], &range[..]].concat(),
            Space::Indexed { .. } => vec![0.0, ((1u32 << bits) - 1) as f32],
            _ => [0.0, 1.0].repeat(self.inputs()),
        }
    }

    /// 塗らない色（Separation の None）
    pub fn invisible(&self) -> bool {
        matches!(self, Space::Tint { none: true, .. })
    }

    pub fn rgb(&self, v: &[f32]) -> Rgb {
        let at = |i: usize| v.get(i).copied().unwrap_or(0.0);
        match self {
            Space::Gray => [byte(at(0)); 3],
            Space::Rgb => [byte(at(0)), byte(at(1)), byte(at(2))],
            Space::Cmyk => cmyk([at(0), at(1), at(2), at(3)]),
            Space::Lab { white, range } => {
                let l = (at(0).clamp(0.0, 100.0) + 16.0) / 116.0;
                let (a, b) = (at(1).clamp(range[0], range[1]), at(2).clamp(range[2], range[3]));
                let curve = |v: f32| if v > 6.0 / 29.0 { v * v * v } else { (v - 4.0 / 29.0) * 108.0 / 841.0 };
                // 白を sRGB の白（D65）に合わせてから、sRGB にする
                let x = curve(l + a / 500.0) * if white[0] > 0.0 { 0.9505 } else { 0.0 };
                let (y, z) = (curve(l), curve(l - b / 200.0) * 1.089);
                let gamma =
                    |v: f32| byte(if v <= 0.003_130_8 { v * 12.92 } else { 1.055 * libm::powf(v, 1.0 / 2.4) - 0.055 });
                [
                    gamma(3.2406 * x - 1.5372 * y - 0.4986 * z),
                    gamma(-0.9689 * x + 1.8758 * y + 0.0415 * z),
                    gamma(0.0557 * x - 0.2040 * y + 1.0570 * z),
                ]
            }
            Space::Indexed { base, top, table } => {
                let n = base.inputs();
                let index = (at(0).max(0.0) as usize).min(*top);
                let range = base.decode(8);
                let color: Vec<f32> = (0..n)
                    .map(|i| {
                        let v = f32::from(table.get(index * n + i).copied().unwrap_or(0)) / 255.0;
                        range[i * 2] + v * (range[i * 2 + 1] - range[i * 2])
                    })
                    .collect();
                base.rgb(&color)
            }
            Space::Tint { base, function, .. } => match function {
                Some(function) => base.rgb(&function.call(v)),
                None => [byte(1.0 - at(0)); 3],
            },
            Space::Pattern(_) => [0; 3],
        }
    }
}
