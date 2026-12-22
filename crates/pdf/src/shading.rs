//! グラデーション（ISO 32000 の種類 1〜3）
use crate::color::{Rgb, Space};
use crate::file::File;
use crate::func::Function;
use crate::object::{Dict, Obj};
use alloc::vec::Vec;
use tiny_skia::{IntSize, Pixmap, Point, Transform};

enum Kind {
    Function { inverse: Transform, function: Function, space: alloc::rc::Rc<Space>, domain: [f32; 4] },
    Axial([f32; 4]),
    Radial([f32; 6]),
}

pub struct Shading {
    kind: Kind,
    colors: Vec<Rgb>, // t を 256 に分けた色
    extend: [bool; 2],
    bbox: Option<[f32; 4]>,
    background: Option<Rgb>,
}

impl Shading {
    pub fn read(file: &File, obj: &Obj, resources: Option<&Dict>) -> Option<Shading> {
        let dict = obj.dict()?;
        let space = Space::read(file, dict.raw("ColorSpace")?, resources)?;
        let function = dict.raw("Function").and_then(|f| Function::read(file, f));
        let small = |v: f64| v as f32;
        let bbox = file.floats::<4>(dict, "BBox").map(|b| b.map(small));
        let background =
            file.numbers(dict, "Background").map(|v| space.rgb(&v.into_iter().map(small).collect::<Vec<_>>()));
        let extend = file.array(dict, "Extend").unwrap_or_default();
        let extend = [0, 1].map(|i| matches!(extend.get(i), Some(Obj::Bool(true))));
        let mut colors = Vec::new();
        let kind = match file.int(dict, "ShadingType")? {
            1 => {
                let matrix = file.floats::<6>(dict, "Matrix").map_or(Transform::identity(), |m| {
                    let m = m.map(small);
                    Transform::from_row(m[0], m[1], m[2], m[3], m[4], m[5])
                });
                let domain = file.floats::<4>(dict, "Domain").unwrap_or([0.0, 1.0, 0.0, 1.0]).map(small);
                Kind::Function { inverse: matrix.invert()?, function: function?, space, domain }
            }
            kind @ (2 | 3) => {
                let [t0, t1] = file.floats::<2>(dict, "Domain").unwrap_or([0.0, 1.0]).map(small);
                let function = function?;
                colors.extend((0..256).map(|i| space.rgb(&function.call(&[t0 + (t1 - t0) * i as f32 / 255.0]))));
                if kind == 2 {
                    Kind::Axial(file.floats::<4>(dict, "Coords")?.map(small))
                } else {
                    Kind::Radial(file.floats::<6>(dict, "Coords")?.map(small))
                }
            }
            _ => return None,
        };
        Some(Shading { kind, colors, extend, bbox, background })
    }

    /// 画面の area（左、上、右、下）に塗る色を並べる。ts はグラデーションの座標から画面へ
    pub fn layer(&self, ts: Transform, area: [i32; 4], background: bool) -> Option<Pixmap> {
        let inverse = ts.invert()?;
        let size = IntSize::from_wh((area[2] - area[0]) as u32, (area[3] - area[1]) as u32)?;
        let mut data = Vec::with_capacity(size.width() as usize * size.height() as usize * 4);
        for y in area[1]..area[3] {
            for x in area[0]..area[2] {
                let mut p = Point::from_xy(x as f32 + 0.5, y as f32 + 0.5);
                inverse.map_point(&mut p);
                let inside = self.bbox.is_none_or(|b| {
                    p.x >= b[0].min(b[2]) && p.x <= b[0].max(b[2]) && p.y >= b[1].min(b[3]) && p.y <= b[1].max(b[3])
                });
                let color = if inside { self.color(p) } else { None };
                let [r, g, b, a] = match color.or(self.background.filter(|_| background)) {
                    Some([r, g, b]) => [r, g, b, 255],
                    None => [0; 4],
                };
                data.extend([r, g, b, a]);
            }
        }
        Pixmap::from_vec(data, size)
    }

    fn color(&self, mut p: Point) -> Option<Rgb> {
        let t = match &self.kind {
            Kind::Function { inverse, function, space, domain } => {
                inverse.map_point(&mut p);
                let inside = p.x >= domain[0] && p.x <= domain[1] && p.y >= domain[2] && p.y <= domain[3];
                return inside.then(|| space.rgb(&function.call(&[p.x, p.y])));
            }
            Kind::Axial([x0, y0, x1, y1]) => {
                let (dx, dy) = (x1 - x0, y1 - y0);
                let length = dx * dx + dy * dy;
                let t = if length == 0.0 { 0.0 } else { ((p.x - x0) * dx + (p.y - y0) * dy) / length };
                if t < 0.0 && !self.extend[0] || t > 1.0 && !self.extend[1] {
                    return None;
                }
                t
            }
            // 2 つの円の間を動く円のうち、この点を通る、いちばん後のもの
            Kind::Radial([x0, y0, r0, x1, y1, r1]) => {
                let (dx, dy, dr) = (x1 - x0, y1 - y0, r1 - r0);
                let (px, py) = (p.x - x0, p.y - y0);
                let a = dx * dx + dy * dy - dr * dr;
                let b = px * dx + py * dy + r0 * dr;
                let c = px * px + py * py - r0 * r0;
                let valid =
                    |t: &f32| r0 + t * dr >= 0.0 && (*t >= 0.0 || self.extend[0]) && (*t <= 1.0 || self.extend[1]);
                if a.abs() < 1e-6 {
                    Some(c / (2.0 * b)).filter(|t| t.is_finite()).filter(valid)?
                } else {
                    let root = b * b - a * c;
                    if root < 0.0 {
                        return None;
                    }
                    let root = libm::sqrtf(root);
                    let (s, t) = ((b + root) / a, (b - root) / a);
                    [s.max(t), s.min(t)].into_iter().find(valid)?
                }
            }
        };
        self.colors.get((t.clamp(0.0, 1.0) * 255.0 + 0.5) as usize).copied()
    }
}
