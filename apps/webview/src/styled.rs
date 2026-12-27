// CSS どおりに並べて、画面のバッファに描く（layout と paint）
use crate::guard::Initiator;
use crate::net::{self, Url};
use crate::style;
use crate::video_controls::{self, Bar, Part};
use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use engine::{Document, NodeId, NodeKind, names};
use engine::css::{Cascade, Env, MotionEvent, Overflow, Position, States, StyleSheets, Styles};
use layout::{DisplayList, Item, Layouter, Measure, Rect, Scroller, Viewport};
use paint::Painter;
use web::security::Context;
use web::geometry::SvgShapes;
use web::host::Point;
use web::media::{ControlState, Converter, Filter, PixelLayout, VideoFrame, has_video_controls};
use crate::field::Place;
use crate::{caret, select};

const FONTS: usize = 16;            // 1ページで読むフォントのファイルの上限
const AHEAD: i32 = 2;                // 見えている範囲の下に、画面の高さの何枚ぶん先まで読んでおくか
const IMAGE_MEMORY: usize = 96 << 20; // 画像の画素に使うメモリの上限（実メモリが大きいとき）
const LONG_SRC: usize = 100;           // 読んだ画像の表に残す、svg の場所の長さ
const RESERVE: usize = 16 << 20;      // 画像以外（次のページを読む・並べ直す）のために空けておくメモリ

// 全メモリに合わせた、画像の画素・読んだ画像のファイル・縮めた絵に使う量（byte）。空きに合わせて増やさない
fn image_budget() -> usize {
    ((kingy::memory().1 as usize) / 10).clamp(16 << 20, IMAGE_MEMORY)
}

fn encoded_budget() -> usize {
    ((kingy::memory().1 as usize) / 16).clamp(8 << 20, 32 << 20)
}

fn scaled_budget() -> usize {
    ((kingy::memory().1 as usize) / 32).clamp(4 << 20, 48 << 20)
}

// 画像にまだ使えるメモリ（byte）。物理メモリの空きと、ヒープの中の空きから、RESERVE を引いたもの
fn room() -> usize {
    let (used, total) = kingy::memory();
    let (heap_used, heap_grown) = kingy::heap_usage();
    (total.saturating_sub(used) as usize + heap_grown.saturating_sub(heap_used)).saturating_sub(RESERVE)
}

// 文書。JS が動いているページでは、web::Page が持っている
pub enum Doc {
    Own(Document),
    Js(*mut web::Page), // Live が持つ Page（Screen の page より長く生きる）
}

impl Doc {
    fn get(&self) -> &Document {
        match self {
            Doc::Own(doc) => doc,
            Doc::Js(page) => unsafe { &(**page).doc },
        }
    }

    fn nonce(&self, node: NodeId) -> String {
        match self {
            Doc::Own(doc) => doc.attr(node, names::NONCE).unwrap_or("").into(),
            Doc::Js(page) => unsafe { (**page).nonce(node) },
        }
    }

    // スタイルシートを、足りないものを取って sheets に合わせる
    fn update_sheets(&self, sheets: &mut StyleSheets, parts: &mut style::Parts, base: &Url, context: &Context, cache: &mut style::Cache) {
        let doc = self.get();
        style::update(sheets, parts, &style::Reader { doc, base, from: Initiator::of(doc, base, context), nonce: &|node| self.nonce(node) }, cache);
    }

    // JS が DOM を読んでいる最中（Embedder の中）にも呼ぶ。そのとき JS は文書を書き換えていない
    fn get_mut(&mut self) -> &mut Document {
        match self {
            Doc::Own(doc) => doc,
            Doc::Js(page) => unsafe { &mut (**page).doc },
        }
    }
}

// 並べ直すのに要るもの
struct Loaded {
    cascade: Option<Cascade<'static>>, // sheets を借りている。先に捨てる（宣言の順に捨てられる）。sheets を直す間は None
    sheets: Box<StyleSheets>,
    parts: style::Parts, // sheets に足したスタイルシートの記録
    faces: Vec<engine::css::FontFaceRule>, // painter に渡した @font-face
    cache: style::Cache,
    styles: Styles,
    states: States,
    layouter: Layouter,
    doc: Doc,
    base: Url,
    viewport: Viewport,
    env: Env,
    time: f64, // アニメーションの時刻（1/1000 秒）
}

impl Loaded {
    // 変更に合わせてスタイルを直し、並べ直す要素を伝える
    fn update_styles(&mut self, painter: &mut Painter, changes: &engine::Changes) {
        let Some(cascade) = self.cascade.as_mut() else { return };
        let scale = self.viewport.scale;
        let update = cascade.with_dims(&mut layout::font_dims(&mut painter.measure(), scale), |c| c.update(&mut self.styles, self.doc.get(), &self.states, changes));
        self.layouter.mark_changes(changes);
        self.layouter.mark_update(&update);
    }

    // スクロールに合わせて進むアニメーションに、今のスクロールの様子を伝える。進んだものがあれば true
    fn sync_spans(&mut self) -> bool {
        if !self.styles.scroll_driven() {
            return false;
        }
        let (doc, layouter) = (self.doc.get(), &self.layouter);
        let unit = 4096.0 / self.viewport.scale.max(1) as f64;
        self.styles.set_spans(|node, line| {
            let pick = |p: (i32, i32)| if line.horizontal { p.0 } else { p.1 };
            let inner = match line.scroller {
                engine::css::Scroller::Root => None,
                engine::css::Scroller::Own => Some(node).filter(|&n| !layouter.is_viewport(n)),
                engine::css::Scroller::Nearest => {
                    core::iter::successors(doc.flat_parent(node), |&n| doc.flat_parent(n)).find(|&n| layouter.scroller(n).is_some())
                }
            };
            let rect = layouter.bounds(doc, node);
            // back は、左か上へ動く箱。位置は、右端か下端から測る
            let (at, max, view, origin, back) = match inner {
                Some(n) => {
                    let (s, r) = (layouter.scroller(n)?, layouter.rect(n)?);
                    (pick(s.at).abs(), pick(s.max) - pick(s.min), pick(s.view), pick((r.x + s.border.0, r.y + s.border.1)) - pick(s.at), pick(s.min) < 0)
                }
                None => {
                    let view = pick((self.viewport.width, self.viewport.height));
                    let whole = if line.horizontal { layouter.sides().1 - layouter.sides().0 } else { layouter.list()?.height };
                    (pick(layouter.scroll()).abs(), (whole - view).max(0), view, 0, line.horizontal && layouter.sides().0 < 0)
                }
            };
            if max <= 0 && !line.view {
                return None;
            }
            let subject = rect.map(|r| (pick((r.x, r.y)) - origin, pick((r.w, r.h)))).map(|(pos, size)| (if back { view - pos - size } else { pos }, size));
            if line.view && subject.is_none() {
                return None;
            }
            let u = |v: i32| v as f64 * unit;
            let (pos, size) = subject.unwrap_or((0, 0));
            Some(engine::css::Span { at: u(at), max: u(max), view: u(view), subject: (u(pos), u(size)) })
        })
    }
}

// sheets を借りる Cascade。借りた Box は Loaded が持ち、Cascade より後に捨てる
fn cascade_of(sheets: &StyleSheets, env: &Env) -> Cascade<'static> {
    unsafe { core::mem::transmute::<Cascade<'_>, Cascade<'static>>(sheets.cascade(env)) }
}

// スタイルを全部計算し直す（ch などは、そのときのフォントの寸法で解く）
fn restyle(page: &mut Loaded, painter: &mut Painter) {
    let scale = page.viewport.scale;
    let cascade = page.cascade.insert(cascade_of(&page.sheets, &page.env));
    page.styles = cascade.with_dims(&mut layout::font_dims(&mut painter.measure(), scale), |c| c.compute_moving(page.doc.get(), &page.states, page.time, Some(&mut page.styles)));
}

// 動画の、最後に出したフレーム
struct Video {
    node: NodeId,
    frame: VideoFrame,
    converter: Converter,
    size: (usize, usize), // painter に渡した大きさ
    natural: (u32, u32),  // 並べるときの大きさ
    fresh: bool,       // まだ画面に出していない
}

pub struct Screen {
    pub context: Context, // 文書がしてよいこと
    painter: Painter,
    page: Option<Loaded>,
    stale: bool,          // 並べ直したが、painter にまだ渡していない
    relayout: bool,       // 全体を並べ直す（画像の大きさが分かった）
    restate: bool,        // :hover などの要素が変わった
    pub inner: bool,      // iframe の中
    pub kit: bool,        // アプリの部品（kit.rs）の決まりをスタイルに入れる
    updated: bool,        // 並べ直した（take_updated で読むまで立っている）
    videos: Vec<Video>,
    controls: Vec<NodeId>,
    media_states: Vec<(NodeId, ControlState)>,
    media_fonts: font::Fonts,
    media_visible: Option<NodeId>,
    media_hover: Option<(NodeId, Part)>,
    media_pressed: Option<(NodeId, Part)>,
    media_scrub: Option<(NodeId, f64)>,
    media_dirty: bool,
    canvas_dirty: bool,
    canvases: Vec<NodeId>,
    pending: Vec<String>, // これから読む画像（後ろから順に読む）
    font_queue: Vec<String>, // これから読む Web フォント（URL。後ろから順に読む）
    absent: Vec<&'static str>, // 読めなかった、内蔵のフォントのファイル
    font_ids: Vec<usize>, // 読んでいる途中の Web フォント（loads の位置）
    asked: Vec<String>,   // 読み始めた画像（読めなかったものも入れて、読み直さない）
    wanted: Option<(i32, i32)>, // 最後に want に渡した (scroll, height)
    svgs: Vec<(NodeId, Rc<SvgShapes>)>, // 調べた svg の中身（並べ直すまで）
    batch: net::Batch,    // 読んでいる途中の画像（番号は loads の位置）
    ready: Vec<net::Fetched>, // 読み終えて、まだ画素にしていない画像（後ろから順に）
    on_screen: bool,      // 最後に渡した画像が、見えている範囲に出るか
    grew: bool,           // 全体を並べ直すのが要る（フォントが変わった）
    fitted: bool,         // 大きさの分かった画像があり、それを使う要素を並べ直すのが要る
    refont: bool,         // Web フォントが変わった（ch などを使うページは、スタイルを計算し直す）
    pub loads: Vec<Load>, // 読み始めた画像ごとの時間
    last: Option<usize>,  // 最後に読み終えた画像（loads の位置）
    encoded: Vec<(String, Vec<u8>)>, // 読んだ画像のファイル（新しい順）。画素を捨てた画像を読み直すのに使う
    refetch: Vec<String>, // 画素を捨てて、読み直す画像（後ろから）
    redoing: Vec<String>, // 読み直している途中の画像
    lost: Vec<String>,    // 読み直せなかった画像（もう読まない）
    selection: Option<(Point, Point)>, // 文書の選択（始まり, 終わり）
    field_selection: Option<(NodeId, u32, u32)>, // 入力欄の中の選択（UTF-16 の範囲）
    found: Option<(Point, Point)>, // ページ内検索で見つけた所
    selected: Vec<(u32, u32)>,     // 選んでいる字（DisplayList::text の範囲）
    followers: layout::Followers, // painter の並びの中で、スクロールに追従する箱
    followed: (i32, i32), // それを合わせたスクロール位置
    hold: bool, // 届いた画像を、まだ画素にしない（操作している間）
}

// 画像を1枚読むのにかかった時間（CPU のクロックの数）
#[derive(Default)]
pub struct Load {
    pub src: String,
    pub net: net::Timing,
    pub decode: u64, // 画素にする（縮めるのも含む）
    pub add: u64,    // painter に渡す
    pub draw: u64,   // 画面に出す（main.rs が入れる）
    pub bytes: usize,
    pub kind: &'static str,
    pub size: (u32, u32), // 画素にした大きさ
    pub error: &'static str,
}

// フォントのファイル。カーネルがほかのアプリと共有しているものを借りる
pub(crate) fn read_font(name: &str) -> Option<&'static [u8]> {
    kingy::font(name)
}

// 足りないフォントのファイル。入れていないものは、本文のフォントで埋める（その字は四角になり、ほかの足りないフォントに進める）
fn read_missing(name: &str) -> Option<&'static [u8]> {
    read_font(name).or_else(|| read_font("sans.ttf"))
}

// painter に足りないフォントを1つ読む。読めたら true。読めなかったものは absent に入れて、もう読みに行かない
fn load_missing(painter: &mut Painter, absent: &mut Vec<&'static str>) -> bool {
    let Some(file) = painter.missing().map(|missing| missing.file()).filter(|file| !absent.contains(file)) else { return false };
    let added = read_missing(file).is_some_and(|data| painter.add_font(data));
    if !added {
        absent.push(file);
    }
    added
}

// text を font で描くのに足りないフォントを読む。幅を測る前に呼ぶ。読めなかったものは absent に入れて、もう読みに行かない
pub(crate) fn fill_fonts(fonts: &mut font::Fonts, absent: &mut Vec<&'static str>, font: font::Font, text: &str) {
    if text.is_ascii() {
        return;
    }
    // 長い文は区切って測る（測るときの作業用のメモリは、渡した長さに比例する）
    let mut rest = text;
    while !rest.is_empty() {
        let (part, next) = rest.split_at(rest.char_indices().nth(4096).map_or(rest.len(), |(at, _)| at));
        loop {
            fonts.width(font, part);
            let Some(file) = fonts.missing().map(|missing| missing.file()).filter(|file| !absent.contains(file)) else { break };
            if !read_missing(file).is_some_and(|data| fonts.add(data).is_ok()) {
                absent.push(file);
            }
        }
        rest = next;
    }
}

// @font-face の規則。url() は文書の URL から解決した絶対 URL にする
fn font_faces(sheets: &StyleSheets, base: &Url) -> Vec<engine::css::FontFaceRule> {
    use engine::css::FontSrc;
    let mut rules = sheets.font_face_rules();
    for rule in &mut rules {
        for src in &mut rule.src {
            if let FontSrc::Url { url, .. } = src
                && let Ok(joined) = base.join(url)
            {
                *url = format!("{joined}");
            }
        }
    }
    rules
}

// 画素の縦横比を入れた、フレームの元の大きさ
fn natural(frame: &VideoFrame) -> (u32, u32) {
    let (w, h) = (u64::from(frame.sar.0.max(1)), u64::from(frame.sar.1.max(1)));
    ((frame.width as u64 * w / h) as u32, frame.height as u32)
}

impl Screen {
    pub fn new() -> Screen {
        Screen { context: Context::default(), painter: Painter::new(), page: None, stale: false, relayout: false, restate: false, inner: false, kit: false, updated: false, videos: Vec::new(), controls: Vec::new(), media_states: Vec::new(), media_fonts: font::Fonts::new(), media_visible: None, media_hover: None, media_pressed: None, media_scrub: None, media_dirty: false, canvas_dirty: false, canvases: Vec::new(), pending: Vec::new(), font_queue: Vec::new(), absent: Vec::new(), font_ids: Vec::new(), asked: Vec::new(), wanted: None, svgs: Vec::new(), batch: net::Batch::new(Initiator::default()), ready: Vec::new(), on_screen: false, grew: false, fitted: false, refont: false, loads: Vec::new(), last: None, encoded: Vec::new(), refetch: Vec::new(), redoing: Vec::new(), lost: Vec::new(), selection: None, field_selection: None, found: None, selected: Vec::new(), followers: Default::default(), followed: (0, 0), hold: false }
    }

    // 足りないフォントを1つ読む。読めたら true
    fn load_missing(&mut self) -> bool {
        load_missing(&mut self.painter, &mut self.absent)
    }

    // 足りないフォントを読みながら並べる（前回から変わった所だけ）。painter にはまだ渡さない
    fn lay(&mut self) {
        self.svgs.clear();
        let Screen { page, painter, stale, absent, .. } = self;
        let Some(page) = page else { return };
        painter.set_font_time(crate::live::now_ms() as u64);
        for _ in 0..FONTS {
            match page.cascade.as_ref() {
                Some(cascade) => layout::layout_styled(&mut page.layouter, cascade, page.doc.get(), &mut page.styles, &page.states, page.viewport, &mut painter.measure()),
                None => _ = page.layouter.layout(page.doc.get(), &page.styles, page.viewport, &mut painter.measure()),
            }
            if !load_missing(painter, absent) {
                break;
            }
            // 足りなかったフォントが入ったので、ch などはスタイルから解き直す
            if page.styles.uses_font_units() && page.cascade.is_some() {
                restyle(page, painter);
            }
            page.layouter.reset()
        }
        *stale = true;
        self.want_fonts();
    }

    // スクリプトが作った @font-face（css の src は fontface:ID の url()）に中身を結びつける
    pub fn font_add(&mut self, id: u32, css: &str, data: &[u8]) -> bool {
        let mut sheets = StyleSheets::new();
        sheets.add(css, engine::css::Origin::Author, None);
        let Some(rule) = sheets.font_face_rules().pop() else { return false };
        let added = self.painter.add_font_face(rule, &format!("fontface:{id}"), data);
        if added {
            self.grew = true;
            self.refont = true;
        }
        added
    }

    pub fn font_remove(&mut self, id: u32) {
        self.painter.remove_font_face(&format!("fontface:{id}"));
        self.grew = true;
        self.refont = true;
    }

    // family の Web フォントの状態（paint の font_state）。family が空なら、読み込み中のものがあるか
    pub fn font_state(&mut self, family: &str, force: bool) -> u8 {
        if family.is_empty() {
            return if self.painter.fonts_pending() || !self.font_queue.is_empty() || !self.font_ids.is_empty() { 1 } else { 2 };
        }
        let state = self.painter.font_state(family, force);
        if force {
            self.want_fonts();
            self.grew = true;
            self.refont = true;
        }
        state
    }

    // 使われた Web フォントを読みに行く
    fn want_fonts(&mut self) {
        for url in self.painter.take_wanted_fonts() {
            if !self.font_queue.contains(&url) {
                self.font_queue.push(url);
            }
        }
    }

    // 並べた結果を描くページにする。何も並ばなければ false
    fn arrange(&mut self) -> bool {
        self.lay();
        self.sync();
        if self.painter.page().entries.is_empty() {
            return false;
        }
        for _ in 0..FONTS {
            if !self.load_missing() {
                break;
            }
        }
        true
    }

    // 並べ直した結果を painter に渡す（描く前に呼ぶ）
    pub fn sync(&mut self) {
        if !core::mem::take(&mut self.stale) {
            return;
        }
        let list = self.page.as_ref().and_then(|page| page.layouter.list().cloned()).unwrap_or_default();
        self.painter.set_page(list);
        (self.followers, self.followed) = self.page.as_ref().map_or_else(Default::default, |page| (page.layouter.followers(), page.layouter.scroll()));
        // 中身の変わった svg の、前の絵を捨てる
        for src in self.painter.retire_drawings() {
            self.asked.retain(|asked| *asked != src);
        }
        if self.media_visible.is_some() {
            // 操作の帯は、下のページを描き直してから重ねる
            self.painter.invalidate();
        }
        if let Some(page) = &self.page {
            let doc = page.doc.get();
            let controls: Vec<_> = doc.descendants(doc.root()).filter(|&node| has_video_controls(doc, node)).collect();
            if controls != self.controls {
                self.controls = controls;
                self.painter.invalidate();
            }
        }
        self.wanted = None;
        self.paint_selection();
    }

    // 文書の選択を変える（始まり, 終わり）。選んだ字を次の draw で塗る
    pub fn set_selection(&mut self, selection: Option<(Point, Point)>) {
        self.selection = selection;
        self.paint_selection();
    }

    fn paint_selection(&mut self) {
        let field = self.page.as_ref().zip(self.field_selection).map(|(_, (node, start, end))| select::field_ranges(self.painter.page(), node, start, end));
        let ranges = |range: Option<(Point, Point)>| match (self.page.as_ref(), range) {
            (Some(page), Some((start, end))) => select::ranges(self.painter.page(), page.doc.get(), &page.styles, start, end),
            _ => Vec::new(),
        };
        let found = ranges(self.found);
        self.selected = field.unwrap_or_else(|| ranges(self.selection));
        // 選んだ字と見つけた字を合わせて塗る
        let mut both = [&self.selected[..], &found].concat();
        both.sort_unstable();
        both.dedup_by(|next, last| {
            let joined = next.0 <= last.1;
            if joined {
                last.1 = last.1.max(next.1);
            }
            joined
        });
        self.painter.set_selection(both);
    }

    // ページの中の query を、文書の順に全部探す
    pub fn find(&mut self, query: &str) -> Vec<(Point, Point)> {
        self.sync();
        let Some(page) = self.page.as_ref() else { return Vec::new() };
        select::find(self.painter.page(), page.doc.get(), &page.styles, query)
    }

    // 見つけた所を、選んだ字のように描く
    pub fn set_found(&mut self, found: Option<(Point, Point)>) {
        if self.found != found {
            self.found = found;
            self.paint_selection();
        }
    }

    // start から end までの字の、最初の行の場所（ページの画素）
    pub fn place_of(&mut self, (start, end): (Point, Point)) -> Option<Rect> {
        self.sync();
        let page = self.page.as_ref()?;
        let list = self.painter.page();
        let &(from, to) = select::ranges(list, page.doc.get(), &page.styles, start, end).first()?;
        let (entry, x, font, first) = list.entries.iter().find_map(|e| match e.item {
            Item::Text { x, font, start, len, .. } if start <= from && from < start + len => Some((e.clone(), x, font, start)),
            _ => None,
        })?;
        let text = |a: u32, b: u32| String::from(list.text.get(a as usize..b as usize).unwrap_or(""));
        let (before, inside) = (text(first, from), text(from, to));
        let mut m = self.painter.measure();
        Some(Rect { x: x + (m.width(font, &before) >> 6), y: entry.top, w: m.width(font, &inside) >> 6, h: entry.bottom - entry.top })
    }

    // 選んで描いている字
    pub fn selected_text(&self) -> String {
        let Some(page) = self.page.as_ref() else { return String::new() };
        select::text_of(self.painter.page(), page.doc.get(), &page.styles, &self.selected)
    }

    // 変換した箱の上の点を、並べたときの位置にする
    fn placed_point(&self, x: i32, y: i32) -> (i32, i32) {
        let ratio = self.scale64() as f64 / 64.0;
        let place = self.element_at(x, y).and_then(|node| self.placement(node));
        place.and_then(|p| p.find(x as f64 / ratio, y as f64 / ratio)).map_or((x, y), |(x, y)| ((x * ratio) as i32, (y * ratio) as i32))
    }

    // ページの (x, y)（画素）に近い、選べる字の境目
    pub fn caret_at(&mut self, x: i32, y: i32) -> Option<select::Caret> {
        self.sync();
        let (x, y) = self.placed_point(x, y);
        let Screen { page, painter, .. } = self;
        let page = page.as_ref()?;
        // 描いているものと同じ並び（sync の後）
        let list = page.layouter.list()?;
        select::caret_at(list, &mut painter.measure(), page.doc.get(), &page.styles, x, y)
    }

    fn editor_lines<R>(&mut self, host: NodeId, want: Point, f: impl FnOnce(&caret::Lines, &mut dyn layout::Measure) -> Option<R>) -> Option<R> {
        self.sync();
        let Screen { page, painter, .. } = self;
        let page = page.as_ref()?;
        let list = page.layouter.list()?;
        let m = &mut painter.measure();
        let lines = caret::lines(list, m, page.doc.get(), &page.styles, &page.layouter, page.viewport.scale, host, want);
        f(&lines, m)
    }

    // 編集できる要素 host の中の、カーソルの場所（ページの画素）
    pub fn editor_caret(&mut self, host: NodeId, at: Point) -> Option<Rect> {
        self.editor_lines(host, at, |lines, m| lines.caret(m, at))
    }

    // 同じく、(x, y) に近い字の境目（空の行も）
    pub fn editor_at(&mut self, host: NodeId, x: i32, y: i32) -> Option<select::Caret> {
        let (x, y) = self.placed_point(x, y);
        self.editor_lines(host, (host, 0), |lines, m| lines.at(m, x, y))
    }

    // 同じく、at のカーソルを行をまたいで動かした先
    pub fn editor_step(&mut self, host: NodeId, at: Point, step: caret::Step, x: i32) -> Option<Point> {
        self.editor_lines(host, at, |lines, m| {
            let from = lines.caret(m, at)?;
            lines.step(m, from, step, x)
        })
    }

    // 同じく、文字のノードの from から to までの、行ごとの場所
    pub fn editor_span(&mut self, host: NodeId, node: NodeId, from: u32, to: u32) -> Vec<Rect> {
        self.editor_lines(host, (node, from), |lines, m| Some(lines.span(m, node, from, to))).unwrap_or_default()
    }

    // node の字の色
    pub fn text_color(&self, node: NodeId) -> u32 {
        let el = self.doc().and_then(|doc| if doc.kind(node) == NodeKind::Element { Some(node) } else { doc.parent(node) });
        let style = self.page.as_ref().zip(el).and_then(|(page, el)| page.styles.get(el));
        style.map_or(0xff00_0000, |s| {
            let (r, g, b, _) = s.text.color.rgba();
            0xff00_0000 | u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)
        })
    }

    // node の中身が見えている所（スクロールする祖先の箱の中。ページの画素）
    pub fn visible(&self, node: NodeId) -> [i32; 4] {
        let mut out = [i32::MIN / 4, i32::MIN / 4, i32::MAX / 2, i32::MAX / 2];
        let mut at = Some(node);
        while let Some(n) = at {
            if let Some((s, r)) = self.scroller(n).zip(self.rect(n)) {
                let (x0, y0) = (out[0].max(r.x + s.border.0), out[1].max(r.y + s.border.1));
                let (x1, y1) = ((out[0] + out[2]).min(r.x + s.border.0 + s.view.0), (out[1] + out[3]).min(r.y + s.border.1 + s.view.1));
                out = [x0, y0, (x1 - x0).max(0), (y1 - y0).max(0)];
            }
            at = self.doc().and_then(|doc| doc.flat_parent(n));
        }
        out
    }

    // 入力欄と、その字の場所
    pub fn fields(&mut self) -> Vec<(NodeId, Place)> {
        self.sync();
        let Screen { page, painter, .. } = self;
        let Some(page) = page.as_ref() else { return Vec::new() };
        let Some(list) = page.layouter.list() else { return Vec::new() };
        crate::field::places(list, &mut painter.measure(), page.doc.get(), &page.styles, page.viewport.scale, |node| page.layouter.rect(node))
    }

    // 入力欄の中で選んでいる字（UTF-16 の範囲）
    pub fn set_field_selection(&mut self, selection: Option<(NodeId, u32, u32)>) {
        if self.field_selection != selection {
            self.field_selection = selection;
            self.paint_selection();
        }
    }

    // node の user-select が none でないか
    pub fn selectable(&self, node: NodeId) -> bool {
        self.page.as_ref().is_some_and(|page| select::selectable(page.doc.get(), &page.styles, node))
    }

    // user-select: all でまとめて選ぶ要素
    pub fn all_root(&self, node: NodeId) -> Option<NodeId> {
        self.page.as_ref().and_then(|page| select::all_root(page.doc.get(), &page.styles, node))
    }

    // node を含む段落の中身
    pub fn paragraph(&self, node: NodeId) -> (Point, Point) {
        match self.page.as_ref() {
            Some(page) => select::paragraph(page.doc.get(), &page.styles, node),
            None => ((node, 0), (node, 0)),
        }
    }

    // doc を、幅 width・高さ height（画素）の範囲に並べる。並べられなければ doc を返す
    // scale は倍率（%）。script は JS のエンジンを使うページ、scripting はページのスクリプトも動かすページ
    pub fn layout(&mut self, doc: Doc, base: &Url, width: i32, height: i32, scale: u32, script: bool, scripting: bool) -> Result<(), Doc> {
        let scale = 64 * scale / 100; // CSS の 1px が何画素か（1/64 単位）
        let env = Env { width: width as u32 * 64 / scale, height: height as u32 * 64 / scale, scale, scripting, ..Env::default() };
        let mut cache = style::Cache::new();
        let extra = if self.kit { crate::kit::STYLE } else { "" };
        let mut sheets = Box::new(style::fresh(doc.get(), scripting, extra));
        let mut parts = style::Parts::default();
        if !self.inner {
            net::forget_sheets();
        }
        doc.update_sheets(&mut sheets, &mut parts, base, &self.context, &mut cache);
        // 出したあとで増えたスタイルシートは、待たずに取る
        parts.later = Some(style::Later::default());
        let cascade = cascade_of(&sheets, &env);
        let states = States::default();
        let faces = font_faces(&sheets, base);
        self.painter.set_font_faces(faces.clone());
        let styles = cascade.with_dims(&mut layout::font_dims(&mut self.painter.measure(), scale as i32), |c| c.compute_moving(doc.get(), &states, crate::live::now_ms(), None));
        self.painter.forget_images();
        if !self.inner {
            net::forget_pictures();
        }
        self.asked.clear();
        self.wanted = None;
        self.loads.clear();
        self.last = None;
        self.grew = false;
        self.fitted = false;
        self.relayout = false;
        let viewport = Viewport { width, height, scale: scale as i32 };
        let mut layouter = Layouter::new();
        layouter.bars = true;
        self.selection = None;
        self.page = Some(Loaded { cascade: Some(cascade), sheets, parts, faces, cache, styles, states, layouter, doc, base: base.clone(), viewport, env, time: crate::live::now_ms() });
        if let Some(page) = self.page.as_mut() {
            page.doc.get_mut().take_changes(); // 並べる前の変更は、もう入っている
        }
        self.stop_images();
        // JS のページは、まだ何も並ばなくても（後からスクリプトが作る）そのまま出す
        if !self.arrange() && !script {
            return Err(match self.page.take() {
                Some(page) => {
                    let Loaded { doc, .. } = page;
                    doc
                }
                None => Doc::Own(engine::parse(b"")),
            });
        }
        Ok(())
    }

    // 画面の大きさ（画素）が変わった。メディアクエリも含めて、スタイルから並べ直す
    pub fn resize(&mut self, width: i32, height: i32) {
        let Some(page) = self.page.as_mut() else { return };
        if (page.viewport.width, page.viewport.height) == (width, height) {
            return;
        }
        let scale = page.viewport.scale.max(1) as u32;
        page.viewport = Viewport { width, height, ..page.viewport };
        page.env.width = width as u32 * 64 / scale;
        page.env.height = height as u32 * 64 / scale;
        restyle(page, &mut self.painter);
        page.layouter.reset();
        self.lay();
        self.updated = true;
        self.wanted = None;
        self.painter.invalidate();
    }

    // アニメーションの時刻を進める。動いていれば次の refresh で画面に入る
    pub fn advance(&mut self) {
        let now = crate::live::now_ms();
        let Some(page) = self.page.as_mut() else { return };
        if now - page.time >= crate::live::FRAME_MS {
            page.time = now;
            page.styles.set_time(now);
        }
    }

    // アニメーションとトランジションの始まりや終わり（JS に伝える）
    pub fn take_motion_events(&mut self) -> Vec<MotionEvent> {
        self.page.as_mut().map_or_else(Vec::new, |page| page.styles.take_motion_events())
    }

    // DOM の変更を、スタイルと並びに入れる（変わった所だけ）。変わっていれば true
    pub fn refresh(&mut self) -> bool {
        let relayout = core::mem::take(&mut self.relayout);
        let refont = core::mem::take(&mut self.refont);
        let Some(page) = self.page.as_mut() else { return false };
        let restate = core::mem::take(&mut self.restate);
        let mut changes = page.doc.get_mut().take_changes();
        page.sync_spans();
        let moving = page.styles.due();
        // 待たずに取っていたスタイルシートが届いた
        let arrived = page.parts.later.as_mut().is_some_and(style::Later::poll);
        if changes.is_empty() && !relayout && !restate && !moving && !refont && !arrived {
            return false;
        }
        if changes.sheets || arrived {
            // スタイルシートが増えた・減った・変わった。変わった所だけ解析し直す（取ってきたものは覚えている）
            page.cascade = None; // sheets を直す前に、借りているものを捨てる
            let extra = if self.kit { crate::kit::STYLE } else { "" };
            let mut whole = false;
            if style::bloated(&page.sheets) {
                // 外した分が溜まったので、古いものを先に捨てて作り直す
                page.sheets = Box::new(style::fresh(page.doc.get(), page.env.scripting, extra));
                let later = page.parts.later.take();
                page.parts = style::Parts::default();
                page.parts.later = later;
                whole = true;
            }
            page.doc.update_sheets(&mut page.sheets, &mut page.parts, &page.base, &self.context, &mut page.cache);
            let faces = font_faces(&page.sheets, &page.base);
            if faces != page.faces {
                page.faces = faces.clone();
                self.painter.set_font_faces(faces);
                whole = true;
            }
            // 読めたフォントで ch などが変わるときは、変わったシートに関係のない要素も計算し直す
            whole |= refont && page.styles.uses_font_units();
            changes.sheets = true;
            if whole {
                restyle(page, &mut self.painter);
                page.layouter.reset();
            } else {
                // スタイルが変わった要素だけを並べ直す
                page.cascade = Some(cascade_of(&page.sheets, &page.env));
                page.update_styles(&mut self.painter, &changes);
            }
        } else if refont && page.styles.uses_font_units() {
            // 読めたフォントで ch などが変わる
            restyle(page, &mut self.painter);
            page.layouter.reset();
        } else {
            page.update_styles(&mut self.painter, &changes);
        }
        if relayout {
            page.layouter.reset();
        }
        self.lay();
        // 並べて分かった大きさで、スクロールに合わせるものを進める
        if let Some(page) = self.page.as_mut()
            && page.sync_spans()
        {
            let changes = page.doc.get_mut().take_changes();
            page.update_styles(&mut self.painter, &changes);
            self.lay();
        }
        self.updated = true;
        true
    }

    // 前に聞かれてから、並べ直したか（JS が箱を読んだときにも並べ直すので、refresh の返り値では分からない）
    pub fn take_updated(&mut self) -> bool {
        core::mem::take(&mut self.updated)
    }

    // :hover・:active・:focus・:target の要素を伝える（次の refresh でスタイルに入る）
    pub fn set_states(&mut self, hover: Option<NodeId>, active: Option<NodeId>, focus: Option<NodeId>, target: Option<NodeId>) {
        let Some(page) = self.page.as_mut() else { return };
        let states = States { hover, active, focus, target };
        if states != page.states {
            page.states = states;
            self.restate = true;
        }
    }

    // 1 CSS px が何画素か（1/64 単位）
    pub fn scale64(&self) -> i32 {
        self.page.as_ref().map_or(64, |page| page.viewport.scale.max(1))
    }

    // 要素の箱（ページの左上からの画素）。行内の要素は、行ごとの箱を囲む長方形
    pub fn rect(&self, node: NodeId) -> Option<Rect> {
        let page = self.page.as_ref()?;
        page.layouter.bounds(page.doc.get(), node)
    }

    // 変換した箱の、置いた位置から見える位置への写し方（ページの左上からの CSS px）
    pub fn placement(&self, node: NodeId) -> Option<layout::Placement> {
        let page = self.page.as_ref()?;
        page.layouter.placement(page.doc.get(), &page.styles, node)
    }

    // 変換した後の、見えている所を囲む長方形（ページの左上からの画素）
    pub fn seen(&self, node: NodeId) -> Option<Rect> {
        self.shown(node, self.rect(node)?)
    }

    // node の中で rect に置いたものの、変換した後の場所を囲む長方形
    fn shown(&self, node: NodeId, rect: Rect) -> Option<Rect> {
        let Some(place) = self.placement(node) else { return Some(rect) };
        let ratio = self.scale64() as f64 / 64.0;
        let (x0, y0, x1, y1) = (rect.x, rect.y, rect.x + rect.w, rect.y + rect.h);
        let mut out: Option<[f64; 4]> = None;
        for (x, y) in [(x0, y0), (x1, y0), (x0, y1), (x1, y1)] {
            let (x, y) = place.show(x as f64 / ratio, y as f64 / ratio)?;
            let [a, b, c, d] = out.unwrap_or([x, y, x, y]);
            out = Some([a.min(x), b.min(y), c.max(x), d.max(y)]);
        }
        let [a, b, c, d] = out?.map(|v| (v * ratio + if v < 0.0 { -0.5 } else { 0.5 }) as i32);
        Some(Rect { x: a, y: b, w: c - a, h: d - b })
    }

    // node を切り抜く、祖先の overflow の箱の内側。なければ None
    pub fn clip(&self, node: NodeId) -> Option<Rect> {
        const FAR: i32 = 1 << 20;
        let page = self.page.as_ref()?;
        let doc = page.doc.get();
        let mut position = page.styles.used(node)?.boxs.position;
        let mut top = doc.top_layer(node).is_some();
        let mut out: Option<Rect> = None;
        for n in core::iter::successors(doc.flat_parent(node), |&n| doc.flat_parent(n)) {
            // トップレイヤーの箱は、祖先に切り抜かれない
            if top && position != Position::Static {
                break;
            }
            let Some(style) = page.styles.used(n) else { break };
            // 包含ブロックより内側の祖先は、切り抜かない
            let holds = layout::holds_fixed(style);
            if position == Position::Fixed && !holds || position == Position::Absolute && !holds && style.boxs.position == Position::Static {
                continue;
            }
            position = style.boxs.position;
            top = doc.top_layer(n).is_some();
            let shows = [style.boxs.overflow_x, style.boxs.overflow_y].map(|overflow| overflow == Overflow::Visible);
            if shows == [true; 2] || page.layouter.is_viewport(n) {
                continue;
            }
            let Some(r) = page.layouter.rect(n) else { continue };
            // 枠線の内側。はみ出してよい向きは切り抜かない
            let [t, right, b, l] = style.border.width.map(|w| (w as f64 * page.viewport.scale as f64 / 4096.0 + 0.5) as i32);
            let (x, w) = if shows[0] { (r.x - FAR, r.w + 2 * FAR) } else { (r.x + l, r.w - l - right) };
            let (y, h) = if shows[1] { (r.y - FAR, r.h + 2 * FAR) } else { (r.y + t, r.h - t - b) };
            let inner = Rect { x, y, w, h };
            let Some(inner) = self.shown(n, inner) else { continue };
            out = Some(out.map_or(inner, |o| {
                let (x, y) = (o.x.max(inner.x), o.y.max(inner.y));
                Rect { x, y, w: ((o.x + o.w).min(inner.x + inner.w) - x).max(0), h: ((o.y + o.h).min(inner.y + inner.h) - y).max(0) }
            }));
        }
        out
    }

    // 行内の要素の箱。行ごとに 1 つ
    pub fn inline_rects(&self, node: NodeId) -> Vec<Rect> {
        self.page.as_ref().map_or(Vec::new(), |page| page.layouter.inline_rects(page.doc.get(), node))
    }

    // 部品より手前に出るもの。z-index が正の、位置を決めた要素ごとに（要素, z-index, その中で色を塗る要素の場所）
    pub fn layers(&self) -> Vec<(NodeId, i32, Vec<Rect>)> {
        let Some(page) = self.page.as_ref() else { return Vec::new() };
        let doc = page.doc.get();
        let mut out = Vec::new();
        for n in doc.flat_descendants(doc.root()) {
            let Some(style) = page.styles.get(n) else { continue };
            let Some(z) = style.boxs.z_index.filter(|&z| z > 0) else { continue };
            if style.boxs.position == engine::css::Position::Static {
                continue;
            }
            let painted = |m: NodeId| {
                let rect = page.layouter.rect(m).filter(|r| r.w > 0 && r.h > 0)?;
                (page.styles.get(m)?.border.background_color.rgba().3 > 0).then_some(rect)
            };
            let rects: Vec<Rect> = core::iter::once(n).chain(doc.flat_descendants(n)).filter_map(painted).collect();
            if !rects.is_empty() {
                out.push((n, z, rects));
            }
        }
        out
    }

    // ページの (x, y)（画素）にある、いちばん手前の要素
    pub fn element_at(&self, x: i32, y: i32) -> Option<NodeId> {
        let page = self.page.as_ref()?;
        page.layouter.element_at(page.doc.get(), &page.styles, x, y)
    }

    // element_at と同じ。svg の中なら、その点にある図形
    pub fn target_at(&mut self, x: i32, y: i32) -> Option<NodeId> {
        let node = self.element_at(x, y)?;
        Some(self.shapes_at(node, x, y).first().copied().unwrap_or(node))
    }

    // その点にある要素と、svg の中の図形。手前から
    pub fn targets_at(&mut self, x: i32, y: i32) -> Vec<NodeId> {
        let Some(page) = self.page.as_ref() else { return Vec::new() };
        let mut out = Vec::new();
        for node in page.layouter.elements_at(page.doc.get(), &page.styles, x, y) {
            out.extend(self.shapes_at(node, x, y));
            out.push(node);
        }
        out
    }

    // svg 要素 node の、その点にある図形
    fn shapes_at(&mut self, node: NodeId, x: i32, y: i32) -> Vec<NodeId> {
        let Some((shapes, (left, top))) = self.svg_shapes(node) else { return Vec::new() };
        let zoom = self.zoom(node);
        let ratio = self.scale64() as f64 / 64.0;
        let mut at = (x as f64 / ratio, y as f64 / ratio);
        if let Some(place) = self.placement(node) {
            let Some(found) = place.find(at.0, at.1) else { return Vec::new() };
            at = found;
        }
        let hits = self.painter.svg_hits(&shapes.text, ((at.0 - left) / zoom) as f32, ((at.1 - top) / zoom) as f32);
        let Some(styles) = self.page.as_ref().map(|page| &page.styles) else { return Vec::new() };
        let open = |n: &NodeId| styles.get(*n).is_none_or(|st| st.text.pointer_events != engine::css::PointerEvents::None);
        hits.into_iter().filter_map(|i| shapes.order.get(i).copied()).filter(open).collect()
    }

    // svg 要素の中身の座標と外接矩形。中身の左上（ページの左上からの CSS px）も返す
    pub fn svg_shapes(&mut self, node: NodeId) -> Option<(Rc<SvgShapes>, (f64, f64))> {
        let page = self.page.as_ref()?;
        if page.doc.get().namespace(node) != engine::Namespace::Svg {
            return None;
        }
        let rect = page.layouter.rect(node)?;
        let ratio = page.viewport.scale as f64 / 64.0;
        let border = self.box_info(node).0;
        let zoom = self.zoom(node);
        let [top, right, bottom, left] = ["padding-top", "padding-right", "padding-bottom", "padding-left"].map(|name| {
            self.computed(node, "", name).strip_suffix("px").and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0) * zoom
        });
        let (x, y) = (rect.x as f64 / ratio + border[3] + left, rect.y as f64 / ratio + border[0] + top);
        let kept = match self.svgs.iter().find(|(n, _)| *n == node) {
            Some((_, shapes)) => shapes.clone(),
            None => {
                let (w, h) = (rect.w as f64 / ratio - border[1] - border[3] - left - right, rect.h as f64 / ratio - border[0] - border[2] - top - bottom);
                let Screen { page, painter, .. } = self;
                let page = page.as_ref()?;
                let (text, order) = layout::svg_markup(page.doc.get(), &page.styles, &mut painter.measure(), node, (w.max(0.0) / zoom) as f32, (h.max(0.0) / zoom) as f32)?;
                let mut items = painter.svg_geometry(&text);
                items.iter_mut().flatten().for_each(|item| item.screen = item.screen.map(|v| v * zoom as f32));
                let shapes = Rc::new(SvgShapes { text, order, items });
                self.svgs.push((node, shapes.clone()));
                shapes
            }
        };
        Some((kept, (x, y)))
    }

    // ページのスクロール位置（画素）。fixed や sticky の箱を合わせる。動いた箱があれば true
    pub fn set_scroll(&mut self, at: (i32, i32)) -> bool {
        let Some(page) = self.page.as_mut() else { return false };
        let shifts = page.layouter.set_scroll(at);
        if page.sync_spans() {
            return self.refresh();
        }
        if !self.stale && self.follow(at) {
            self.paint_selection();
        }
        !shifts.is_empty()
    }

    // painter の並びを、スクロール位置に合わせる。動いた箱があれば true
    fn follow(&mut self, at: (i32, i32)) -> bool {
        if core::mem::replace(&mut self.followed, at) == at {
            return false;
        }
        let shifts = self.followers.set_scroll(at);
        if shifts.is_empty() {
            return false;
        }
        self.painter.shift(&shifts);
        true
    }

    // スクリプトの実行中に、最後に描いた並びのまま scroll へ動かして描く。文書や並びの変更は、まだ見せない。
    // over は、前に描いた後で上に重ねたものの場所
    pub fn draw_moved(&mut self, pixels: &mut [u32], width: usize, area: [i32; 4], scroll: (i32, i32), over: &[[i32; 4]]) -> Option<[i32; 4]> {
        for &rect in over {
            self.overlaid(rect);
        }
        self.follow(scroll);
        self.feed_live(false);
        let area = Rect { x: area[0], y: area[1], w: area[2], h: area[3] };
        self.painter.draw(pixels, width, area, scroll, None).map(|rect| [rect.x, rect.y, rect.w, rect.h])
    }

    // 利用者がページを (横, 縦) にスクロールできない
    pub fn locked(&self) -> (bool, bool) {
        self.page.as_ref().and_then(|page| page.layouter.list()).map_or((false, false), |list| (list.locked_across, list.locked))
    }

    // ページ全体が縦書きか
    pub fn sideways(&self) -> bool {
        self.page.as_ref().is_some_and(|page| page.layouter.sideways())
    }

    // ページの左端と右端（画素）
    pub fn sides(&self) -> (i32, i32) {
        self.page.as_ref().map_or((0, 0), |page| page.layouter.sides())
    }

    // 中でスクロールする箱の様子（画素）
    pub fn scroller(&self, node: NodeId) -> Option<Scroller> {
        self.page.as_ref()?.layouter.scroller(node)
    }

    // 箱の中を (x, y)（画素）までスクロールする。動けば true
    pub fn scroll_node(&mut self, node: NodeId, x: i32, y: i32) -> bool {
        self.refresh();
        let moved = self.page.as_mut().is_some_and(|page| page.layouter.scroll_node(node, (x, y)));
        if moved {
            self.lay();
            self.updated = true;
        }
        moved
    }

    // node から外へ、(dx, dy) の向きに利用者が動かせる、いちばん近い箱
    pub fn scroller_from(&self, node: NodeId, dx: i32, dy: i32) -> Option<NodeId> {
        let page = self.page.as_ref()?;
        let doc = page.doc.get();
        let room = |at: i32, min: i32, max: i32, by: i32| by > 0 && at < max || by < 0 && at > min;
        let mut next = Some(node);
        while let Some(n) = next {
            if let Some(s) = page.layouter.scroller(n)
                && (s.user.0 && room(s.at.0, s.min.0, s.max.0, dx) || s.user.1 && room(s.at.1, s.min.1, s.max.1, dy))
            {
                return Some(n);
            }
            next = doc.flat_parent(n);
        }
        None
    }

    // (x, y)（ページの画素）にあるつまみの (箱, 縦か)
    pub fn thumb_at(&self, x: i32, y: i32) -> Option<(NodeId, bool)> {
        let page = self.page.as_ref()?;
        let doc = page.doc.get();
        let near = page.viewport.scale / 16;
        let mut next = self.element_at(x, y);
        while let Some(n) = next {
            if let (Some(s), Some(r)) = (page.layouter.scroller(n), page.layouter.rect(n)) {
                let (x, y) = (x - r.x - s.border.0, y - r.y - s.border.1);
                for (vertical, thumb) in [false, true].into_iter().zip(s.thumbs(page.viewport.scale)) {
                    if thumb.is_some_and(|t| x >= t.x - near && x < t.x + t.w + near && y >= t.y - near && y < t.y + t.h + near) {
                        return Some((n, vertical));
                    }
                }
            }
            next = doc.flat_parent(n);
        }
        None
    }

    // 段に分かれた箱の、つないだ大きさ（画素）
    pub fn unbroken(&self, node: NodeId) -> Option<(i32, i32)> {
        self.page.as_ref()?.layouter.unbroken(node)
    }

    // 枠の外側の左上から、はみ出した中身の右端と下端まで（画素）
    pub fn extent(&self, node: NodeId) -> Option<(i32, i32)> {
        self.page.as_ref()?.layouter.extent(node)
    }

    // 計算済みスタイルの値（getComputedStyle）。分からないものは空
    pub fn computed(&mut self, node: NodeId, pseudo: &str, name: &str) -> String {
        let Some(page) = self.page.as_mut() else { return String::new() };
        if page.styles.get(node).is_none()
            && let Some(cascade) = page.cascade.as_ref()
        {
            let scale = page.viewport.scale;
            cascade.with_dims(&mut layout::font_dims(&mut self.painter.measure(), scale), |c| c.reveal(&mut page.styles, page.doc.get(), node));
        }
        layout::computed_style(&page.layouter, page.doc.get(), &page.styles, &page.sheets, page.viewport, node, pseudo, name)
    }

    // 祖先の分も掛けた CSS の zoom
    pub fn zoom(&self, node: NodeId) -> f64 {
        self.page.as_ref().map_or(1.0, |page| f64::from(page.styles.zoom(node)) / 65536.0)
    }

    // 枠線の太さ（上・右・下・左。CSS px）と、position の (static でない, fixed)
    pub fn box_info(&self, node: NodeId) -> ([f64; 4], (bool, bool, bool)) {
        let Some(style) = self.page.as_ref().and_then(|page| page.styles.used(node)) else { return ([0.0; 4], (false, false, false)) };
        let border = style.border.width.map(|w| w as f64 / 64.0);
        let position = format!("{:?}", style.boxs.position);
        (border, (position != "Static", position == "Fixed", layout::holds_fixed(style)))
    }

    // 動画のフレームを差し替える（次の draw で出す）
    pub fn set_frame(&mut self, node: NodeId, frame: VideoFrame) {
        match self.videos.iter_mut().find(|video| video.node == node) {
            Some(video) => {
                video.frame = frame;
                video.fresh = true;
            }
            None => {
                let converter = frame.converter(PixelLayout::XRGB);
                self.videos.push(Video { node, frame, converter, size: (0, 0), natural: (0, 0), fresh: true });
            }
        }
    }

    // canvas の絵が変わった
    pub fn set_canvas(&mut self, node: NodeId, width: usize, height: usize, pixels: Vec<u32>) {
        self.set_live(node, width, height, pixels, false);
    }

    // canvas か iframe の絵。大きさが 0 なら外す
    pub fn set_live(&mut self, node: NodeId, width: usize, height: usize, pixels: Vec<u32>, opaque: bool) {
        if !self.canvases.contains(&node) {
            self.canvases.push(node);
        }
        let name = layout::live_image(node);
        if width == 0 || height == 0 {
            self.painter.remove_image(&name);
            self.painter.invalidate();
        } else {
            self.painter.add_image(&name, paint::Image { pixels, width: width as u32, height: height as u32, natural: (0, 0), opaque });
        }
        self.canvas_dirty = true;
    }

    // set_live で渡した不透明な絵の parts だけを、change で書き換える。同じ大きさの絵がなければ false
    pub fn change_live(&mut self, node: NodeId, width: usize, height: usize, parts: &[Rect], change: impl FnOnce(&mut [u32])) -> bool {
        let done = self.painter.change_image(&layout::live_image(node), (width as u32, height as u32), parts, change);
        self.canvas_dirty |= done;
        done
    }

    // iframe の中身を置いた場所（ページの座標の画素。変換する前）
    pub fn frame_rects(&self) -> Vec<(NodeId, Rect)> {
        let Some(page) = self.page.as_ref() else { return Vec::new() };
        let list = self.painter.page();
        let doc = page.doc.get();
        let mut out = Vec::new();
        for entry in &list.entries {
            let Item::Image { rect, image, .. } = entry.item else { continue };
            let Some(node) = list.images.get(image as usize).and_then(|name| name.strip_prefix('\0')).and_then(|n| n.parse().ok()) else { continue };
            let node = NodeId::from_index(node);
            if doc.is_alive(node) && doc.is_html(node, engine::names::IFRAME) {
                out.push((node, rect));
            }
        }
        out
    }

    // 地の色が透けているか
    pub fn clear_ground(&self) -> bool {
        self.painter.page().canvas >> 24 != 255
    }

    // ページの下の色を変える。次は全部描き直す
    pub fn set_ground(&mut self, color: u32) {
        self.painter.set_ground(color);
    }

    // 並べ直さずに描ける、動画の新しいフレームがある
    pub fn has_fresh_video(&self) -> bool {
        self.videos.iter().any(|video| video.fresh && natural(&video.frame) == video.natural)
    }

    // 新しいフレームが届いた動画か、絵が変わった canvas がある
    pub fn has_fresh_frame(&self) -> bool {
        self.media_dirty || self.videos.iter().any(|video| video.fresh) || self.canvas_dirty
    }

    pub fn set_media_states(&mut self, states: Vec<(NodeId, ControlState)>) {
        if self.media_states != states {
            self.media_states = states;
            self.media_dirty |= self.media_visible.is_some();
        }
    }

    fn media_scale(&self) -> i32 {
        (self.scale64() * 100 / 64).clamp(25, 400)
    }

    fn media_bar(&self, node: NodeId) -> Option<Bar> {
        let page = self.page.as_ref()?;
        if !has_video_controls(page.doc.get(), node) || page.styles.get(node)?.text.visibility != engine::css::Visibility::Visible {
            return None;
        }
        let r = self.seen(node)?;
        Bar::new(ui::Rect::new(r.x, r.y, r.w, r.h), self.media_scale())
    }

    pub fn media_node_at(&self, at: ui::Point) -> Option<NodeId> {
        if self.controls.is_empty() {
            return None;
        }
        let node = self.element_at(at.x, at.y)?;
        self.media_bar(node).map(|_| node)
    }

    pub fn media_hit(&self, at: ui::Point) -> Option<(NodeId, Part)> {
        self.media_visible?;
        let node = self.media_node_at(at)?;
        self.media_part(node, at).map(|part| (node, part))
    }

    pub fn media_part(&self, node: NodeId, at: ui::Point) -> Option<Part> {
        (self.media_visible == Some(node)).then_some(())?;
        self.media_bar(node)?.hit(at)
    }

    pub fn has_media_controls(&self) -> bool {
        !self.controls.is_empty()
    }

    pub fn media_position(&self, node: NodeId, x: i32) -> Option<f64> {
        self.media_bar(node)?.fraction(x)
    }

    pub fn visible_media(&self) -> Option<NodeId> {
        self.media_visible
    }

    pub fn media_visibility(&mut self, node: Option<NodeId>) -> bool {
        let node = node.filter(|&node| self.media_bar(node).is_some());
        if self.media_visible != node {
            if self.media_visible.is_some() {
                // バーの下の映像を、停止中でも描き戻す。
                self.painter.invalidate();
            }
            self.media_visible = node;
            self.media_dirty = true;
        }
        node.is_some()
    }

    pub fn media_pointer(&mut self, hover: Option<(NodeId, Part)>, pressed: Option<(NodeId, Part)>, scrub: Option<(NodeId, f64)>) {
        if self.media_hover != hover || self.media_pressed != pressed || self.media_scrub != scrub {
            self.media_hover = hover;
            self.media_pressed = pressed;
            self.media_scrub = scrub;
            self.media_dirty |= self.media_visible.is_some();
        }
    }

    fn draw_media_controls(&mut self, pixels: &mut [u32], stride: usize, area: Rect, scroll: (i32, i32)) -> Option<[i32; 4]> {
        let scale = self.media_scale();
        let focus = self.page.as_ref()?.states.focus;
        let node = self.media_visible?;
        let bar = self.media_bar(node)?.translated(area.x - scroll.0, area.y - scroll.1);
        let rows = pixels.len() / stride.max(1);
        let clip = ui::Rect::new(area.x, area.y, area.w, area.h)
            .intersect(ui::Rect::new(0, 0, stride as i32, rows as i32));
        let changed = bar.bounds.intersect(clip);
        if changed.w == 0 || changed.h == 0 {
            return None;
        }
        let look = video_controls::look(&mut self.media_fonts, scale)?;
        let mut canvas = ui::Canvas::with_stride(pixels, stride, rows, stride, &mut self.media_fonts, look);
        canvas.set_clip(clip);
        let state = self.media_states.iter().find(|(id, _)| *id == node).map(|(_, state)| *state);
        let hover = self.media_hover.filter(|(id, _)| *id == node).map(|(_, part)| part);
        let pressed = self.media_pressed.filter(|(id, _)| *id == node).map(|(_, part)| part);
        let scrub = self.media_scrub.filter(|(id, _)| *id == node).map(|(_, pos)| pos);
        bar.draw(&mut canvas, state, hover, pressed, scrub, focus == Some(node));
        Some([changed.x, changed.y, changed.w, changed.h])
    }

    // 届いたフレームを、置く大きさの画素にして painter に渡す。文書から消えたものは捨てる
    // 動画のフレームを絵にする。settled でなければ、最後に描いた並びに出せるものだけ
    fn feed_live(&mut self, settled: bool) {
        let Screen { videos, canvases, page, painter, fitted, .. } = self;
        let Some(page) = page.as_mut() else { return };
        let mut keep = |node: NodeId| {
            let alive = page.doc.get().is_alive(node);
            if !alive {
                painter.remove_image(&layout::live_image(node));
            }
            alive
        };
        if settled {
            canvases.retain(|&node| keep(node));
            videos.retain(|video| keep(video.node));
        }
        for video in videos.iter_mut() {
            let natural = natural(&video.frame);
            if video.frame.width < 2 || video.frame.height < 2 || natural.0 == 0 {
                continue;
            }
            let name = layout::live_image(video.node);
            let list = painter.page();
            let size = list.entries.iter().find_map(|entry| match entry.item {
                Item::Image { rect, image, .. } if list.images.get(image as usize) == Some(&name) => Some((rect.w.max(1) as usize, rect.h.max(1) as usize)),
                _ => None,
            });
            // 大きさが分かるまでは 1 画素だけ渡して、並べ直してもらう
            let known = video.natural == natural;
            if !known && !settled {
                continue;
            }
            let size = size.filter(|_| known).unwrap_or((1, 1));
            if !video.fresh && video.size == size {
                continue;
            }
            video.fresh = false;
            let mut pixels = painter.take_pixels(&name);
            pixels.resize(size.0 * size.1, 0);
            video.converter.convert(&video.frame.yuv(), &mut pixels, size.0, size.0, size.1, Filter::Nearest);
            (video.size, video.natural) = (size, natural);
            if !known {
                page.layouter.mark(video.node);
                *fitted = true;
            }
            painter.add_frame(&name, pixels, (size.0 as u32, size.1 as u32), natural);
        }
    }

    // 縦が scroll から height（画素）の範囲と、その下 AHEAD 画面ぶんにある画像のうち、読み始めていないものを、
    // 読む順（見えている画像が先）に待たせる。待たせていたもので範囲から外れたものは捨てる
    pub fn want(&mut self, scroll: i32, height: i32) {
        self.sync(); // 並べ直した後の画像を選ぶ（描く直前まで待つと、毎フレーム変わる svg が 1 歩遅れて、ずっと出ない）
        if self.wanted.replace((scroll, height)) == Some((scroll, height)) {
            return;
        }
        let list = self.painter.page();
        let missing: Vec<&str> = self.painter.missing_images().collect();
        let (mut shown, mut ahead): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
        for (at, entry) in list.entries.iter().enumerate() {
            let image = match entry.item {
                Item::Image { rect, image, .. } | Item::Mask { rect, image, .. } if rect.w > 0 && rect.h > 0 => image,
                Item::ImageSize { image } => image,
                _ => continue,
            };
            let (top, bottom) = list.image_range(at);
            if top >= scroll + height * (1 + AHEAD) || bottom <= scroll {
                continue;
            }
            let Some(src) = list.images.get(image as usize) else {
                continue;
            };
            if !missing.contains(&src.as_str()) || self.asked.contains(src) || shown.contains(src) || ahead.contains(src) {
                continue;
            }
            if top < scroll + height {
                shown.push(src.clone());
            } else {
                ahead.push(src.clone());
            }
        }
        shown.append(&mut ahead);
        shown.sort_by_key(|src| !src.starts_with("data:")); // 通信の要らないものが先
        shown.reverse(); // pending は後ろから読む
        self.pending = shown;
    }

    // まだ読み終えていない画像の数
    pub fn images_left(&self) -> usize {
        self.pending.len() + self.font_queue.len() + self.page.as_ref().and_then(|page| page.parts.later.as_ref()).map_or(0, style::Later::len) + self.batch.len() + self.ready.len() + self.refetch.len() + self.painter.redo_len()
    }

    // 次に advance か load_images が要るまでの時間（ms）
    pub fn rest(&self) -> f64 {
        let now = crate::live::now_ms();
        let motion = self.page.as_ref().map_or(f64::INFINITY, |page| {
            page.styles.next_frame().map_or(f64::INFINITY, |next| next.max(page.time + crate::live::FRAME_MS) - now)
        });
        let queued = !(self.pending.is_empty() && self.font_queue.is_empty() && self.refetch.is_empty()) && self.batch.len() < net::MAX_IMAGES;
        let images = match self.images_left() {
            0 => f64::INFINITY,
            _ if self.hold => net::REST_MS,
            _ if !self.ready.is_empty() || queued || self.painter.redo_len() > 0 => 0.0,
            _ => net::REST_MS,
        };
        motion.min(images)
    }

    // 次に読む画像が、通信の要らないものか
    pub fn next_inline(&self) -> bool {
        let inline = |src: &String| src.starts_with("data:");
        self.refetch.last().or(self.pending.last()).is_some_and(inline)
    }

    // 届いている画像をまとめて画素にしてから、並べ直す
    pub fn needs_settle(&self) -> bool {
        (self.grew || self.fitted) && self.ready.is_empty()
    }

    // 今のページを捨てる。次のページを作る前に呼ぶ
    pub fn clear(&mut self) {
        self.page = None;
        self.absent.clear();
        self.selection = None;
        self.field_selection = None;
        self.found = None;
        self.selected.clear();
        self.stale = false;
        self.videos = Vec::new();
        self.svgs = Vec::new();
        self.controls.clear();
        self.media_states.clear();
        self.media_visible = None;
        self.media_hover = None;
        self.media_pressed = None;
        self.media_scrub = None;
        self.media_dirty = false;
        self.canvases = Vec::new();
        self.painter.set_page(DisplayList::default());
        self.painter.forget_web_fonts();
        self.painter.forget_images();
        self.stop_images();
        self.asked = Vec::new();
        self.loads = Vec::new();
        self.last = None;
        self.encoded = Vec::new();
        self.refetch = Vec::new();
        self.redoing = Vec::new();
        self.lost = Vec::new();
    }

    // 残りの画像を読むのをやめる
    pub fn stop_images(&mut self) {
        self.pending.clear();
        self.font_queue.clear();
        self.font_ids.clear();
        self.ready.clear();
        let from = self.page.as_ref().map_or_else(Initiator::default, |page| Initiator::of(page.doc.get(), &page.base, &self.context));
        self.batch = net::Batch::new(from);
    }

    // 画像の予算が足りないときだけ、使っていないフォントと生成済みの字形を捨てる
    fn image_room(&mut self, needed: u64) -> usize {
        let available = room();
        if (available as u64) < needed {
            self.painter.trim_fonts();
            return room();
        }
        available
    }

    // 画像を読み進める（net::MAX_IMAGES 枚まで同時に）。見えている範囲に画像が出たら true
    // つなぐのと画素にするのは時間がかかるので、1回に1枚ずつ
    pub fn load_images(&mut self) -> bool {
        // font-display の block・swap 期間が過ぎたら、代わりのフォントで並べ直す
        if self.painter.set_font_time(crate::live::now_ms() as u64) {
            self.grew = true;
        }
        // 画素を捨てた画像を描こうとしたら、読み直す
        for src in self.painter.take_redo() {
            if !self.redoing.contains(&src) && !self.lost.contains(&src) && !self.refetch.contains(&src) {
                self.refetch.push(src);
            }
        }
        if let Some(src) = self.refetch.pop() {
            if let Some(at) = self.encoded.iter().position(|(name, _)| *name == src) {
                // 手元のファイルから画素にし直す
                let (_, bytes) = self.encoded.remove(at);
                let id = self.loads.len();
                self.loads.push(Load { src: src.clone(), ..Load::default() });
                self.redoing.push(src);
                self.ready.insert(0, net::Fetched { id, body: Ok(bytes), timing: net::Timing::default() });
            } else if self.batch.len() < net::MAX_IMAGES {
                let id = self.loads.len();
                let url = self.page.as_ref().and_then(|page| page.base.join(&src).ok());
                let mut load = Load { src: src.clone(), ..Load::default() };
                match url {
                    Some(url) => {
                        self.batch.start(id, url, "image");
                        self.redoing.push(src);
                    }
                    None => {
                        load.error = "url";
                        self.lost.push(src);
                    }
                }
                self.loads.push(load);
            } else {
                self.refetch.push(src);
            }
        }
        // Web フォントは画像より先に読む（文字が出るのを待っている）
        while self.batch.len() < net::MAX_IMAGES
            && let Some(src) = self.font_queue.pop()
        {
            let id = self.loads.len();
            let url = self.page.as_ref().and_then(|page| page.base.join(&src).ok());
            let mut load = Load { src: src.clone(), kind: "font", ..Load::default() };
            match url {
                Some(url) => {
                    self.batch.start(id, url, "font");
                    self.font_ids.push(id);
                }
                None => {
                    load.error = "url";
                    self.painter.font_loaded(&src, None);
                    self.grew = true;
                    self.refont = true;
                }
            }
            self.loads.push(load);
        }
        if self.batch.len() < net::MAX_IMAGES || self.pending.last().is_some_and(|src| src.starts_with("data:")) {
            if let Some(src) = self.pending.pop() {
                let id = self.loads.len();
                self.asked.push(src.clone());
                // 文書の中の svg は、通信を待っているものより先に、すぐ描く
                if layout::is_drawing(&src) && let Some(bytes) = src.split_once(',').and_then(|(_, body)| fetch::data_url::base64(body.as_bytes())) {
                    self.loads.push(Load { src, ..Load::default() });
                    self.ready.push(net::Fetched { id, body: Ok(bytes), timing: net::Timing::default() });
                    return self.place_ready();
                }
                let url = self.page.as_ref().and_then(|page| page.base.join(&src).ok());
                let mut load = Load { src, ..Load::default() };
                match url {
                    Some(_) if self.image_room(1) == 0 => load.error = "memory",
                    Some(url) => self.batch.start(id, url, "image"),
                    None => load.error = "url",
                }
                self.loads.push(load);
            }
        }
        for fetched in self.batch.poll().into_iter().rev() {
            self.ready.insert(0, fetched);
        }
        self.place_ready()
    }

    // 操作している間は、届いた画像を画素にしない（フォントは入れる）
    pub fn hold_images(&mut self, hold: bool) {
        self.hold = hold;
    }

    // 届いているものを 1 つ、画面に入れる。見えている範囲に画像が出たら true
    fn place_ready(&mut self) -> bool {
        if self.hold && self.ready.last().is_some_and(|next| !self.font_ids.contains(&next.id)) {
            return false;
        }
        let Some(fetched) = self.ready.pop() else {
            return false;
        };
        if let Some(at) = self.font_ids.iter().position(|&id| id == fetched.id) {
            // Web フォント。使われた字を並べ直す
            self.font_ids.swap_remove(at);
            let mut load = core::mem::take(&mut self.loads[fetched.id]);
            load.net = fetched.timing;
            let body = fetched.body.ok();
            load.bytes = body.as_ref().map_or(0, Vec::len);
            load.error = if body.is_some() { "" } else { "fetch" };
            if self.painter.font_loaded(&load.src, body.as_deref()) {
                self.grew = true;
                self.refont = true;
            }
            self.loads[fetched.id] = load;
            self.last = Some(fetched.id);
            // 並べ直すのは 1 回で済むように、届いているフォントを続けて入れる
            let more = self.ready.last().is_some_and(|next| self.font_ids.contains(&next.id));
            return more && self.place_ready();
        }
        self.on_screen = false;
        let mut load = core::mem::take(&mut self.loads[fetched.id]);
        load.net = fetched.timing;
        let result = fetched.body.map_err(|_| "fetch").and_then(|bytes| self.place(bytes, &mut load));
        load.error = result.err().unwrap_or("");
        if let Some(at) = self.redoing.iter().position(|src| *src == load.src) {
            self.redoing.swap_remove(at);
            if !load.error.is_empty() {
                self.lost.push(load.src.clone());
            }
        }
        let placed = load.error.is_empty() && self.on_screen;
        if load.src.len() > LONG_SRC && layout::is_drawing(&load.src) {
            load.src.truncate(LONG_SRC); // 動く svg は毎フレーム増える
            load.src.shrink_to_fit();
        }
        self.loads[fetched.id] = load;
        self.last = Some(fetched.id);
        placed
    }

    // 画像 src の大きさが分かったので、それを使う要素を次の settle で並べ直す
    fn sized(&mut self, src: &str) {
        if let Some(page) = self.page.as_mut() {
            page.layouter.image_ready(src);
            self.fitted = true;
        }
    }

    // 読んだ画像を画素にして、painter に渡す
    fn place(&mut self, bytes: Vec<u8>, load: &mut Load) -> Result<(), &'static str> {
        let Some(page) = &self.page else {
            return Err("no page");
        };
        let src = load.src.clone();
        load.bytes = bytes.len();
        let decoding = kingy::ticks();
        // 画面に出る大きさまで縮めて読む。場所がまだ決まっていない画像は、画面の幅まで
        let list = self.painter.page();
        let index = list.images.iter().position(|image| *image == src);
        let mut fit: Option<(u32, u32)> = None;
        let mut needs_size = false;
        for (at, entry) in list.entries.iter().enumerate() {
            // 画像としても、マスク（形だけ使う）としても、置く大きさは同じように見る
            match entry.item {
                Item::Image { rect, image, .. } | Item::Mask { rect, image, .. }
                    if Some(image as usize) == index && rect.w > 0 && rect.h > 0 => {
                    let (w, h) = fit.unwrap_or((0, 0));
                    fit = Some((w.max(rect.w as u32), h.max(rect.h as u32)));
                    if let Some((scroll, height)) = self.wanted {
                        let (top, bottom) = list.image_range(at);
                        self.on_screen |= top < scroll + height && bottom > scroll;
                    }
                }
                Item::ImageSize { image } if Some(image as usize) == index => needs_size = true,
                _ => {}
            }
        }
        if needs_size {
            fit = None;
        }
        if svg::is_svg(&bytes) {
            // 置く大きさが決まっていれば、その画素数で描く。決まっていなければ、画像そのものの大きさ × 倍率（画面の幅まで）
            load.kind = "svg";
            let scale = page.viewport.scale.max(1) as u32;
            let Some(plan) = paint::vector::plan(&bytes, src.split_once('#').map_or("", |p| p.1), fit, scale, page.viewport.width.max(1) as u32) else {
                return Err("svg size");
            };
            let needed = u64::from(plan.width) * u64::from(plan.height) * 4;
            if needed > self.image_room(needed) as u64 {
                return Err("memory");
            }
            load.size = (plan.width, plan.height);
            let mut added = None;
            for _ in 0..FONTS {
                added = self.painter.add_svg(&src, &bytes, &plan, 0xFF20_2122);
                // 文字のフォントが足りなければ、読んで描き直す
                if added.is_none() || !self.load_missing() {
                    break;
                }
            }
            let Some(added) = added else { return Err("svg render") };
            let start = kingy::ticks();
            load.decode = start - decoding;
            self.want_fonts();
            if added && needs_size {
                self.sized(&src); // 大きさが分かったので、場所を決め直す
            }
            if let Some((scroll, height)) = self.wanted {
                self.painter.trim_images(image_budget(), scroll, scroll + height, &src);
            }
            load.add = kingy::ticks() - start;
            if !layout::is_drawing(&src) {
                self.keep_encoded(src, bytes);
            }
            return Ok(());
        }
        let image = {
            load.kind = match image::kind(&bytes) {
                image::Kind::Png => "png",
                image::Kind::Jpeg => "jpeg",
                image::Kind::Gif => "gif",
                image::Kind::WebP => "webp",
                _ => "?",
            };
            let fit = fit.unwrap_or((page.viewport.width.max(1) as u32, 16384));
            let budget = room().min(image_budget()).min(image::MEMORY);
            let mut decoded = image::decode_within(&bytes, Some(fit), budget);
            if matches!(decoded, Err(image::Error::TooLarge))
                && let Some(needed) = image::memory(&bytes, Some(fit))
                && (budget as u64 + 1..=image_budget().min(image::MEMORY) as u64).contains(&needed)
            {
                let budget = self.image_room(needed).min(image_budget()).min(image::MEMORY);
                if needed <= budget as u64 {
                    decoded = image::decode_within(&bytes, Some(fit), budget);
                }
            }
            let image = match decoded {
                Ok(image) => image,
                Err(image::Error::TooLarge) => return Err("memory"),
                Err(_) => return Err("decode"),
            };
            paint::Image { pixels: image.pixels, width: image.width, height: image.height, natural: (image.full_width, image.full_height), opaque: image.opaque }
        };
        load.size = (image.width, image.height);
        let start = kingy::ticks();
        load.decode = start - decoding;
        if self.painter.add_image(&src, image) && needs_size {
            self.sized(&src); // 大きさが分かったので、場所を決め直す
        }
        if let Some((scroll, height)) = self.wanted {
            self.painter.trim_images(image_budget(), scroll, scroll + height, &src);
        }
        load.add = kingy::ticks() - start;
        self.keep_encoded(src, bytes);
        Ok(())
    }

    // 使っているメモリの内訳（計測用）
    pub fn memory_report(&self) -> String {
        let (images, scaled) = self.painter.image_memory();
        let (faces, made) = self.painter.font_memory();
        let encoded: usize = self.encoded.iter().map(|(_, bytes)| bytes.capacity()).sum();
        let kb = |bytes: usize| bytes / 1024;
        format!("img {}/{} KB  enc {} KB  font {}/{} KB", kb(images), kb(scaled), kb(encoded), kb(faces), kb(made))
    }

    // 読んだ画像のファイルを覚える。合計が上限を超えたら、古いものから捨てる
    fn keep_encoded(&mut self, src: String, bytes: Vec<u8>) {
        let limit = encoded_budget();
        if bytes.len() > limit / 2 {
            return;
        }
        self.encoded.retain(|(name, _)| *name != src);
        self.encoded.insert(0, (src, bytes));
        let mut total = 0;
        self.encoded.retain(|(_, bytes)| {
            total += bytes.len();
            total <= limit
        });
    }

    // 最後に読んだ画像を出すのに、ticks かかった
    pub fn drawn(&mut self, ticks: u64) {
        if let Some(load) = self.last.and_then(|last| self.loads.get_mut(last)) {
            load.draw += ticks;
        }
    }

    // 読んだ画像ごとの時間（ms）の表。settle は並べ直し、all は全部にかかった時間
    pub fn report(&self, settle: u64, all: u64) -> String {
        let rate = kingy::ticks_per_second().max(1) as u128;
        let ms = |ticks: u64| (ticks as u128 * 1000 / rate) as u64;
        let recv = |load: &Load| {
            let net = &load.net;
            net.all.saturating_sub(net.dns + net.tcp + net.tls + net.wait)
        };
        let row = |dns, tcp, tls, wait, recv, decode, add, draw| {
            format!("{:>6} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6}", ms(dns), ms(tcp), ms(tls), ms(wait), ms(recv), ms(decode), ms(add), ms(draw))
        };
        let sum = |f: &dyn Fn(&Load) -> u64| self.loads.iter().map(f).sum::<u64>();
        let connects: u32 = self.loads.iter().map(|load| load.net.connects).sum();
        let mut lines = vec![
            format!("{} images  {} connects  all {} ms  settle {} ms", self.loads.len(), connects, ms(all), ms(settle)),
            format!("{:>6} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6} {:>8} {:<5} {:>11}  src", "dns", "tcp", "tls", "wait", "recv", "decode", "add", "draw", "bytes", "kind", "size"),
        ];
        let total = row(
            sum(&|load| load.net.dns), sum(&|load| load.net.tcp), sum(&|load| load.net.tls), sum(&|load| load.net.wait),
            sum(&|load| recv(load)), sum(&|load| load.decode), sum(&|load| load.add), sum(&|load| load.draw),
        );
        lines.push(format!("{total} {:>8} {:<5} {:>11}  (total)", sum(&|load| load.bytes as u64), "", ""));
        for load in &self.loads {
            let net = &load.net;
            let size = format!("{}x{}", load.size.0, load.size.1);
            let src = if load.error.is_empty() { load.src.clone() } else { format!("{} ({})", load.src, load.error) };
            lines.push(format!(
                "{} {:>8} {:<5} {:>11}  {src}",
                row(net.dns, net.tcp, net.tls, net.wait, recv(load), load.decode, load.add, load.draw), load.bytes, load.kind, size
            ));
        }
        lines.join("\n") + "\n"
    }

    // 読んだ画像の大きさに合わせて、並べ直す（要るときだけ）
    pub fn settle(&mut self) {
        let grew = core::mem::take(&mut self.grew);
        if core::mem::take(&mut self.fitted) || grew {
            self.relayout |= grew;
            if !self.refresh() {
                self.lay();
                self.updated = true;
            }
            self.sync();
        }
    }

    // 文書の高さ（画素）。並べ直した後なら、painter に渡す前でも新しい高さ
    pub fn height(&self) -> u32 {
        let fresh = self.page.as_ref().filter(|_| self.stale).and_then(|page| page.layouter.list());
        fresh.unwrap_or(self.painter.page()).height.max(0) as u32
    }

    pub fn link_count(&self) -> usize {
        self.painter.page().links.len()
    }

    pub fn link_at(&self, x: i32, y: i32) -> Option<usize> {
        self.painter.page().links.iter().rposition(|link| {
            link.rects.iter().any(|rect| {
                (rect.x..rect.x + rect.w).contains(&x) && (rect.y..rect.y + rect.h).contains(&y)
            })
        })
    }

    // link 番目のリンクの (上端, 下端)
    pub fn link_span(&self, link: usize) -> (u32, u32) {
        match self.painter.page().links.get(link).and_then(|link| link.rects.first()) {
            Some(rect) => (rect.y.max(0) as u32, (rect.y + rect.h).max(0) as u32),
            None => (0, 0),
        }
    }

    // link 番目のリンクの要素
    pub fn node(&self, link: usize) -> Option<NodeId> {
        self.painter.page().links.get(link).map(|link| NodeId::from_index(link.node as usize))
    }

    pub fn doc(&self) -> Option<&Document> {
        self.page.as_ref().map(|page| page.doc.get())
    }

    // 文書の入力欄の値を書き換えて、並べ直す
    pub fn edit(&mut self, node: NodeId, change: impl FnOnce(&mut Document)) {
        if let Some(page) = self.page.as_mut() {
            change(page.doc.get_mut());
            page.layouter.mark(node);
        }
        self.refresh();
        self.lay();
        self.sync();
    }

    pub fn href(&self, link: usize) -> Option<String> {
        self.painter.page().links.get(link).map(|link| link.href.clone())
    }

    // area = [x, y, 幅, 高さ]（画素）
    // 描き直した範囲も [x, y, 幅, 高さ] で返す
    pub fn draw(&mut self, pixels: &mut [u32], width: usize, area: [i32; 4], scroll: (i32, i32), focus: Option<usize>) -> Option<[i32; 4]> {
        let area = Rect { x: area[0], y: area[1], w: area[2], h: area[3] };
        // 縮めた絵を覚えるのは、空きの半分まで
        self.painter.set_scaled_limit(scaled_budget());
        self.set_scroll(scroll);
        self.sync();
        self.feed_live(true);
        self.canvas_dirty = false;
        let painted = self.painter.draw(pixels, width, area, scroll, focus);
        let changed = painted.map(|rect| [rect.x, rect.y, rect.w, rect.h]);
        let media_changed = core::mem::take(&mut self.media_dirty);
        if self.media_visible.is_some() && (media_changed || changed.is_some()) {
            return crate::frame::union(changed, self.draw_media_controls(pixels, width, area, scroll));
        }
        changed
    }

    // 前の draw と同じバッファの [x, y, 幅, 高さ] を、いま描き直す（上に重ねて描いたものを消す）
    pub fn repaint(&mut self, pixels: &mut [u32], rect: [i32; 4]) {
        self.painter.repaint(pixels, Rect { x: rect[0], y: rect[1], w: rect[2], h: rect[3] });
    }

    // 前の draw のあと、バッファの [x, y, 幅, 高さ] にほかのものを描いた。次の draw で描き直す
    pub fn overlaid(&mut self, rect: [i32; 4]) {
        self.painter.overlaid(Rect { x: rect[0], y: rect[1], w: rect[2], h: rect[3] });
    }

    // 画面のバッファをほかのものが書き換えたので、次は全部描き直す
    pub fn invalidate(&mut self) {
        self.painter.invalidate();
    }
}
