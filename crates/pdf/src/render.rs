//! ページの中身（描画の命令の並び）を動かして、画素にする
use crate::color::{Rgb, Space};
use crate::file::File;
use crate::filter::MAX_OUT;
use crate::font::{Font, Glyph, Table};
use crate::func::Function;
use crate::image;
use crate::meter::{Held, Meter, Metered};
use crate::object::{Dict, Lexer, Obj, Stream, Token, is_space};
use crate::shading::Shading;
use crate::{LoadFont, japan1};
use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::ops::Range;
use tiny_skia::{
    BlendMode, Color, FillRule, FilterQuality, LineCap, LineJoin, Mask, MaskType, Paint, Path, PathBuilder,
    PathSegment, PathStroker, Pattern, Pixmap, PixmapPaint, PixmapRef, Point, Rect, SpreadMode, Stroke, StrokeDash,
    Transform,
};

const MAX_DEPTH: usize = 12; // フォームとパターンの入れ子
const MAX_STEPS: u32 = 4_000_000; // 1 ページの命令の数
const MAX_STATES: usize = 512; // q の入れ子
const MAX_CELL: f32 = 2048.0; // 繰り返しのパターンの 1 つの大きさ
const MAX_KEPT: usize = 32 << 20; // 覚えておくパターンの量
const MAX_IMAGES: usize = 48 << 20; // 覚えておく画像の量
const MAX_IMAGE: f32 = 2_000_000.0; // これより大きく描く画像は、見える部分だけを読む（画素）
const MAX_FONTS: usize = 32 << 20; // 次のページまで覚えておくフォントの量
const MAX_LIVE_FONTS: usize = 72 << 20; // 描いている間に持つフォントの量
const MAX_LIVE: usize = 96 << 20; // 描いている間に持つ、フォントと画像のほかの量（マスク、重ねる絵、描画の命令など）
const MAX_PATH: usize = 1 << 19; // 1 つの経路の点の数
const MAX_PIECE: usize = 1 << 17; // 線を引くときの、1 回に扱う経路の点の数
const MAX_DASHES: f32 = 50_000.0; // 1 つの経路の点線の数
const MAX_DASH: usize = 256; // 点線の模様の長さ
const FAR: f32 = 30000.0; // これより遠い点は、ここに寄せる

type Area = [i32; 4]; // 左、上、右、下
type Layer = Rc<Metered<Mask>>;
type Key = (usize, u32, u32, Rgb); // 描いた画像とパターンの、ファイルの中の場所、幅、高さ、塗る色

#[derive(Clone)]
enum Ink {
    Color(Rgb),
    Pattern(Rc<Metered<Obj>>, Rgb), // 色のないパターンを塗る色
    None,
}

#[derive(Clone)]
struct State {
    ctm: Transform,
    spaces: [Rc<Metered<Rc<Space>>>; 2], // 塗り、線
    inks: [Ink; 2],
    alphas: [f32; 2],
    blend: BlendMode,
    soft: Option<Layer>,
    clip: Area,
    mask: Option<Layer>,            // 四角でない切り抜き
    joined: RefCell<Option<Layer>>, // clip・mask・soft を合わせたもの（要るときに作る）
    width: f32,
    cap: LineCap,
    join: LineJoin,
    miter: f32,
    dash: (Vec<f32>, f32),
    font: Option<Rc<Font>>,
    size: f32,
    letter: f32,
    word: f32,
    stretch: f32,
    leading: f32,
    rise: f32,
    mode: i64,
    locked: bool, // 色の命令を受けない（色のないパターンと字）
}

impl State {
    fn new(ctm: Transform, (width, height): (u32, u32)) -> State {
        State {
            ctm,
            spaces: [Space::Gray, Space::Gray].map(|space| Rc::new(Metered::new(Rc::new(space), None))),
            inks: [Ink::Color([0; 3]), Ink::Color([0; 3])],
            alphas: [1.0; 2],
            blend: BlendMode::SourceOver,
            soft: None,
            clip: [0, 0, width as i32, height as i32],
            mask: None,
            joined: RefCell::new(None),
            width: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter: 10.0,
            dash: (Vec::new(), 0.0),
            font: None,
            size: 1.0,
            letter: 0.0,
            word: 0.0,
            stretch: 1.0,
            leading: 0.0,
            rise: 0.0,
            mode: 0,
            locked: false,
        }
    }

    fn narrow(&mut self, area: Area) {
        self.clip = cross(self.clip, area);
        self.joined.take();
    }

    // area の大きさの別の画面に描くときの状態。まとめて重ねるときに掛けるもの（透明度など）は除く
    fn moved(mut self, area: Area, meter: &Meter) -> State {
        self.ctm = shift(self.ctm, area);
        self.clip = [0, 0, area[2] - area[0], area[3] - area[1]];
        self.mask = self.mask.and_then(|mask| cut(&mask, area, meter));
        (self.alphas, self.blend, self.soft) = ([1.0; 2], BlendMode::SourceOver, None);
        self.joined.take();
        self
    }

    // area に描くときに渡すマスク。切り抜きが要らなければ None
    fn mask(&self, area: Area, (width, height): (u32, u32), meter: &Meter) -> Option<Layer> {
        let within = cross(area, [0, 0, width as i32, height as i32]);
        let inside = cross(within, self.clip) == within;
        match (&self.mask, &self.soft) {
            (None, None) if inside => return None,
            (Some(mask), None) if inside => return Some(mask.clone()),
            _ => {}
        }
        let mut joined = self.joined.borrow_mut();
        if joined.is_none() {
            let mut mask = Mask::new(width, height)?;
            for row in rows(self.clip, width) {
                let out = &mut mask.data_mut()[row.clone()];
                match &self.mask {
                    Some(mask) => out.copy_from_slice(&mask.data()[row.clone()]),
                    None => out.fill(255),
                }
                if let Some(soft) = &self.soft {
                    multiply(out, &soft.data()[row]);
                }
            }
            // 残りが少なければ覚えず、毎回作る
            let size = mask.data().len();
            if size > meter.left() {
                return Some(Rc::new(Metered::new(mask, None)));
            }
            *joined = Some(Rc::new(Metered::new(mask, meter.take(size))));
        }
        joined.clone()
    }
}

fn multiply(out: &mut [u8], by: &[u8]) {
    out.iter_mut().zip(by).for_each(|(o, b)| *o = ((u32::from(*o) * u32::from(*b) + 127) / 255) as u8);
}

// area の左上を原点にする
fn shift(ts: Transform, area: Area) -> Transform {
    ts.post_translate(-area[0] as f32, -area[1] as f32)
}

fn plain(mask: &Option<Layer>) -> Option<&Mask> {
    mask.as_ref().map(|mask| &***mask)
}

// 画面の幅が width のときの、area の行ごとの画素の場所
fn rows(area: Area, width: u32) -> impl Iterator<Item = Range<usize>> {
    let [x0, y0, x1, y1] = area.map(|v| v as usize);
    (y0..y1).map(move |y| y * width as usize + x0..y * width as usize + x1)
}

// マスクの area の分だけを取り出す
fn cut(mask: &Mask, area: Area, meter: &Meter) -> Option<Layer> {
    let (width, height) = ((area[2] - area[0]) as u32, (area[3] - area[1]) as u32);
    let held = meter.take(width as usize * height as usize)?;
    let mut out = Mask::new(width, height)?;
    let width = out.width() as usize;
    for (to, from) in out.data_mut().chunks_exact_mut(width).zip(rows(area, mask.width())) {
        to.copy_from_slice(&mask.data()[from]);
    }
    Some(Rc::new(Metered::new(out, Some(held))))
}

fn cross(a: Area, b: Area) -> Area {
    let (x, y) = (a[0].max(b[0]), a[1].max(b[1]));
    [x, y, a[2].min(b[2]).max(x), a[3].min(b[3]).max(y)]
}

fn is_empty(area: Area) -> bool {
    area[0] >= area[2] || area[1] >= area[3]
}

// 画素の範囲。ほとんど重なっていない端の画素は含めない
fn pixels(r: Rect) -> Area {
    let low = |v: f32| libm::floorf(v + 0.01) as i32;
    let high = |v: f32| libm::ceilf(v - 0.01) as i32;
    [low(r.left()), low(r.top()), high(r.right()), high(r.bottom())]
}

// 描くものの範囲。端の画素も含める
fn cover(r: Rect) -> Area {
    [
        libm::floorf(r.left()) as i32,
        libm::floorf(r.top()) as i32,
        libm::ceilf(r.right()) as i32,
        libm::ceilf(r.bottom()) as i32,
    ]
}

// 四角を動かしたものを囲む四角
fn bounds(ts: Transform, [x0, y0, x1, y1]: [f32; 4]) -> Option<Rect> {
    let mut points = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| Point::from_xy(x, y));
    ts.map_points(&mut points);
    let low = |f: fn(&Point) -> f32| points.iter().map(f).fold(f32::MAX, f32::min).clamp(-FAR, FAR);
    let high = |f: fn(&Point) -> f32| points.iter().map(f).fold(f32::MIN, f32::max).clamp(-FAR, FAR);
    Rect::from_ltrb(low(|p| p.x), low(|p| p.y), high(|p| p.x), high(|p| p.y))
}

// 動かして、遠すぎる点を寄せる
fn place(path: &Path, ts: Transform) -> Option<Path> {
    let b = path.bounds();
    let around = bounds(ts, [b.left(), b.top(), b.right(), b.bottom()])?;
    if [around.left(), around.top(), around.right(), around.bottom()].iter().all(|v| v.abs() < FAR) {
        return path.clone().transform(ts);
    }
    let mut out = PathBuilder::new();
    let near = |mut p: Point| {
        ts.map_point(&mut p);
        (p.x.clamp(-FAR, FAR), p.y.clamp(-FAR, FAR))
    };
    for segment in path.segments() {
        match segment {
            PathSegment::MoveTo(p) => {
                let p = near(p);
                out.move_to(p.0, p.1);
            }
            PathSegment::LineTo(p) => {
                let p = near(p);
                out.line_to(p.0, p.1);
            }
            PathSegment::QuadTo(a, p) => {
                let (a, p) = (near(a), near(p));
                out.quad_to(a.0, a.1, p.0, p.1);
            }
            PathSegment::CubicTo(a, b, p) => {
                let (a, b, p) = (near(a), near(b), near(p));
                out.cubic_to(a.0, a.1, b.0, b.1, p.0, p.1);
            }
            PathSegment::Close => out.close(),
        }
    }
    out.finish()
}

// 縦横の線だけの四角か
fn is_rect(path: &Path) -> bool {
    let points = path.points();
    let straight = |a: &Point, b: &Point| (a.x - b.x).abs() < 0.01 || (a.y - b.y).abs() < 0.01;
    let lines =
        path.segments().all(|s| matches!(s, PathSegment::MoveTo(_) | PathSegment::LineTo(_) | PathSegment::Close));
    let moves = path.segments().filter(|s| matches!(s, PathSegment::MoveTo(_))).count();
    lines
        && moves == 1
        && (points.len() == 4 || points.len() == 5 && points[4] == points[0])
        && (0..4).all(|i| straight(&points[i], &points[(i + 1) % 4]))
        && straight(&points[0], &points[1]) != (points[0] == points[1])
        && ((points[0].x - points[2].x).abs() >= 0.01 || (points[0].y - points[2].y).abs() < 0.01)
}

// 縦横だけの細い線（表の罫線など）を、画素の真ん中に揃える
fn crisp(path: &Path, ts: Transform) -> Option<Path> {
    let path = place(path, ts)?;
    if path.segments().any(|s| matches!(s, PathSegment::QuadTo(..) | PathSegment::CubicTo(..))) {
        return None;
    }
    let center = |v: f32| libm::floorf(v) + 0.5;
    let (mut out, mut from, mut start) = (PathBuilder::new(), Point::zero(), Point::zero());
    for segment in path.segments() {
        let to = match segment {
            PathSegment::MoveTo(p) => {
                (from, start) = (p, p);
                continue;
            }
            PathSegment::LineTo(p) => p,
            _ => start,
        };
        let (mut a, mut b) = (from, to);
        if (a.x - b.x).abs() < 0.01 {
            (a.x, b.x) = (center(a.x), center(b.x));
        } else if (a.y - b.y).abs() < 0.01 {
            (a.y, b.y) = (center(a.y), center(b.y));
        } else {
            return None;
        }
        out.move_to(a.x, a.y);
        out.line_to(b.x, b.y);
        from = to;
    }
    out.finish()
}

fn scale_of(ts: Transform) -> f32 {
    libm::sqrtf((ts.sx * ts.sy - ts.kx * ts.ky).abs())
}

fn matrix(file: &File, dict: &Dict) -> Transform {
    file.floats::<6>(dict, "Matrix").map_or(Transform::identity(), |m| {
        let m = m.map(|v| v as f32);
        Transform::from_row(m[0], m[1], m[2], m[3], m[4], m[5])
    })
}

/// 読んだフォント。次のページでも使う
pub struct Embedded {
    fonts: BTreeMap<u32, (Option<Rc<Font>>, bool)>, // 読めなければ None。真なら、今のページで使った
    meter: Meter,
}

impl Default for Embedded {
    fn default() -> Embedded {
        Embedded { fonts: BTreeMap::new(), meter: Meter::new(MAX_LIVE_FONTS) }
    }
}

impl Embedded {
    fn read(&mut self, file: &File, obj: &Obj) -> Option<Rc<Font>> {
        let number = if let Obj::Ref(n) = obj { Some(*n) } else { None };
        if let Some((font, used)) = number.and_then(|n| self.fonts.get_mut(&n)) {
            *used = true;
            return font.clone();
        }
        let obj = file.resolve(obj);
        let dict = obj.dict()?;
        let mut font = Font::read(file, dict, &self.meter);
        // 足りなければ、今のページで使っていないものを忘れて、読み直す
        if font.as_ref().is_none_or(|font| font.reduced) && self.fonts.values().any(|(_, used)| !used) {
            self.fonts.retain(|_, (_, used)| *used);
            drop(font);
            font = Font::read(file, dict, &self.meter);
        }
        let font = font.map(Rc::new);
        if let Some(n) = number {
            self.fonts.insert(n, (font.clone(), true));
        }
        font
    }

    // ページの終わりに、多すぎれば忘れる
    fn limit(&mut self) {
        self.fonts.retain(|_, (font, used)| {
            *used = false;
            font.as_ref().is_some_and(|font| !font.reduced)
        });
        if self.fonts.values().flat_map(|(font, _)| font).map(|font| font.size()).sum::<usize>() > MAX_FONTS {
            self.fonts.clear();
        }
    }
}

/// 読んだ画像。拡大したページをスクロールしたときや、次のページでも使う
#[derive(Default)]
pub struct Images(Vec<Kept>); // 後ろほど、最近使ったもの

struct Kept {
    key: Key,
    image: Rc<image::Loaded>,
    used: bool, // 今のページで使った
}

impl Images {
    /// ページを描き始める
    pub fn start(&mut self) {
        self.0.iter_mut().for_each(|kept| kept.used = false);
    }

    // part が入っているもの。なければ、同じ画像の別の部分や大きさは忘れて、読む場所を空ける
    fn get(&mut self, key: Key, part: image::Part) -> Option<Rc<image::Loaded>> {
        let inside = |[a, b, c, d]: image::Part| a <= part[0] && b <= part[1] && c >= part[2] && d >= part[3];
        let Some(at) = self.0.iter().rposition(|kept| kept.key == key && inside(kept.image.part)) else {
            self.0.retain(|kept| kept.key.0 != key.0 || kept.used && kept.key != key);
            return None;
        };
        let kept = self.0.remove(at);
        let image = kept.image.clone();
        self.0.push(Kept { used: true, ..kept });
        Some(image)
    }

    // 多すぎれば、今のページで使っていない古いもの、小さいもの（すぐ読める）の順に忘れる
    fn keep(&mut self, key: Key, image: Rc<image::Loaded>) {
        self.0.push(Kept { key, image, used: true });
        let size = |kept: &Kept| kept.image.pixmap.data().len();
        while self.0.iter().map(size).sum::<usize>() > MAX_IMAGES {
            let smallest = || (0..self.0.len()).min_by_key(|&i| size(&self.0[i]));
            let Some(at) = self.0.iter().position(|kept| !kept.used).or_else(smallest) else { break };
            self.0.remove(at);
        }
    }
}

pub struct Renderer<'a> {
    file: &'a File,
    out: Pixmap,
    base: Transform, // パターンの座標の元
    fonts: &'a mut font::Fonts,
    load: LoadFont,
    embedded: &'a mut Embedded,
    meter: Meter,
    patterns: BTreeMap<Key, Rc<Metered<Pixmap>>>,
    images: &'a mut Images,
    kept_size: usize,
    unicode: &'a dyn Fn() -> Table,
    hidden_groups: &'a BTreeSet<u32>,
    hidden: usize, // 見せない部分の入れ子
    depth: usize,
    steps: u32,
    missing: bool,   // 描けないものがあった
    pub rough: bool, // 粗くしか描けない画像があった
}

impl<'a> Renderer<'a> {
    pub fn new(
        file: &'a File,
        out: Pixmap,
        base: Transform,
        (fonts, embedded, images): (&'a mut font::Fonts, &'a mut Embedded, &'a mut Images),
        load: LoadFont,
        unicode: &'a dyn Fn() -> Table,
        hidden_groups: &'a BTreeSet<u32>,
    ) -> Renderer<'a> {
        Renderer {
            file,
            out,
            base,
            fonts,
            load,
            embedded,
            meter: Meter::new(MAX_LIVE),
            patterns: BTreeMap::new(),
            images,
            kept_size: 0,
            unicode,
            hidden_groups,
            hidden: 0,
            depth: 0,
            steps: MAX_STEPS,
            missing: false,
            rough: false,
        }
    }

    pub fn finish(self) -> Pixmap {
        self.embedded.limit();
        self.out
    }

    pub fn is_missing(&self) -> bool {
        self.missing || self.meter.refused() || self.file.is_spent()
    }

    // 覚えられずにやり直した手間を、命令の数から引く
    fn spend(&mut self, steps: usize) {
        self.steps = self.steps.saturating_sub(steps as u32);
        self.missing |= self.steps == 0;
    }

    fn mask(&mut self, state: &State, area: Area) -> Option<Layer> {
        let mask = state.mask(area, self.size(), &self.meter);
        if let Some(made) = mask.as_ref().filter(|mask| !mask.is_counted()) {
            self.spend(made.data().len() / 4096);
        }
        mask
    }

    // 描画の命令。捨てるまで、使っている分を数える
    fn contents<'s>(&mut self, stream: &'s Stream) -> Option<(Cow<'s, [u8]>, Option<Held>)>
    where
        'a: 's,
    {
        let most = self.meter.left().min(MAX_OUT);
        let data = self.file.unpack(stream).most(most);
        if most < MAX_OUT && data.len() == most {
            self.meter.refuse();
            self.spend(most / 256);
            return None;
        }
        let held = if let Cow::Owned(data) = &data { Some(self.meter.take(data.len())?) } else { None };
        Some((data, held))
    }

    // 別に書かれた Resources。なければ above
    fn resources(&self, dict: &Dict, above: &Rc<Dict>) -> Option<Metered<Rc<Dict>>> {
        let Some(own) = self.file.dict(dict, "Resources") else { return Some(Metered::new(above.clone(), None)) };
        let held = self.meter.take(own.size())?;
        Some(Metered::new(own, Some(held)))
    }

    fn size(&self) -> (u32, u32) {
        (self.out.width(), self.out.height())
    }

    pub fn page(&mut self, data: &[u8], resources: &Rc<Dict>) {
        let state = State::new(self.base, self.size());
        let Some(_held) = self.meter.take(data.len()) else { return };
        self.run(data, resources, state);
    }

    /// 注釈の見た目
    pub fn annotation(&mut self, dict: &Dict) {
        let file = self.file;
        let flags = file.int(dict, "F").unwrap_or(0);
        let kind = file.name(dict, "Subtype");
        if flags & (2 | 32) != 0 || kind.as_deref() == Some(b"Popup") || !self.visible(dict.raw("OC")) {
            return;
        }
        let Some(looks) = file.dict(dict, "AP") else { return };
        let stream = match file.get(&looks, "N") {
            Obj::Stream(stream) => stream,
            Obj::Dict(states) => {
                let Some(state) = file.name(dict, "AS") else { return };
                let Some(stream) = core::str::from_utf8(&state).ok().and_then(|s| file.stream(&states, s)) else {
                    return;
                };
                stream
            }
            _ => return,
        };
        let small = |v: f64| v as f32;
        let (Some(rect), Some(bbox)) = (file.floats::<4>(dict, "Rect"), file.floats::<4>(&stream.dict, "BBox")) else {
            return;
        };
        let (rect, bbox) = (rect.map(small), bbox.map(small));
        let Some(from) = bounds(matrix(file, &stream.dict), bbox) else { return };
        let (x, y) = (rect[0].min(rect[2]), rect[1].min(rect[3]));
        let (w, h) = ((rect[2] - rect[0]).abs(), (rect[3] - rect[1]).abs());
        let part = |to: f32, from: f32| if from > 0.0 { to / from } else { 1.0 };
        let fit = Transform::from_translate(x, y)
            .pre_scale(part(w, from.width()), part(h, from.height()))
            .pre_translate(-from.left(), -from.top());
        let state = State::new(self.base.pre_concat(fit), self.size());
        self.form(&stream, &Rc::default(), &state);
    }

    // 見せる設定の部分か（/OC の値）
    fn visible(&self, group: Option<&Obj>) -> bool {
        let Some(group) = group else { return true };
        let hidden = |obj: &Obj| matches!(obj, Obj::Ref(n) if self.hidden_groups.contains(n));
        if hidden(group) {
            return false;
        }
        let resolved = self.file.resolve(group);
        let Some(dict) = resolved.dict() else { return true };
        let Some(raw) = dict.raw("OCGs") else { return true };
        let all: Vec<Obj> = match (raw, self.file.resolve(raw)) {
            (_, Obj::Arr(list)) => list.to_vec(),
            (raw, _) => [raw.clone()].to_vec(),
        };
        if all.is_empty() {
            return true;
        }
        match self.file.name(dict, "P").as_deref() {
            Some(b"AllOn") => !all.iter().any(hidden),
            Some(b"AnyOff") => all.iter().any(hidden),
            Some(b"AllOff") => all.iter().all(hidden),
            _ => !all.iter().all(hidden),
        }
    }

    fn run(&mut self, data: &[u8], resources: &Rc<Dict>, state: State) {
        let mut machine = Machine {
            state,
            stack: Vec::new(),
            path: PathBuilder::new(),
            at: (0.0, 0.0),
            clip: None,
            text: Transform::identity(),
            line: Transform::identity(),
            text_clip: PathBuilder::new(),
            marks: Vec::new(),
            resources: resources.clone(),
        };
        let hidden = self.hidden;
        let mut lexer = Lexer::new(data, 0);
        let mut args: Vec<Obj> = Vec::new();
        while let Some(token) = lexer.next() {
            match token {
                Token::Obj(obj) => {
                    if args.len() < 64 {
                        args.push(obj);
                    }
                }
                Token::Word(b"BI") => {
                    if let Some(stream) = inline_image(self.file, &mut lexer, resources) {
                        self.image(&Rc::new(stream), &machine.state, resources);
                    }
                    args.clear();
                    lexer.refill();
                }
                Token::Word(word) => {
                    self.steps = self.steps.saturating_sub(1);
                    if self.steps == 0 {
                        self.missing = true;
                        break;
                    }
                    self.operator(&mut machine, word, &args);
                    args.clear();
                    lexer.refill();
                }
            }
        }
        self.missing |= lexer.is_full();
        self.hidden = hidden;
    }

    fn operator(&mut self, m: &mut Machine, word: &[u8], args: &[Obj]) {
        let file = self.file;
        let n = |i: usize| args.get(i).and_then(Obj::num).unwrap_or(0.0) as f32;
        let all = args.len();
        match word {
            // 状態
            b"q" => {
                if m.stack.len() < MAX_STATES {
                    m.stack.push(m.state.clone());
                }
            }
            b"Q" => {
                if let Some(state) = m.stack.pop() {
                    m.state = state;
                }
            }
            b"cm" if all >= 6 => {
                m.state.ctm = m.state.ctm.pre_concat(Transform::from_row(n(0), n(1), n(2), n(3), n(4), n(5)))
            }
            b"w" => m.state.width = n(0).abs(),
            b"J" => m.state.cap = cap(n(0)),
            b"j" => m.state.join = join(n(0)),
            b"M" => m.state.miter = n(0),
            b"d" => m.state.dash = dash(args.first(), n(1)),
            b"gs" => {
                let Some(dict) = self.resource(m, "ExtGState", args).and_then(|o| o.dict().cloned()) else { return };
                self.extended(m, &dict);
            }
            // 経路
            b"m" | b"l" | b"c" | b"v" | b"y" | b"h" | b"re" if m.path.len() >= MAX_PATH => self.missing = true,
            b"m" => m.move_to(n(0), n(1)),
            b"l" => m.line_to(n(0), n(1)),
            b"c" => m.curve_to([n(0), n(1), n(2), n(3), n(4), n(5)]),
            b"v" => m.curve_to([m.at.0, m.at.1, n(0), n(1), n(2), n(3)]),
            b"y" => m.curve_to([n(0), n(1), n(2), n(3), n(2), n(3)]),
            b"h" => m.path.close(),
            b"re" => {
                let (x, y, w, h) = (n(0), n(1), n(2), n(3));
                m.move_to(x, y);
                m.line_to(x + w, y);
                m.line_to(x + w, y + h);
                m.line_to(x, y + h);
                m.path.close();
                m.at = (x, y);
            }
            b"W" => m.clip = Some(FillRule::Winding),
            b"W*" => m.clip = Some(FillRule::EvenOdd),
            b"n" => self.paint(m, None, false),
            b"S" => self.paint(m, None, true),
            b"s" => {
                m.path.close();
                self.paint(m, None, true);
            }
            b"f" | b"F" => self.paint(m, Some(FillRule::Winding), false),
            b"f*" => self.paint(m, Some(FillRule::EvenOdd), false),
            b"B" => self.paint(m, Some(FillRule::Winding), true),
            b"B*" => self.paint(m, Some(FillRule::EvenOdd), true),
            b"b" => {
                m.path.close();
                self.paint(m, Some(FillRule::Winding), true);
            }
            b"b*" => {
                m.path.close();
                self.paint(m, Some(FillRule::EvenOdd), true);
            }
            // 色
            _ if m.state.locked
                && matches!(
                    word,
                    b"g" | b"G" | b"rg" | b"RG" | b"k" | b"K" | b"cs" | b"CS" | b"sc" | b"SC" | b"scn" | b"SCN"
                ) => {}
            b"g" => m.color(0, Space::Gray, args),
            b"G" => m.color(1, Space::Gray, args),
            b"rg" => m.color(0, Space::Rgb, args),
            b"RG" => m.color(1, Space::Rgb, args),
            b"k" => m.color(0, Space::Cmyk, args),
            b"K" => m.color(1, Space::Cmyk, args),
            b"cs" | b"CS" => {
                let which = usize::from(word == b"CS");
                let Some(space) = args.first().and_then(|v| Space::read(file, v, Some(&m.resources))) else { return };
                let Some(held) = self.meter.take(space.size()) else { return };
                m.state.inks[which] = ink(&space, &space.initial());
                m.state.spaces[which] = Rc::new(Metered::new(space, Some(held)));
            }
            b"sc" | b"scn" | b"SC" | b"SCN" => {
                let which = usize::from(word[0] == b'S');
                let space = m.state.spaces[which].clone();
                let values: Vec<f32> = args.iter().filter_map(Obj::num).map(|v| v as f32).collect();
                m.state.inks[which] = if let Space::Pattern(base) = &***space {
                    let pattern = self.resource(m, "Pattern", &args[all.saturating_sub(1)..]);
                    let pattern = pattern.filter(|p| p.dict().is_some());
                    let color = base.as_ref().map_or([0; 3], |b| b.rgb(&values));
                    let held = pattern.as_ref().and_then(|p| self.meter.take(p.size()));
                    let kept = pattern.filter(|_| held.is_some()).map(|p| Rc::new(Metered::new(p, held)));
                    kept.map_or(Ink::None, |p| Ink::Pattern(p, color))
                } else {
                    ink(&space, &values)
                };
            }
            b"sh" => {
                let shading =
                    self.resource(m, "Shading", args).and_then(|o| Shading::read(file, &o, Some(&m.resources)));
                let Some(shading) = shading else {
                    self.missing = true;
                    return;
                };
                let area = m.state.clip;
                if self.hidden > 0 || is_empty(area) {
                    return;
                }
                if let Some(layer) = shading.layer(m.state.ctm, area, false) {
                    self.lay(&layer, (area[0], area[1]), area, &m.state);
                }
            }
            // 字
            b"BT" => (m.text, m.line) = (Transform::identity(), Transform::identity()),
            b"ET" => {
                let clip = core::mem::replace(&mut m.text_clip, PathBuilder::new());
                if let Some(path) = clip.finish() {
                    self.clip(&mut m.state, &path, FillRule::Winding);
                }
            }
            b"Tc" => m.state.letter = n(0),
            b"Tw" => m.state.word = n(0),
            b"Tz" => m.state.stretch = n(0) / 100.0,
            b"TL" => m.state.leading = n(0),
            b"Ts" => m.state.rise = n(0),
            b"Tr" => m.state.mode = n(0) as i64,
            b"Tf" => {
                m.state.size = n(1);
                m.state.font = self.font(m, args);
            }
            b"Td" => m.next_line(n(0), n(1)),
            b"TD" => {
                m.state.leading = -n(1);
                m.next_line(n(0), n(1));
            }
            b"T*" => m.next_line(0.0, -m.state.leading),
            b"Tm" if all >= 6 => {
                m.line = Transform::from_row(n(0), n(1), n(2), n(3), n(4), n(5));
                m.text = m.line;
            }
            b"Tj" => self.show(m, args.first()),
            b"'" => {
                m.next_line(0.0, -m.state.leading);
                self.show(m, args.first());
            }
            b"\"" => {
                (m.state.word, m.state.letter) = (n(0), n(1));
                m.next_line(0.0, -m.state.leading);
                self.show(m, args.get(2));
            }
            b"TJ" => {
                let Some(Obj::Arr(items)) = args.first() else { return };
                for item in items.iter() {
                    match item.num() {
                        Some(v) => {
                            let back = -(v as f32) / 1000.0 * m.state.size;
                            let vertical = m.state.font.as_ref().is_some_and(|f| f.vertical());
                            let (x, y) = if vertical { (0.0, back) } else { (back * m.state.stretch, 0.0) };
                            m.text = m.text.pre_translate(x, y);
                        }
                        None => self.show(m, Some(item)),
                    }
                }
            }
            // Type 3 の、色のない字
            b"d1" => m.state.locked = true,
            // ほかの部品
            b"Do" => {
                let Some(Obj::Stream(stream)) = self.resource(m, "XObject", args) else { return };
                if !self.visible(stream.dict.raw("OC")) {
                    return;
                }
                match file.name(&stream.dict, "Subtype").as_deref() {
                    Some(b"Image") => self.image(&stream, &m.state, &m.resources.clone()),
                    Some(b"Form") => self.form(&stream, &m.resources.clone(), &m.state),
                    _ => {}
                }
            }
            b"BMC" => m.marks.push(false),
            b"BDC" => {
                let mut hide = false;
                if args.first().and_then(Obj::name) == Some(b"OC") {
                    let name = args.get(1).and_then(Obj::name).and_then(|name| core::str::from_utf8(name).ok());
                    let list = file.dict(&m.resources, "Properties");
                    hide = !self.visible(list.as_ref().zip(name).and_then(|(list, name)| list.raw(name)));
                }
                m.marks.push(hide);
                self.hidden += usize::from(hide);
            }
            b"EMC" => {
                if m.marks.pop() == Some(true) {
                    self.hidden -= 1;
                }
            }
            _ => {}
        }
    }

    fn resource(&self, m: &Machine, kind: &str, args: &[Obj]) -> Option<Obj> {
        let name = core::str::from_utf8(args.first()?.name()?).ok()?;
        let list = self.file.dict(&m.resources, kind)?;
        Some(self.file.resolve(list.raw(name)?))
    }

    fn font(&mut self, m: &Machine, args: &[Obj]) -> Option<Rc<Font>> {
        let name = core::str::from_utf8(args.first()?.name()?).ok()?;
        let list = self.file.dict(&m.resources, "Font")?;
        self.read_font(list.raw(name)?)
    }

    fn read_font(&mut self, obj: &Obj) -> Option<Rc<Font>> {
        let font = self.embedded.read(self.file, obj);
        // 代わりのフォントでは、描けない字があるかもしれない
        self.missing |= font.as_ref().is_none_or(|font| font.reduced);
        font
    }

    // gs の辞書
    fn extended(&mut self, m: &mut Machine, dict: &Rc<Dict>) {
        let file = self.file;
        for (key, value) in &dict.0 {
            let value = file.resolve(value);
            let number = value.num().map(|v| v as f32);
            match (&key[..], number) {
                (b"LW", Some(v)) => m.state.width = v.abs(),
                (b"LC", Some(v)) => m.state.cap = cap(v),
                (b"LJ", Some(v)) => m.state.join = join(v),
                (b"ML", Some(v)) => m.state.miter = v,
                (b"ca", Some(v)) => m.state.alphas[0] = v.clamp(0.0, 1.0),
                (b"CA", Some(v)) => m.state.alphas[1] = v.clamp(0.0, 1.0),
                (b"D", _) => {
                    if let Some(items) = file.items(&value) {
                        m.state.dash = dash(items.first(), items.get(1).and_then(Obj::num).unwrap_or(0.0) as f32);
                    }
                }
                (b"Font", _) => {
                    if let Obj::Arr(items) = &value
                        && let [font, size] = &items[..]
                    {
                        m.state.font = self.read_font(font);
                        m.state.size = file.resolve(size).num().unwrap_or(1.0) as f32;
                    }
                }
                (b"BM", _) => {
                    let names = file.items(&value).unwrap_or_else(|| [value.clone()].to_vec());
                    m.state.blend = names.iter().filter_map(Obj::name).find_map(blend).unwrap_or(BlendMode::SourceOver);
                }
                (b"SMask", _) => {
                    m.state.soft = value.dict().and_then(|dict| self.soft_mask(dict, &m.state, &m.resources.clone()));
                    m.state.joined.take();
                }
                _ => {}
            }
        }
    }

    // 別の画面に描いて、それを返す
    fn aside(&mut self, out: Pixmap, draw: impl FnOnce(&mut Self)) -> Pixmap {
        let kept = core::mem::replace(&mut self.out, out);
        draw(self);
        core::mem::replace(&mut self.out, kept)
    }

    fn soft_mask(&mut self, dict: &Dict, state: &State, resources: &Rc<Dict>) -> Option<Layer> {
        let file = self.file;
        let stream = file.stream(dict, "G")?;
        let area = state.clip; // 後で切り抜きが広がることはない
        if self.depth >= MAX_DEPTH || is_empty(area) {
            return None;
        }
        let light = file.name(dict, "S").as_deref() == Some(b"Luminosity");
        let (width, height) = self.size();
        let held = self.meter.take(width as usize * height as usize)?;
        let mut out = Pixmap::new((area[2] - area[0]) as u32, (area[3] - area[1]) as u32)?;
        let _drawing = self.meter.take(out.data().len())?;
        if light {
            let group = file.dict(&stream.dict, "Group");
            let space = group.and_then(|g| Space::read(file, g.raw("CS")?, Some(resources)));
            let back = file.numbers(dict, "BC").zip(space);
            let [r, g, b] = back.map_or([0; 3], |(v, s)| s.rgb(&v.iter().map(|&v| v as f32).collect::<Vec<_>>()));
            out.fill(Color::from_rgba8(r, g, b, 255));
        }
        let inner = State::new(shift(state.ctm, area), (out.width(), out.height()));
        let drawn = self.aside(out, |r| r.form(&stream, resources, &inner));
        let mut part = Mask::from_pixmap(drawn.as_ref(), if light { MaskType::Luminance } else { MaskType::Alpha });
        if let Some(function) = dict.raw("TR").and_then(|f| Function::read(file, f)) {
            let table: Vec<u8> = (0..=255u8)
                .map(|v| {
                    (function.call(&[f32::from(v) / 255.0]).first().copied().unwrap_or(0.0).clamp(0.0, 1.0) * 255.0)
                        as u8
                })
                .collect();
            part.data_mut().iter_mut().for_each(|v| *v = table[usize::from(*v)]);
        }
        let mut mask = Mask::new(width, height)?;
        for (row, from) in rows(area, width).zip(part.data().chunks_exact(part.width() as usize)) {
            mask.data_mut()[row].copy_from_slice(from);
        }
        Some(Rc::new(Metered::new(mask, Some(held))))
    }

    fn form(&mut self, stream: &Rc<Stream>, resources: &Rc<Dict>, state: &State) {
        if self.depth >= MAX_DEPTH || self.hidden > 0 {
            return;
        }
        let file = self.file;
        let dict = &stream.dict;
        let mut inner = state.clone();
        inner.ctm = state.ctm.pre_concat(matrix(file, dict));
        if let Some(bbox) = file.floats::<4>(dict, "BBox") {
            let [x0, y0, x1, y1] = bbox.map(|v| v as f32);
            let path = Rect::from_ltrb(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)).map(PathBuilder::from_rect);
            let Some(path) = path.and_then(|p| place(&p, inner.ctm)) else { return };
            self.clip(&mut inner, &path, FillRule::Winding);
        }
        if is_empty(inner.clip) {
            return;
        }
        let Some(resources) = self.resources(dict, resources) else { return };
        let Some((decoded, _held)) = self.contents(stream) else { return };
        let base = self.base;
        self.depth += 1;
        let plain = state.alphas[0] == 1.0 && state.blend == BlendMode::SourceOver && state.soft.is_none();
        let group = file.dict(dict, "Group").is_some_and(|g| file.name(&g, "S").as_deref() == Some(b"Transparency"));
        let clip = inner.clip;
        let (width, height) = ((clip[2] - clip[0]) as u32, (clip[3] - clip[1]) as u32);
        // メモリが足りなければ、まとめずに描く
        let held = if group && !plain { self.meter.take(width as usize * height as usize * 4) } else { None };
        if let Some(layer) = held.as_ref().and_then(|_| Pixmap::new(width, height)) {
            // まとめて描いてから、透明度などを 1 度だけ掛ける
            let inner = inner.moved(clip, &self.meter);
            self.base = inner.ctm;
            let drawn = self.aside(layer, |r| r.run(&decoded, &resources, inner));
            let mut outer = state.clone();
            outer.mask = None;
            outer.narrow(clip);
            self.lay(&drawn, (clip[0], clip[1]), clip, &outer);
        } else {
            self.base = inner.ctm;
            self.run(&decoded, &resources, inner);
        }
        self.depth -= 1;
        self.base = base;
    }

    // 画面と同じ向きの絵を、at に重ねる
    fn lay(&mut self, layer: &Pixmap, at: (i32, i32), area: Area, state: &State) {
        let mask = self.mask(state, area);
        let paint = PixmapPaint { opacity: state.alphas[0], blend_mode: state.blend, quality: FilterQuality::Nearest };
        self.out.draw_pixmap(at.0, at.1, layer.as_ref(), &paint, Transform::identity(), plain(&mask));
    }

    // 画面の座標の経路で切り抜く
    fn clip(&mut self, state: &mut State, path: &Path, rule: FillRule) {
        state.narrow(pixels(path.bounds()));
        if is_rect(path) || is_empty(state.clip) {
            return;
        }
        let (width, height) = self.size();
        // メモリが足りなければ、経路を囲む四角で切り抜く
        let Some(held) = self.meter.take(width as usize * height as usize) else { return };
        let Some(mut mask) = Mask::new(width, height) else { return };
        mask.fill_path(path, rule, true, Transform::identity());
        if let Some(old) = &state.mask {
            for row in rows(state.clip, old.width()) {
                multiply(&mut mask.data_mut()[row.clone()], &old.data()[row]);
            }
        }
        state.mask = Some(Rc::new(Metered::new(mask, Some(held))));
    }

    // 経路を塗り、線を引き、切り抜きに使う
    fn paint(&mut self, m: &mut Machine, fill: Option<FillRule>, stroke: bool) {
        let path = core::mem::replace(&mut m.path, PathBuilder::new()).finish();
        let clip = m.clip.take();
        let Some(path) = path else {
            if clip.is_some() {
                m.state.narrow([0; 4]);
            }
            return;
        };
        if let Some(rule) = fill
            && let Some(placed) = place(&path, m.state.ctm)
        {
            // 1 画素より細い四角（表の罫線など）は、1 画素の線にする
            let b = placed.bounds();
            let thin = if is_rect(&placed) && (b.width() < 1.0 || b.height() < 1.0) {
                let side = |low: f32, size: f32| {
                    if size < 1.0 { (libm::floorf(low + size / 2.0), 1.0) } else { (low, size) }
                };
                let ((x, w), (y, h)) = (side(b.left(), b.width()), side(b.top(), b.height()));
                Rect::from_xywh(x, y, w, h).map(PathBuilder::from_rect)
            } else {
                None
            };
            self.fill(&thin.unwrap_or(placed), rule, 0, &m.state);
        }
        if stroke {
            self.stroke(&path, &m.state);
        }
        if let Some(rule) = clip
            && let Some(placed) = place(&path, m.state.ctm)
        {
            self.clip(&mut m.state, &placed, rule);
        }
    }

    fn stroke(&mut self, path: &Path, state: &State) {
        let scale = scale_of(state.ctm);
        if scale <= 0.0 || !scale.is_finite() {
            return;
        }
        // 1 画素より細くはしない
        let width = state.width.max(1.0 / scale);
        // 画面の外の長い線を点線にしないように、先に寄せる
        let near = state.ctm.invert().and_then(|inverse| place(path, state.ctm)?.transform(inverse));
        let Some(path) = near else { return };
        let resolution = PathStroker::compute_resolution_scale(&state.ctm);
        let (list, phase) = &state.dash;
        let dotted = list.iter().sum::<f32>() * scale > 0.5;
        let many = dotted && dashes(&path, list) > MAX_DASHES;
        self.missing |= many;
        let dashed = if dotted && !many {
            StrokeDash::new(list.clone(), *phase).and_then(|dash| path.dash(&dash, resolution))
        } else {
            None
        };
        if width * scale < 1.5
            && let Some(line) = crisp(dashed.as_ref().unwrap_or(&path), state.ctm)
        {
            let stroke = Stroke { width: 1.0, line_cap: state.cap, ..Stroke::default() };
            for outline in pieces(line).iter().filter_map(|piece| piece.stroke(&stroke, 1.0)) {
                self.fill(&outline, FillRule::Winding, 1, state);
            }
            return;
        }
        let stroke =
            Stroke { width, miter_limit: state.miter.max(1.0), line_cap: state.cap, line_join: state.join, dash: None };
        for piece in pieces(dashed.unwrap_or(path)) {
            if let Some(outline) = piece.stroke(&stroke, resolution).and_then(|p| place(&p, state.ctm)) {
                self.fill(&outline, FillRule::Winding, 1, state);
            }
        }
    }

    // 画面の座標の経路を塗る。which は 0 が塗りの色、1 が線の色
    fn fill(&mut self, path: &Path, rule: FillRule, which: usize, state: &State) {
        let area = cover(path.bounds());
        let seen = cross(cross(area, state.clip), [0, 0, self.out.width() as i32, self.out.height() as i32]);
        if self.hidden > 0 || is_empty(seen) {
            return;
        }
        let mut paint = Paint { blend_mode: state.blend, anti_alias: true, ..Paint::default() };
        let alpha = state.alphas[which];
        let (layer, ts, spread);
        match &state.inks[which] {
            Ink::None => return,
            Ink::Color([r, g, b]) => {
                paint.set_color(
                    Color::from_rgba(f32::from(*r) / 255.0, f32::from(*g) / 255.0, f32::from(*b) / 255.0, alpha)
                        .unwrap(),
                );
            }
            Ink::Pattern(pattern, color) => {
                let Some(made) = self.pattern(pattern, *color, seen) else { return };
                (layer, ts, spread) = made;
                paint.shader = Pattern::new((*layer).as_ref(), spread, FilterQuality::Bilinear, alpha, ts);
            }
        }
        let mask = self.mask(state, area);
        self.out.fill_path(path, &paint, rule, Transform::identity(), plain(&mask));
    }

    // パターンの絵と、それを画面に置く変換
    fn pattern(&mut self, obj: &Obj, color: Rgb, area: Area) -> Option<(Rc<Metered<Pixmap>>, Transform, SpreadMode)> {
        let file = self.file;
        let dict = obj.dict()?.clone();
        let ts = self.base.pre_concat(matrix(file, &dict));
        if file.int(&dict, "PatternType") == Some(2) {
            let Some(shading) = Shading::read(file, &file.get(&dict, "Shading"), None) else {
                self.missing = true;
                return None;
            };
            let layer = shading.layer(ts, area, true)?;
            let layer = Rc::new(Metered::new(layer, None));
            return Some((layer, Transform::from_translate(area[0] as f32, area[1] as f32), SpreadMode::Pad));
        }
        let Obj::Stream(stream) = obj else { return None };
        if self.depth >= MAX_DEPTH {
            return None;
        }
        let [x0, y0, x1, y1] = file.floats::<4>(&dict, "BBox")?.map(|v| v as f32);
        let step =
            |key, side: f32| file.num(&dict, key).map(|v| (v as f32).abs()).filter(|&v| v > 0.0).unwrap_or(side.abs());
        let (dx, dy) = (step("XStep", x1 - x0), step("YStep", y1 - y0));
        if !(dx > 0.0 && dy > 0.0) {
            return None;
        }
        let (sx, sy) = ts.get_scale();
        let width = libm::ceilf(dx * sx - 0.01).clamp(1.0, MAX_CELL);
        let height = libm::ceilf(dy * sy - 0.01).clamp(1.0, MAX_CELL);
        let cell = Transform::from_scale(width / dx, height / dy).pre_translate(-x0.min(x1), -y0.min(y1));
        let place_cell = ts.pre_concat(cell.invert()?);
        let uncolored = file.int(&dict, "PaintType") == Some(2);
        let key = (stream.start, width as u32, height as u32, if uncolored { color } else { [0; 3] });
        if let Some(drawn) = self.patterns.get(&key) {
            return Some((drawn.clone(), place_cell, SpreadMode::Repeat));
        }
        let size = width as usize * height as usize * 4;
        if size > self.meter.left() {
            self.forget_patterns();
        }
        let held = self.meter.take(size)?;
        let out = Pixmap::new(width as u32, height as u32)?;
        let resources = self.resources(&dict, &Rc::default())?;
        let (decoded, _held) = self.contents(stream)?;
        // 1 つの中身が隣にはみ出す分も描く
        let around = |size: f32, step: f32| (libm::ceilf(size.abs() / step - 0.01) as i32 - 1).clamp(0, 3);
        let (nx, ny) = (around(x1 - x0, dx), around(y1 - y0, dy));
        let base = self.base;
        self.depth += 1;
        let drawn = self.aside(out, |r| {
            for i in -nx..=0 {
                for j in -ny..=0 {
                    let ctm = cell.pre_translate(i as f32 * dx, j as f32 * dy);
                    let mut state = State::new(ctm, r.size());
                    state.inks = [Ink::Color(color), Ink::Color(color)];
                    state.locked = uncolored;
                    if let Some(path) = Rect::from_ltrb(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1))
                        && let Some(path) = place(&PathBuilder::from_rect(path), ctm)
                    {
                        r.clip(&mut state, &path, FillRule::Winding);
                    }
                    r.base = ctm;
                    r.run(&decoded, &resources, state);
                }
            }
        });
        self.depth -= 1;
        self.base = base;
        let drawn = Rc::new(Metered::new(drawn, Some(held)));
        self.make_room(&drawn);
        self.patterns.insert(key, drawn.clone());
        Some((drawn, place_cell, SpreadMode::Repeat))
    }

    // 覚える前に、多すぎれば前のものを忘れる
    fn make_room(&mut self, pixmap: &Pixmap) {
        self.kept_size += pixmap.data().len();
        if self.kept_size > MAX_KEPT {
            self.forget_patterns();
            self.kept_size = pixmap.data().len();
        }
    }

    fn forget_patterns(&mut self) {
        self.patterns.clear();
        self.kept_size = 0;
    }

    fn image(&mut self, stream: &Rc<Stream>, state: &State, resources: &Rc<Dict>) {
        let Some(rect) = bounds(state.ctm, [0.0, 0.0, 1.0, 1.0]) else { return };
        let mut area = pixels(rect);
        (area[2], area[3]) = (area[2].max(area[0] + 1), area[3].max(area[1] + 1));
        if self.hidden > 0 || is_empty(cross(area, state.clip)) {
            return;
        }
        let stencil = image::is_stencil(self.file, stream);
        // パターンで塗る型抜きは、パターンを型で切り抜く
        let color = match &state.inks[0] {
            _ if !stencil => [0; 3],
            Ink::Color(color) => *color,
            Ink::Pattern(..) => [0; 3],
            Ink::None => return,
        };
        let size = state.ctm.get_scale();
        // 大きな画像は、見える部分だけを読む
        let seen = cross(area, state.clip);
        let part =
            if size.0 * size.1 > MAX_IMAGE && seen != area { part_in(state.ctm, seen) } else { [0.0, 0.0, 1.0, 1.0] };
        let key = (stream.start, size.0 as u32, size.1 as u32, color);
        let kept = if stream.inline.is_none() { self.images.get(key, part) } else { None };
        let image = match kept {
            Some(image) => image,
            None => {
                let Ok(image) = image::load(self.file, stream, Some(resources), size, part, color) else {
                    self.missing = true;
                    return;
                };
                let image = Rc::new(image);
                if stream.inline.is_none() {
                    self.images.keep(key, image.clone());
                }
                image
            }
        };
        self.rough |= image.rough;
        let pixmap = &image.pixmap;
        let ctm = state.ctm;
        let (w, h) = (pixmap.width() as f32, pixmap.height() as f32);
        let upright = ctm.kx.abs() < 0.01 && ctm.ky.abs() < 0.01;
        let unit = if upright {
            // 並べた画像の間に隙間ができないように、画素に揃える
            let side =
                |scale: f32, low: i32, high: i32| if scale > 0.0 { (low, high - low) } else { (high, low - high) };
            let ((x, w), (y, h)) = (side(ctm.sx, area[0], area[2]), side(ctm.sy, area[1], area[3]));
            Transform::from_row(w as f32, 0.0, 0.0, h as f32, x as f32, y as f32)
        } else {
            ctm
        };
        let [x0, y0, x1, y1] = image.part;
        let ts = unit.pre_concat(Transform::from_row((x1 - x0) / w, 0.0, 0.0, (y0 - y1) / h, x0, 1.0 - y0));
        if let (true, Ink::Pattern(pattern, base)) = (stencil, &state.inks[0]) {
            let seen = cross(area, state.clip);
            let Some((layer, pattern_ts, spread)) = self.pattern(pattern, *base, seen) else { return };
            let Some(mut out) = Pixmap::new((seen[2] - seen[0]) as u32, (seen[3] - seen[1]) as u32) else { return };
            draw(&mut out, (*pixmap).as_ref(), shift(ts, seen), 1.0, BlendMode::SourceOver, None);
            let mut paint = Paint { blend_mode: BlendMode::SourceIn, ..Paint::default() };
            let pattern_ts = shift(pattern_ts, seen);
            paint.shader = Pattern::new((*layer).as_ref(), spread, FilterQuality::Bilinear, 1.0, pattern_ts);
            let all = Rect::from_xywh(0.0, 0.0, out.width() as f32, out.height() as f32).unwrap();
            out.fill_rect(all, &paint, Transform::identity(), None);
            self.lay(&out, (seen[0], seen[1]), seen, state);
            return;
        }
        let mask = self.mask(state, area);
        draw(&mut self.out, (*pixmap).as_ref(), ts, state.alphas[0], state.blend, plain(&mask));
    }

    fn show(&mut self, m: &mut Machine, text: Option<&Obj>) {
        let (Some(text), Some(font)) = (text.and_then(Obj::str), m.state.font.clone()) else { return };
        let mut rest = text;
        while let Some((char, next)) = font.next(rest, self.unicode) {
            rest = next;
            self.spend(font.take_remade() as usize);
            if self.steps == 0 {
                break;
            }
            let state = &m.state;
            let size = Transform::from_row(state.size * state.stretch, 0.0, 0.0, state.size, 0.0, state.rise);
            let em = m.text.pre_concat(size).pre_translate(-char.origin.0, -char.origin.1);
            let width = char.width.unwrap_or_else(|| self.natural(&char.glyph, &font));
            match &char.glyph {
                Glyph::None => {}
                Glyph::Path(path) => {
                    let device = state.ctm.pre_concat(em);
                    if matches!(state.mode, 0 | 2 | 4 | 6)
                        && let Some(path) = place(path, device)
                    {
                        self.fill(&path, FillRule::Winding, 0, state);
                    }
                    if matches!(state.mode, 1 | 2 | 5 | 6)
                        && let Some(path) = (**path).clone().transform(em)
                    {
                        self.stroke(&path, state);
                    }
                    if state.mode >= 4
                        && let Some(path) = place(path, device)
                    {
                        if m.text_clip.len() + path.len() <= MAX_PATH {
                            m.text_clip.push_path(&path);
                        } else {
                            self.missing = true;
                        }
                    }
                }
                Glyph::Text(c) => {
                    if !matches!(state.mode, 3 | 7) {
                        let mut em = state.ctm.pre_concat(em);
                        if font.vertical() {
                            em = em.pre_concat(upright(*c));
                        }
                        let width = if font.vertical() { None } else { char.width };
                        self.letter(*c, font.style, em, width, state);
                    }
                }
                Glyph::Proc(stream) => {
                    if self.depth < MAX_DEPTH
                        && state.mode != 3
                        && let Some((decoded, _held)) = self.contents(stream)
                    {
                        let mut inner = state.clone();
                        inner.ctm = state.ctm.pre_concat(em).pre_concat(font.matrix);
                        let resources = font.resources.clone().unwrap_or_else(|| m.resources.clone());
                        self.depth += 1;
                        self.run(&decoded, &resources, inner);
                        self.depth -= 1;
                    }
                }
            }
            let state = &m.state;
            let extra = state.letter + if char.space { state.word } else { 0.0 };
            let advance = width * state.size + extra;
            let (x, y) = if font.vertical() { (0.0, advance) } else { (advance * state.stretch, 0.0) };
            m.text = m.text.pre_translate(x, y);
        }
    }

    // 幅が書かれていないときの、字の幅
    fn natural(&mut self, glyph: &Glyph, font: &Font) -> f32 {
        match glyph {
            Glyph::Text(c) => self.builtin(font.style, 100).map_or(0.5, |f| self.fonts.advance(f, *c) as f32 / 6400.0),
            Glyph::Path(path) => path.bounds().right(),
            _ if font.is_type3() => 0.0,
            _ => 0.25,
        }
    }

    fn builtin(&mut self, style: font::Style, px: u32) -> Option<font::Font> {
        loop {
            match self.fonts.font(style, px) {
                Ok(font) => return Some(font),
                Err(missing) => self.fonts.add((self.load)(missing.file())?).ok()?,
            }
        }
    }

    // 埋め込まれていない字を、内蔵のフォントで描く
    fn letter(&mut self, c: char, style: font::Style, em: Transform, width: Option<f32>, state: &State) {
        let height = libm::hypotf(em.kx, em.sy);
        let px = (height + 0.5).clamp(1.0, 480.0) as u32;
        let around = bounds(em, [-1.0, -1.0, 2.0, 2.0]).map(cover);
        if self.hidden > 0 || around.is_none_or(|area| is_empty(cross(area, state.clip))) {
            return;
        }
        // 線だけの字も、線の色で塗る
        let which = usize::from(matches!(state.mode, 1 | 5));
        let [r, g, b] = match &state.inks[which] {
            Ink::Color(color) | Ink::Pattern(_, color) => *color,
            Ink::None => return,
        };
        let Some(font) = self.builtin(style, px) else {
            self.missing = true;
            return;
        };
        let size = px as f32;
        // 元のフォントより幅が広ければ、縮めて収める
        let natural = self.fonts.advance(font, c) as f32 / 64.0 / size;
        let squeeze = width.filter(|&w| w > 0.0 && natural > w * 1.02).map_or(1.0, |w| w / natural);
        let Some(glyph) = self.fonts.glyph(font, c) else { return };
        let (left, top) = (glyph.left as f32, glyph.top as f32);
        if glyph.width == 0 || glyph.data.is_empty() {
            return;
        }
        let rows = glyph.data.len() / glyph.width;
        let Some(mut pixmap) = Pixmap::new(glyph.width as u32, rows as u32) else { return };
        for (out, &a) in pixmap.data_mut().chunks_exact_mut(4).zip(glyph.data) {
            let part = |v: u8| ((u32::from(v) * u32::from(a) + 127) / 255) as u8;
            out.copy_from_slice(&[part(r), part(g), part(b), a]);
        }
        let mut ts = em.pre_scale(squeeze / size, -1.0 / size).pre_translate(left, -top);
        if ts.kx.abs() < 0.01 && ts.ky.abs() < 0.01 && (ts.sx - 1.0).abs() < 0.08 && (ts.sy - 1.0).abs() < 0.08 {
            ts = Transform::from_translate(libm::floorf(ts.tx + 0.5), libm::floorf(ts.ty + 0.5));
        }
        let Some(area) = bounds(ts, [0.0, 0.0, pixmap.width() as f32, pixmap.height() as f32]).map(cover) else {
            return;
        };
        let mask = self.mask(state, area);
        draw(&mut self.out, pixmap.as_ref(), ts, state.alphas[which], state.blend, plain(&mask));
    }
}

// 横書きの字を縦書きで使うときの、置き方の違い（1em の座標）
fn upright(c: char) -> Transform {
    match c {
        '（' | '）' | '「' | '」' | '『' | '』' | '【' | '】' | '〔' | '〕' | '〈' | '〉' | '《' | '》' | '［'
        | '］' | '｛' | '｝' | 'ー' | '―' | '—' | '…' | '‥' | '〜' | '～' | '＝' | '－' | '：' => {
            // 字の真ん中 (0.5, 0.38) で、右に 90 度回す
            Transform::from_row(0.0, -1.0, 1.0, 0.0, 0.12, 0.88)
        }
        '、' | '。' | '，' | '．' => Transform::from_translate(0.6, 0.6),
        'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'っ' | 'ゃ' | 'ゅ' | 'ょ' | 'ゎ' | 'ァ' | 'ィ' | 'ゥ' | 'ェ' | 'ォ'
        | 'ッ' | 'ャ' | 'ュ' | 'ョ' | 'ヮ' | 'ヵ' | 'ヶ' => Transform::from_translate(0.1, 0.1),
        _ => Transform::identity(),
    }
}

// 画像の中の、area に見える部分（画像の左上が 0, 0、右下が 1, 1）
fn part_in(ctm: Transform, [x0, y0, x1, y1]: Area) -> image::Part {
    let whole = [0.0, 0.0, 1.0, 1.0];
    let Some(back) = ctm.invert() else { return whole };
    let Some(rect) = bounds(back, [x0, y0, x1, y1].map(|v| v as f32)) else { return whole };
    [rect.left(), 1.0 - rect.bottom(), rect.right(), 1.0 - rect.top()].map(|v| v.clamp(0.0, 1.0))
}

fn draw(out: &mut Pixmap, image: PixmapRef, ts: Transform, opacity: f32, blend_mode: BlendMode, mask: Option<&Mask>) {
    let same = ts.is_translate() || ts.is_identity();
    let quality = if same { FilterQuality::Nearest } else { FilterQuality::Bilinear };
    out.draw_pixmap(0, 0, image, &PixmapPaint { opacity, blend_mode, quality }, ts, mask);
}

// 1 つの命令の並びを動かしている間の状態
struct Machine {
    state: State,
    stack: Vec<State>,
    path: PathBuilder,
    at: (f32, f32),
    clip: Option<FillRule>,
    text: Transform,
    line: Transform,
    text_clip: PathBuilder,
    marks: Vec<bool>, // BMC・BDC の入れ子。見せないものが true
    resources: Rc<Dict>,
}

impl Machine {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path.move_to(x, y);
        self.at = (x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.path.line_to(x, y);
        self.at = (x, y);
    }

    fn curve_to(&mut self, p: [f32; 6]) {
        self.path.cubic_to(p[0], p[1], p[2], p[3], p[4], p[5]);
        self.at = (p[4], p[5]);
    }

    fn next_line(&mut self, x: f32, y: f32) {
        self.line = self.line.pre_translate(x, y);
        self.text = self.line;
    }

    fn color(&mut self, which: usize, space: Space, args: &[Obj]) {
        let values: Vec<f32> = args.iter().filter_map(Obj::num).map(|v| v as f32).collect();
        self.state.inks[which] = ink(&space, &values);
        self.state.spaces[which] = Rc::new(Metered::new(Rc::new(space), None));
    }
}

fn ink(space: &Space, values: &[f32]) -> Ink {
    if space.invisible() || matches!(space, Space::Pattern(_)) { Ink::None } else { Ink::Color(space.rgb(values)) }
}

fn cap(v: f32) -> LineCap {
    match v as i32 {
        1 => LineCap::Round,
        2 => LineCap::Square,
        _ => LineCap::Butt,
    }
}

fn join(v: f32) -> LineJoin {
    match v as i32 {
        1 => LineJoin::Round,
        2 => LineJoin::Bevel,
        _ => LineJoin::Miter,
    }
}

fn dash(list: Option<&Obj>, phase: f32) -> (Vec<f32>, f32) {
    let Some(Obj::Arr(items)) = list else { return (Vec::new(), 0.0) };
    let mut list: Vec<f32> = items.iter().take(MAX_DASH).filter_map(Obj::num).map(|v| (v as f32).max(0.0)).collect();
    if list.len() % 2 == 1 {
        list.extend_from_within(..);
    }
    (list, phase)
}

// 長い経路を、線の輪郭が大きくなりすぎないように分ける
fn pieces(path: Path) -> Vec<Path> {
    if path.len() <= MAX_PIECE {
        return [path].to_vec();
    }
    let mut out = Vec::new();
    let (mut piece, mut at, mut start, mut cut) = (PathBuilder::new(), Point::zero(), Point::zero(), false);
    for segment in path.segments() {
        if piece.len() >= MAX_PIECE {
            out.extend(core::mem::replace(&mut piece, PathBuilder::new()).finish());
            piece.move_to(at.x, at.y);
            cut = true;
        }
        match segment {
            PathSegment::MoveTo(p) => {
                piece.move_to(p.x, p.y);
                (start, at, cut) = (p, p, false);
            }
            PathSegment::LineTo(p) => {
                piece.line_to(p.x, p.y);
                at = p;
            }
            PathSegment::QuadTo(a, p) => {
                piece.quad_to(a.x, a.y, p.x, p.y);
                at = p;
            }
            PathSegment::CubicTo(a, b, p) => {
                piece.cubic_to(a.x, a.y, b.x, b.y, p.x, p.y);
                at = p;
            }
            // 途中で分けていれば、始まりは前の分にある
            PathSegment::Close => {
                if cut {
                    piece.line_to(start.x, start.y);
                } else {
                    piece.close();
                }
                at = start;
            }
        }
    }
    out.extend(piece.finish());
    out
}

// 点線にしたときの、線の数の目安
fn dashes(path: &Path, list: &[f32]) -> f32 {
    let (mut length, mut from, mut start) = (0.0, Point::zero(), Point::zero());
    for segment in path.segments() {
        let points: &[Point] = match &segment {
            PathSegment::MoveTo(p) => {
                (from, start) = (*p, *p);
                &[]
            }
            PathSegment::LineTo(p) => &[*p],
            PathSegment::QuadTo(a, p) => &[*a, *p],
            PathSegment::CubicTo(a, b, p) => &[*a, *b, *p],
            PathSegment::Close => &[start],
        };
        for p in points {
            length += from.distance(*p);
            from = *p;
        }
    }
    length / list.iter().sum::<f32>() * (list.len() / 2) as f32
}

fn blend(name: &[u8]) -> Option<BlendMode> {
    Some(match name {
        b"Normal" | b"Compatible" => BlendMode::SourceOver,
        b"Multiply" => BlendMode::Multiply,
        b"Screen" => BlendMode::Screen,
        b"Overlay" => BlendMode::Overlay,
        b"Darken" => BlendMode::Darken,
        b"Lighten" => BlendMode::Lighten,
        b"ColorDodge" => BlendMode::ColorDodge,
        b"ColorBurn" => BlendMode::ColorBurn,
        b"HardLight" => BlendMode::HardLight,
        b"SoftLight" => BlendMode::SoftLight,
        b"Difference" => BlendMode::Difference,
        b"Exclusion" => BlendMode::Exclusion,
        b"Hue" => BlendMode::Hue,
        b"Saturation" => BlendMode::Saturation,
        b"Color" => BlendMode::Color,
        b"Luminosity" => BlendMode::Luminosity,
        _ => return None,
    })
}

// BI の後ろから EI まで
fn inline_image(file: &File, lexer: &mut Lexer, resources: &Dict) -> Option<Stream> {
    let mut items = Vec::new();
    loop {
        match lexer.next()? {
            Token::Obj(Obj::Name(key)) => items.push((key, lexer.object()?)),
            Token::Word(b"ID") => break,
            _ => {}
        }
    }
    let dict = Dict::new(items);
    let start = (lexer.pos + 1).min(lexer.data.len());
    let rest = &lexer.data[start..];
    let int = |long: &str, short: &str| {
        dict.raw(long).or_else(|| dict.raw(short)).and_then(Obj::int).map(|v| v.max(0) as usize)
    };
    // 圧縮していなければ、長さは計算できる
    let mut from = 0;
    if dict.raw("Filter").or_else(|| dict.raw("F")).is_none() {
        let mask = matches!(dict.raw("ImageMask").or_else(|| dict.raw("IM")), Some(Obj::Bool(true)));
        let space =
            dict.raw("ColorSpace").or_else(|| dict.raw("CS")).and_then(|v| Space::read(file, v, Some(resources)));
        let parts = if mask { 1 } else { space.map_or(1, |s| s.inputs()) };
        let bits = if mask { 1 } else { int("BitsPerComponent", "BPC").unwrap_or(8) };
        let row = int("Width", "W")?.checked_mul(parts * bits)?.div_ceil(8);
        from = row.checked_mul(int("Height", "H")?)?.min(rest.len());
    }
    let ends = |at: usize| {
        rest[at..].starts_with(b"EI")
            && (at == from || is_space(rest[at - 1]))
            && rest.get(at + 2).is_none_or(|&b| is_space(b))
            // 画像の中にたまたま「EI」があるときは、後ろが文字ではない
            && rest[at + 2..].iter().take(12).all(|&b| is_space(b) || (0x20..0x7F).contains(&b))
    };
    let end = (from..rest.len()).find(|&at| ends(at)).unwrap_or(rest.len());
    lexer.pos = (start + end + 2).min(lexer.data.len());
    Some(Stream { dict: Rc::new(dict), start: 0, end: 0, id: (0, 0), inline: Some(rest[..end].into()) })
}

/// Unicode から CID を引く表を、最初に使うときに作る
pub fn lazy_table() -> Box<dyn Fn() -> Table> {
    let made: RefCell<Option<Table>> = RefCell::new(None);
    Box::new(move || made.borrow_mut().get_or_insert_with(|| Rc::new(japan1::table())).clone())
}
