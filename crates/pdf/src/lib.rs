//! PDF を読んで、ページを画素にする
#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod bits;
mod ccitt;
mod cff;
mod cmap;
mod color;
mod crypt;
mod file;
mod filter;
mod font;
mod func;
mod glyf;
mod image;
mod japan1;
mod jbig2;
mod jpeg;
mod jpx;
mod meter;
mod mq;
mod names;
mod object;
mod render;
mod shading;
mod source;
mod type1;
mod widths;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::OnceCell;
use file::File;
use object::{Dict, Obj};
pub use source::Source;
use tiny_skia::{Color, Pixmap, Point, Transform};

/// 内蔵のフォントのファイルを名前（"sans.ttf" など）で読む
pub type LoadFont = fn(&str) -> Option<&'static [u8]>;

const MAX_PAGES: usize = 20_000;
const MAX_NODES: usize = 100_000; // ページの木でたどるもの
const MAX_NAMES: usize = 1_000_000; // 名前の付いた行き先の木でたどるもの
/// 1 ページの画素数の上限
const MAX_PIXELS: f32 = 8_000_000.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    NotPdf,
    Broken,
    /// パスワードが要るか、違っている
    Password,
    /// 知らない暗号
    Unknown,
    /// ファイルを読めない
    Unreadable,
}

struct Page {
    dict: Rc<Dict>,
    number: Option<u32>,
    resources: Rc<Dict>,
    area: [f32; 4], // 見せる範囲（PDF の座標）
    rotate: i64,    // 右に回す角度
    unit: f32,
}

pub struct Document {
    file: File,
    pages: Vec<Page>,
    hidden: BTreeSet<u32>, // 見せない設定の部分
    fonts: ::font::Fonts,
    embedded: render::Embedded,
    images: render::Images,
    names: OnceCell<BTreeMap<Rc<[u8]>, Obj>>, // 名前の付いた行き先（要るときに作る）
    load: LoadFont,
    unicode: Box<dyn Fn() -> font::Table>,
}

pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// 描けないもの（読めない形式の画像など）があった
    pub missing: bool,
    /// メモリが足りず、粗く描いた画像があった
    pub rough: bool,
}

pub enum Target {
    Url(String),
    /// ページの番号と、上からの位置（pt）
    Page(usize, f32),
}

pub struct Link {
    pub rect: [f32; 4], // 左、上、幅、高さ（pt）
    pub target: Target,
}

fn text(bytes: &[u8]) -> String {
    match bytes {
        [0xFE, 0xFF, rest @ ..] => {
            let units = rest.chunks_exact(2).map(|b| u16::from_be_bytes([b[0], b[1]]));
            char::decode_utf16(units).map(|c| c.unwrap_or('\u{FFFD}')).collect()
        }
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => bytes.iter().filter_map(|&b| names::char_at(names::Base::WinAnsi, b)).collect(),
    }
}

impl Document {
    /// password は、要らなければ空
    pub fn open(source: Rc<Source>, password: &str, load: LoadFont) -> Result<Document, Error> {
        source.retry();
        let doc = Document::read(source.clone(), password, load);
        if source.failed() { Err(Error::Unreadable) } else { doc }
    }

    fn read(source: Rc<Source>, password: &str, load: LoadFont) -> Result<Document, Error> {
        let file = File::open(source, password)?;
        let root = file.dict(&file.trailer, "Root").ok_or(Error::Broken)?;
        let mut pages = Vec::new();
        if let Some(tree) = root.raw("Pages") {
            collect(&file, tree, &Vec::new(), &mut (BTreeSet::new(), 0), &mut pages, 0);
        }
        if pages.is_empty() {
            return Err(Error::Broken);
        }
        let hidden = hidden_groups(&file, &root);
        Ok(Document {
            file,
            pages,
            hidden,
            fonts: ::font::Fonts::new(),
            embedded: render::Embedded::default(),
            images: render::Images::default(),
            names: OnceCell::new(),
            load,
            unicode: render::lazy_table(),
        })
    }

    pub fn pages(&self) -> usize {
        self.pages.len()
    }

    /// ページの幅と高さ（pt）
    pub fn size(&self, page: usize) -> (f32, f32) {
        self.pages.get(page).map_or((0.0, 0.0), |p| {
            let (w, h) = ((p.area[2] - p.area[0]) * p.unit, (p.area[3] - p.area[1]) * p.unit);
            if p.rotate % 180 == 0 { (w, h) } else { (h, w) }
        })
    }

    pub fn title(&self) -> String {
        let info = self.file.dict(&self.file.trailer, "Info");
        let title = info.and_then(|info| self.file.get(&info, "Title").str().map(text));
        title.map(|t| t.trim().into()).unwrap_or_default()
    }

    // PDF の座標から、左上が原点の座標（1 pt が scale 画素）へ
    fn base(&self, page: &Page, scale: f32) -> Transform {
        let [x0, y0, x1, y1] = page.area;
        let ts = match page.rotate {
            90 => Transform::from_row(0.0, 1.0, 1.0, 0.0, -y0, -x0),
            180 => Transform::from_row(-1.0, 0.0, 0.0, 1.0, x1, -y0),
            270 => Transform::from_row(0.0, -1.0, -1.0, 0.0, y1, x1),
            _ => Transform::from_row(1.0, 0.0, 0.0, -1.0, -x0, y1),
        };
        ts.post_scale(scale * page.unit, scale * page.unit)
    }

    /// ページを描く。scale は 1 pt の画素数、area は描く範囲（ページの左上からの、左、上、幅、高さの画素。なければ全体）
    /// ファイルを読めなければ None
    pub fn render(&mut self, page: usize, scale: f32, area: Option<[u32; 4]>) -> Option<Picture> {
        self.file.source.retry();
        self.file.start();
        self.images.start();
        let picture = self.draw(page, scale, area);
        if !self.file.source.failed() {
            return picture;
        }
        // 読めなかったまま覚えたものは、次に読み直す
        self.embedded = render::Embedded::default();
        self.images = render::Images::default();
        self.names = OnceCell::new();
        None
    }

    fn draw(&mut self, page: usize, scale: f32, area: Option<[u32; 4]>) -> Option<Picture> {
        let (w, h) = self.size(page);
        let [x, y, width, height] = area.unwrap_or([0, 0, u32::MAX, u32::MAX]);
        // 全体が大きすぎるときは、粗く描く
        let scale = if area.is_some() { scale } else { scale.min(libm::sqrtf(MAX_PIXELS / (w * h).max(1.0))) };
        let page = self.pages.get(page)?;
        let side =
            |whole: f32, from: u32, size: u32| ((whole * scale + 0.5) as u32).max(1).saturating_sub(from).min(size);
        let (width, height) = (side(w, x, width), side(h, y, height));
        if width as f32 * height as f32 > MAX_PIXELS * 1.01 {
            return None;
        }
        let mut out = Pixmap::new(width, height)?;
        out.fill(Color::WHITE);
        let base = self.base(page, scale).post_translate(-(x as f32), -(y as f32));
        let file = &self.file;
        let data = match file.get(&page.dict, "Contents") {
            Obj::Stream(stream) => file.decode(&stream).into_owned(),
            Obj::Arr(items) => {
                let mut data = Vec::new();
                for item in items.iter() {
                    if let Obj::Stream(stream) = file.resolve(item) {
                        let part = file.decode(&stream);
                        if data.len() + part.len() > filter::MAX_OUT {
                            break;
                        }
                        data.extend_from_slice(&part);
                        data.push(b'\n');
                    }
                }
                data
            }
            _ => Vec::new(),
        };
        self.fonts.forget();
        let fonts = (&mut self.fonts, &mut self.embedded, &mut self.images);
        let mut renderer = render::Renderer::new(file, out, base, fonts, self.load, &*self.unicode, &self.hidden);
        renderer.page(&data, &page.resources);
        for annotation in file.array(&page.dict, "Annots").unwrap_or_default() {
            if let Some(dict) = annotation.dict() {
                renderer.annotation(dict);
            }
        }
        let (missing, rough) = (renderer.is_missing(), renderer.rough);
        Some(Picture { width, height, rgba: renderer.finish().take(), missing, rough })
    }

    pub fn links(&self, page: usize) -> Vec<Link> {
        let Some(page) = self.pages.get(page) else { return Vec::new() };
        let file = &self.file;
        file.start();
        let base = self.base(page, 1.0);
        let annotations = file.array(&page.dict, "Annots").unwrap_or_default();
        let link = |dict: &Rc<Dict>| {
            if file.name(dict, "Subtype").as_deref() != Some(b"Link") {
                return None;
            }
            let [x0, y0, x1, y1] = file.floats::<4>(dict, "Rect")?.map(|v| v as f32);
            let mut points = [Point::from_xy(x0, y0), Point::from_xy(x1, y1)];
            base.map_points(&mut points);
            let [a, b] = points;
            let rect = [a.x.min(b.x), a.y.min(b.y), (a.x - b.x).abs(), (a.y - b.y).abs()];
            let action = file.dict(dict, "A");
            let kind = action.as_ref().and_then(|a| file.name(a, "S"));
            let target = match (&action, kind.as_deref()) {
                (Some(action), Some(b"URI")) => {
                    let url = file.get(action, "URI").str().map(text)?;
                    let lower = url.to_ascii_lowercase();
                    (lower.starts_with("http://") || lower.starts_with("https://")).then_some(Target::Url(url))?
                }
                (Some(action), Some(b"GoTo")) => self.destination(&file.get(action, "D"))?,
                _ => self.destination(&file.get(dict, "Dest"))?,
            };
            Some(Link { rect, target })
        };
        annotations.iter().filter_map(|a| link(a.dict()?)).collect()
    }

    fn destination(&self, target: &Obj) -> Option<Target> {
        let file = &self.file;
        let named;
        let target = match target {
            Obj::Name(name) | Obj::Str(name) => {
                named = self.named(name)?;
                if let Some(dict) = named.dict() { file.get(dict, "D") } else { named.clone() }
            }
            _ => target.clone(),
        };
        let Obj::Arr(items) = target else { return None };
        let index = match items.first()? {
            Obj::Ref(number) => self.pages.iter().position(|p| p.number == Some(*number))?,
            other => usize::try_from(other.int()?).ok().filter(|&i| i < self.pages.len())?,
        };
        let page = &self.pages[index];
        let at = |i: usize| items.get(i).map(|v| file.resolve(v)).and_then(|v| v.num()).map(|v| v as f32);
        let point = match items.get(1).and_then(Obj::name) {
            Some(b"XYZ") => at(3).map(|y| (at(2).unwrap_or(page.area[0]), y)),
            Some(b"FitH" | b"FitBH") => at(2).map(|y| (page.area[0], y)),
            Some(b"FitR") => at(2).zip(at(5)),
            _ => None,
        };
        let top = point.map_or(0.0, |(x, y)| {
            let mut p = Point::from_xy(x, y);
            self.base(page, 1.0).map_point(&mut p);
            p.y.clamp(0.0, self.size(index).1)
        });
        Some(Target::Page(index, top))
    }

    // 名前の付いた行き先
    fn named(&self, name: &[u8]) -> Option<Obj> {
        let found = self.file.resolve(self.names.get_or_init(|| self.names()).get(name)?);
        Some(found).filter(|v| !matches!(v, Obj::Null))
    }

    fn names(&self) -> BTreeMap<Rc<[u8]>, Obj> {
        let file = &self.file;
        let mut out = BTreeMap::new();
        let Some(root) = file.dict(&file.trailer, "Root") else { return out };
        if let Some(list) = file.dict(&root, "Dests") {
            list.0.iter().rev().for_each(|(name, target)| drop(out.insert(name.clone(), target.clone())));
        }
        let mut todo: Vec<Obj> = file.dict(&root, "Names").and_then(|n| n.raw("Dests").cloned()).into_iter().collect();
        let mut left = MAX_NAMES;
        while let Some(node) = todo.pop() {
            let node = file.resolve(&node);
            let Some(dict) = node.dict() else { continue };
            let (names, kids) = (file.get(dict, "Names"), file.get(dict, "Kids"));
            let list = |v: &Obj| if let Obj::Arr(items) = v { items.clone() } else { Rc::default() };
            let (names, kids) = (list(&names), list(&kids));
            let Some(rest) = left.checked_sub(1 + names.len() + kids.len()) else { break };
            left = rest;
            for pair in names.chunks_exact(2) {
                if let Obj::Str(name) = file.resolve(&pair[0]) {
                    out.entry(name).or_insert_with(|| pair[1].clone());
                }
            }
            todo.extend(kids.iter().cloned());
        }
        out
    }
}

// ページの木をたどる。上に書かれたもの（Resources、MediaBox など）は下に引き継ぐ
fn collect(
    file: &File,
    node: &Obj,
    above: &Vec<Rc<Dict>>,
    state: &mut (BTreeSet<u32>, usize), // たどった番号と、たどった数
    out: &mut Vec<Page>,
    depth: usize,
) {
    let number = if let Obj::Ref(n) = node { Some(*n) } else { None };
    let (seen, nodes) = &mut *state;
    *nodes += 1;
    if depth > 64 || *nodes > MAX_NODES || out.len() >= MAX_PAGES || number.is_some_and(|n| !seen.insert(n)) {
        return;
    }
    let obj = file.resolve(node);
    let Some(dict) = obj.dict() else { return };
    let mut chain = above.clone();
    chain.push(dict.clone());
    if let Obj::Arr(kids) = file.get(dict, "Kids") {
        kids.iter().for_each(|kid| collect(file, kid, &chain, state, out, depth + 1));
        return;
    }
    let find = |key: &str| chain.iter().rev().map(|d| file.get(d, key)).find(|v| !matches!(v, Obj::Null));
    let area = |key: &str| {
        let items = file.items(&find(key)?)?;
        let v: Vec<f32> = items.iter().filter_map(|v| v.num().map(|v| v as f32)).collect();
        let [a, b, c, d] = v[..] else { return None };
        let area = [a.min(c), b.min(d), a.max(c), b.max(d)];
        (area[2] - area[0] >= 1.0 && area[3] - area[1] >= 1.0 && area.iter().all(|v| v.abs() < 1e6)).then_some(area)
    };
    let media = area("MediaBox").unwrap_or([0.0, 0.0, 612.0, 792.0]);
    let crop =
        area("CropBox").map(|c| [c[0].max(media[0]), c[1].max(media[1]), c[2].min(media[2]), c[3].min(media[3])]);
    let crop = crop.filter(|c| c[2] - c[0] >= 1.0 && c[3] - c[1] >= 1.0);
    let rotate = find("Rotate").and_then(|v| v.int()).unwrap_or(0).rem_euclid(360) / 90 * 90;
    let unit = file.num(dict, "UserUnit").map_or(1.0, |v| (v as f32).clamp(0.01, 100.0));
    let resources = find("Resources").and_then(|v| v.dict().cloned()).unwrap_or_default();
    out.push(Page { dict: dict.clone(), number, resources, area: crop.unwrap_or(media), rotate, unit });
}

fn hidden_groups(file: &File, root: &Dict) -> BTreeSet<u32> {
    let numbers = |dict: &Dict, key: &str| -> Vec<u32> {
        let Obj::Arr(items) = file.get(dict, key) else { return Vec::new() };
        items.iter().filter_map(|v| if let Obj::Ref(n) = v { Some(*n) } else { None }).collect()
    };
    let Some(all) = file.dict(root, "OCProperties") else { return BTreeSet::new() };
    let Some(usual) = file.dict(&all, "D") else { return BTreeSet::new() };
    let mut hidden = BTreeSet::new();
    if file.name(&usual, "BaseState").as_deref() == Some(b"OFF") {
        hidden.extend(numbers(&all, "OCGs"));
        numbers(&usual, "ON").iter().for_each(|n| {
            hidden.remove(n);
        });
    }
    hidden.extend(numbers(&usual, "OFF"));
    hidden
}
