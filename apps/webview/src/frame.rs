// 1 つの文書を、画面の中の四角に描いて動かす。アプリの文書と、<k-webview> の中のページが使う
use crate::api;
use crate::editor::Editor;
use crate::find::Finder;
use crate::frames::Frames;
use crate::kit::{Effect, Kit};
use crate::live::{self, Live, Requests};
use crate::session::Sessions;
use crate::{select, sites};
use crate::guard::{Initiator, policies, same_site};
use crate::net::{self, Url};
use web::permissions::Permissions;
use web::security::{Context, Policies};
use crate::pdf_view::{self, Viewer};
use crate::pulse;
use crate::styled::{Doc, Screen};
use crate::video_controls::Part;
use crate::view::intersect;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::RefCell;
use engine::NodeId;
use kingy::ui::Key;
use kingy::PointerKind;
use ui::{Event, Mods, Mouse, Point};
use web::host::Point as DocPoint;
use web::media::{self, ControlAction};

pub const WHEEL: i64 = 60;    // ホイール 1 目盛りで動く量（CSS px）
const INLINE_MS: f64 = 30.0;  // 通信の要らない画像を続けて描く時間の上限
const KIT_MS: f64 = 30.0;     // 部品に時刻を伝える間隔（カーソルの点滅、押しっぱなしの繰り返し）
const KIT_REST_MS: f64 = 100.0; // 部品を使っていないときの間隔
const KIT_USED_MS: f64 = 1000.0; // 使っていないとみなすまでの時間（ツールチップが出るまでより長く）
const BAR: i32 = 16;          // ページのスクロールバーの幅（論理）
const BAR_UNIT: i64 = 20;     // スクロールバーの矢印で動く量（論理）
const CLICK_MS: f64 = 500.0;  // 続けて押したとみなす間隔
const CLICK_NEAR: i32 = 4;    // 続けて押したとみなす距離（画素）
const MEDIA_CONTROLS_MS: f64 = 3000.0;
const QUIET_MS: f64 = 300.0;  // 操作が止まってから、画像を画素にし始めるまで

// 字を選んでいるドラッグ
struct Drag {
    unit: (DocPoint, DocPoint), // 押した所の単位（字なら同じ位置、単語・段落ならその範囲）
    out: u32,                   // 押した所の、表示した字の位置（どちらへ広げているかを決める）
    clicks: i32,                // 1 字、2 単語、3 段落
    last: (DocPoint, DocPoint), // 最後に選んだ範囲
    host: Option<NodeId>,       // 編集できる要素の中で選んでいる
}

pub struct Frame {
    pub screen: Rc<RefCell<Screen>>,
    pub live: Option<Live>, // screen が文書を借りている。screen を空にしてから捨てる
    pub kit: Option<Kit>,   // k- 部品と入力欄
    pub url: Url,
    pub rect: [i32; 4],     // 画面の中の場所（画素）
    pub(crate) scale: u32,  // 画面の倍率（%）
    pub scroll: u32,        // 画素
    pub scroll_x: i32,      // 横（左へはみ出すページでは負）
    pub(crate) drawn_scroll: (i32, i32), // 最後に描いたときの位置
    pub ahead: bool,          // 画面は、まだ受け取っていないスクロールの先を出している（pulse.rs）
    told_scroll: (i32, i32),  // 最後の tick での位置
    pub(crate) fine: (f64, f64),       // トラックパッドのスクロールの、1 画素に満たない分
    notch: i32,             // 同じく、部品に渡す 1 目盛りに満たない分（論理座標）
    full: bool,             // 次の draw で、全部描き直す
    pub lidded: bool,       // 描いた上に、ほかの文書のメニューなどが重なる
    scrolled: bool,         // draw_doc で全部描き直した（部品も描き直す）
    candidate_down: [bool; 2],
    kit_down: [bool; 2],    // 左・右ボタンを、部品の上で押した
    active: Option<NodeId>, // ボタンを押している要素（:active）
    media_press: Option<(NodeId, Part)>,
    media_pointer: Option<Point>,
    media_deadline: Option<f64>,
    pub hover: Option<NodeId>,
    kit_focus: Option<NodeId>, // ページに伝えた、フォーカスのある部品
    pub(crate) left: Option<NodeId>, // 外の文書へフォーカスが移る前に、フォーカスのあった要素
    passed: bool, // Tab で、この文書の端を越えた
    app: Option<String>,       // アプリの文書なら、strings/ を探すフォルダ（kingy を使える）
    pub(crate) own_scrollbar: bool,
    last_kit: f64,
    kit_used: f64, // 最後に部品へ、マウスの知らせを渡した時刻
    touched: f64, // 最後にキー・ボタン・ホイール・ドラッグを受けた時刻
    resync: bool, // 部品を文書に合わせ直す
    pub(crate) stirred: bool, // 次の tick ですることができた
    pub(crate) dirty: bool,
    drag: Option<Drag>,
    thumb: Option<(NodeId, bool, i32, i32)>, // 引いているつまみ（箱, 縦か, 押した所, そのときの位置。画素）
    pressed: Option<NodeId>,    // 最後に押した要素（キーでスクロールする箱を決める）
    clicks: (f64, Point, i32), // 最後に左を押した時刻・場所・続けて押した回数
    pub(crate) editor: Editor,
    pub(crate) finder: Finder,
    pub(crate) used: bool,   // 次に出す文書に、操作を受けたことを引き継ぐ
    pub(crate) asleep: bool, // キーを受けていない（アプリのほかの所にフォーカスがある）
    pub(crate) glides: Vec<crate::glide::Glide>, // なめらかにスクロールしている所
    selection_version: u32,     // 画面に写した、文書の選択の版
    pub(crate) frames: Frames,
    pub(crate) scripts: bool,   // JS のエンジンを使う
    pub(crate) viewer: bool,    // 次の show で出すのは、アプリが作った、PDF や動画を見る画面
    pub(crate) outer: Context,  // 外から決められている、文書がしてよいこと（iframe の sandbox など）
    pub(crate) context: Context, // 出している文書がしてよいこと
    pub(crate) pdf: Option<Rc<Viewer>>, // 次の show で、PDF を見る画面に渡す
    pub(crate) history: Option<live::History>, // 次の show で、文書に渡す
    pub relayed: Option<VecDeque<api::DialogRequest>>, // まだ画面に出していないページのダイアログ。親が代わりに出す
    pub(crate) sessions: Rc<RefCell<Sessions>>, // このウィンドウの sessionStorage
    pub(crate) early: Option<net::Streams>, // 次の show で、ページの通信に使う（先読みしたスクリプトと画像）
}

pub fn union(a: Option<[i32; 4]>, b: Option<[i32; 4]>) -> Option<[i32; 4]> {
    match (a, b) {
        (Some(a), Some(b)) => {
            let (x, y) = (a[0].min(b[0]), a[1].min(b[1]));
            Some([x, y, (a[0] + a[2]).max(b[0] + b[2]) - x, (a[1] + a[3]).max(b[1] + b[3]) - y])
        }
        (a, b) => a.or(b),
    }
}

fn bar_unit(scale: u32) -> u32 {
    (BAR_UNIT * scale as i64 / 100).max(1) as u32
}

pub fn inside(rect: [i32; 4], at: Point) -> bool {
    at.x >= rect[0] && at.y >= rect[1] && at.x < rect[0] + rect[2] && at.y < rect[1] + rect[3]
}

impl Frame {
    // app はアプリの文書のとき、strings/ を探すフォルダ
    pub fn new(url: Url, rect: [i32; 4], scale: u32, app: Option<String>) -> Frame {
        let kit = Kit::new(scale as i32);
        let is_app = app.is_some();
        let mut screen = Screen::new();
        screen.kit = kit.is_some();
        Frame {
            screen: Rc::new(RefCell::new(screen)),
            live: None,
            kit,
            url,
            rect,
            scale,
            scroll: 0,
            scroll_x: 0,
            drawn_scroll: (0, 0),
            ahead: false,
            told_scroll: (0, 0),
            fine: (0.0, 0.0),
            notch: 0,
            full: true,
            lidded: false,
            scrolled: false,
            candidate_down: [false; 2],
            kit_down: [false; 2],
            active: None,
            media_press: None,
            media_pointer: None,
            media_deadline: None,
            hover: None,
            kit_focus: None,
            left: None,
            passed: false,
            own_scrollbar: app.is_none(),
            app,
            last_kit: 0.0,
            kit_used: f64::MIN,
            touched: f64::MIN,
            resync: true,
            stirred: true,
            dirty: true,
            drag: None,
            thumb: None,
            pressed: None,
            clicks: (f64::MIN, Point { x: 0, y: 0 }, 0),
            editor: Editor::default(),
            finder: Finder::default(),
            asleep: false,
            used: false,
            glides: Vec::new(),
            selection_version: 0,
            frames: Frames::new(),
            scripts: true,
            viewer: false,
            outer: Context { app: is_app, ..Context::default() },
            context: Context::default(),
            pdf: None,
            history: None,
            relayed: None,
            sessions: Default::default(),
            early: None,
        }
    }

    // 1 CSS px の画素数
    // 文書を出す四角（ページなら、右のスクロールバーを除く）
    pub(crate) fn content(&self) -> [i32; 4] {
        let [x, y, w, h] = self.rect;
        if self.own_scrollbar { [x, y, (w - self.bar_width()).max(0), h] } else { self.rect }
    }

    // 最初に並べる前に、スクロールバーをホストの UI に任せる。
    pub fn use_host_scrollbar(&mut self) {
        self.own_scrollbar = false;
    }

    pub(crate) fn bar_width(&self) -> i32 {
        BAR * self.scale as i32 / 100
    }

    fn unit(&self) -> u32 {
        bar_unit(self.scale)
    }

    // スクロールバーを今のスクロールに合わせる
    pub(crate) fn sync_bar(&mut self) {
        if !self.own_scrollbar || self.rect[2] <= 0 || self.rect[3] <= 0 {
            return;
        }
        let [x, y, w, h] = self.rect;
        let bar = [x + w - self.bar_width(), y, self.bar_width(), h];
        let total = self.screen.borrow().height();
        if let Some(kit) = self.kit.as_mut() {
            Frame::set_bar(kit, bar, self.scale, total, self.scroll);
        }
    }

    // スクロールバーを、高さ total（画素）のページの scroll の位置に合わせる
    pub(crate) fn set_bar(kit: &mut Kit, bar: [i32; 4], scale: u32, total: u32, scroll: u32) {
        let unit = bar_unit(scale);
        kit.set_scrollbar(bar, total.div_ceil(unit) as i32, (bar[3] as u32 / unit) as i32, ((scroll + unit / 2) / unit) as i32);
    }

    pub fn ratio(&self) -> f64 {
        self.screen.borrow().scale64() as f64 / 64.0
    }

    pub fn max_scroll(&self) -> u32 {
        self.screen.borrow().height().saturating_sub(self.rect[3].max(0) as u32)
    }

    // 横に動ける範囲（画素）
    pub fn scroll_sides(&self) -> (i32, i32) {
        let (left, right) = self.screen.borrow().sides();
        (left, (right - self.content()[2].max(0)).max(0))
    }

    // ページのスクロール位置
    pub(crate) fn at(&self) -> (i32, i32) {
        (self.scroll_x, self.scroll as i32)
    }

    fn clamp_scroll(&mut self) {
        self.scroll_to(self.scroll);
        self.scroll_across(self.scroll_x);
    }

    // 出している文書を、通信や移動の要求元として
    pub fn initiator(&self) -> Initiator {
        let screen = self.screen.borrow();
        screen.doc().map_or_else(|| Initiator::new(self.context.client(self.url.as_str()), ""), |doc| Initiator::of(doc, &self.url, &self.context))
    }

    // 文書を出す。url は本文を取ってきた場所（リダイレクトの後）、headers はその応答のヘッダー
    pub fn show(&mut self, url: Url, headers: &[(String, String)], body: &[u8], heap: usize, view: &Viewport) -> Result<(), String> {
        // 同じサイトの中の移動では、前の文書が操作を受けたことを引き継ぐ
        let used = core::mem::take(&mut self.used) || self.used() && same_site(&self.url, &url);
        self.screen.borrow_mut().clear();
        self.live = None;
        self.frames.clear();
        self.scroll = 0;
        self.scroll_x = 0;
        self.glides.clear();
        self.finder = Finder::default();
        (self.active, self.hover, self.kit_focus, self.left) = (None, None, None, None);
        self.drag = None;
        (self.thumb, self.pressed) = (None, None);
        self.media_press = None;
        self.media_pointer = None;
        self.media_deadline = None;
        self.selection_version = 0;
        if let Some(kit) = self.kit.as_mut() {
            kit.blur();
        }
        let mut csp = Policies::clone(&self.outer.csp);
        csp.extend(&policies(headers, &url));
        let sandbox = self.outer.sandbox.with(csp.sandbox());
        let viewer = core::mem::take(&mut self.viewer);
        let (storage, noscript) = if self.frames.outside.is_some() || self.outer.app {
            (self.outer.storage, self.outer.noscript)
        } else {
            let site = sites::of(url.as_str());
            (site.storage, !site.scripts && !viewer)
        };
        self.context = Context { sandbox, storage, noscript, ..self.outer.clone() };
        let scripting = self.scripts && self.context.scripting();
        let parsed = if scripting { engine::parse_scripting(body) } else { engine::parse(body) };
        csp.add_meta(&parsed, url.as_str());
        self.context.csp = Arc::new(csp);
        let own = self.context.origin(url.as_str());
        self.context.permissions = self.frames.outside.as_ref().map_or_else(Permissions::default, |outside| Permissions::inherit(&outside.container, &own));
        self.context.permissions.declare(headers, &own);
        self.screen.borrow_mut().context = self.context.clone();
        let opened = if self.scripts { Live::open_sized(parsed, &url, self.screen.clone(), heap, self.context.clone()) } else { Err(parsed) };
        let doc = match opened {
            Ok(mut live) => {
                if let Some(outside) = &self.frames.outside {
                    web::frames::set_parent(live.vm(), &outside.referrer, &outside.name, &outside.origins);
                    // SAFETY: Vm は Live の Box の中にあり、iframe の中の文書は、親の frames_tick の中でスクリプトの外でだけ捨てる
                    unsafe { web::frames::connect(live.vm(), &outside.parent.0, outside.parent.1) };
                }
                live.set_used(used, self.frames.outside.as_ref().map_or(&[], |outside| &outside.used));
                live.set_focused(!self.asleep);
                live.use_sessions(self.sessions.clone(), self.frames.outside.as_ref().and_then(|outside| outside.origins.last()).map(String::as_str));
                let top = self.frames.outside.as_ref().and_then(|outside| outside.urls.last());
                live.set_site(top.map_or(url.as_str(), String::as_str));
                live.set_refresh(headers);
                if let Some(history) = self.history.take() {
                    live.set_history(&history);
                }
                if let Some(base) = self.app.as_ref() {
                    api::install(live.vm(), base, true);
                }
                if let Some(pdf) = self.pdf.take() {
                    pdf_view::install(&mut live, &pdf);
                }
                if let Some(early) = self.early.take() {
                    live.use_streams(early);
                }
                let page = live.page_ptr();
                self.live = Some(live);
                Doc::Js(page)
            }
            Err(doc) if scripting && live::has_script(&doc) => {
                self.screen.borrow_mut().clear();
                return Err(format!("not enough memory to open {}", url.as_str()));
            }
            Err(doc) => Doc::Own(doc),
        };
        let [_, _, width, height] = self.content();
        let script = self.live.is_some();
        if self.screen.borrow_mut().layout(doc, &url, width.max(1), height.max(1), self.scale, script, scripting).is_err() {
            self.screen.borrow_mut().clear();
            self.live = None;
            return Err(format!("cannot lay out {}", url.as_str()));
        }
        self.url = url;
        self.tell_view(view);
        self.frames_begin();
        if let Some(live) = self.live.as_mut() {
            live.start();
        }
        self.screen.borrow_mut().invalidate();
        self.resync = true;
        self.dirty = true;
        self.full = true;
        Ok(())
    }

    // ページを捨てる（中止したとき、読み込めなかったとき）
    pub fn clear(&mut self) {
        self.screen.borrow_mut().clear();
        self.live = None;
        self.frames.clear();
        self.media_press = None;
        self.media_pointer = None;
        self.media_deadline = None;
        self.dirty = true;
        self.full = true;
    }

    pub fn tell_view(&mut self, view: &Viewport) {
        let ratio = self.ratio();
        let content = self.content();
        let size = (content[2] as f64 / ratio, content[3] as f64 / ratio);
        let screen = (view.screen.0 as f64 / ratio, view.screen.1 as f64 / ratio);
        let scroll = (self.scroll_x as f64 / ratio, self.scroll as f64 / ratio);
        let css = |v: u64| (v * self.scale as u64) as f64 / 100.0 / ratio;
        let outer = view.outer.map(|(w, h)| (css(w), css(h)));
        if let Some(live) = self.live.as_mut() {
            live.set_view(size, screen, ratio, scroll);
            if let Some(outer) = outer {
                live.set_outer(outer);
            }
        }
    }

    // 変えたスクロール位置を、次の tick を待たずに、当たり判定と部品に伝える
    pub(crate) fn settle_scroll(&mut self) {
        let ratio = self.ratio();
        let scroll = (self.scroll_x as f64 / ratio, self.scroll as f64 / ratio);
        if let Some(live) = self.live.as_mut() {
            live.set_scroll(scroll);
        }
        {
            let mut screen = self.screen.borrow_mut();
            screen.refresh();
            screen.set_scroll((self.scroll_x, self.scroll as i32));
        }
        self.sync_kit();
        self.sync_bar();
    }

    // 場所と大きさを変える。大きさが変われば並べ直す
    pub fn place(&mut self, rect: [i32; 4], scale: u32, view: &Viewport) {
        if rect == self.rect && scale == self.scale {
            return;
        }
        let resized = rect[2] != self.rect[2] || rect[3] != self.rect[3] || scale != self.scale;
        self.rect = rect;
        self.scale = scale;
        self.resync = true;
        self.dirty = true;
        self.full = true;
        self.screen.borrow_mut().invalidate();
        if resized {
            let content = self.content();
            self.screen.borrow_mut().resize(content[2].max(1), content[3].max(1));
            self.clamp_scroll();
            self.tell_view(view);
            if let Some(live) = self.live.as_mut() {
                live.resized();
            }
        }
    }

    // JS・画像の読み込みを進める。ページから頼まれたこと（移動など）を返す
    pub fn tick(&mut self, view: &Viewport) -> Option<Requests> {
        self.stirred = false;
        self.glide_tick();
        self.tell_view(view);
        self.lend();
        let ratio = self.ratio();
        let mut requests = self.live.as_mut().map(Live::tick);
        self.reclaim();
        if let Some((x, y)) = requests.as_ref().and_then(|r| r.scroll_to) {
            if self.frames.outside.is_none() {
                pulse::take_seen();
            }
            (self.scroll_x, self.scroll) = ((x * ratio) as i32, (y * ratio) as u32);
            self.dirty = true;
        }
        self.sync_selection();
        self.follow_focus();
        self.screen.borrow_mut().set_states(self.hover, self.active, self.live.as_ref().and_then(Live::focused), self.live.as_ref().and_then(Live::target));
        let height = self.rect[3];
        let layout_changed = {
            let mut screen = self.screen.borrow_mut();
            screen.advance();
            screen.refresh();
            screen.set_scroll((self.scroll_x, self.scroll as i32));
            let mut changed = screen.take_updated();
            screen.want(self.scroll as i32, height);
            // 操作している間は、画像を画素にするのを待つ（大きな画像は、画素にする間ずっと止まる）
            screen.hold_images(live::now_ms() - self.touched < QUIET_MS);
            // 通信の要らない画像（インライン SVG など）は、続けて描く
            let start = live::now_ms();
            while screen.images_left() > 0 {
                changed |= screen.load_images();
                if !screen.next_inline() || live::now_ms() - start > INLINE_MS {
                    break;
                }
            }
            if screen.needs_settle() {
                screen.settle();
                changed = true;
            }
            changed
        };
        self.clamp_scroll();
        let now = live::now_ms();
        if self.media_press.is_none() && self.media_deadline.is_some_and(|deadline| now >= deadline) {
            self.media_deadline = None;
            self.screen.borrow_mut().media_visibility(None);
        } else if self.media_deadline.is_some() && (layout_changed || self.resync || self.at() != self.drawn_scroll) {
            if self.media_pointer.is_some() {
                self.update_media_pointer(self.media_pointer, false);
            } else {
                let mut screen = self.screen.borrow_mut();
                let node = screen.visible_media();
                screen.media_visibility(node);
            }
        }
        if let Some(requests) = requests.as_mut() {
            self.lend();
            self.frames_tick(requests, layout_changed, view);
            self.reclaim();
        }
        self.dirty |= self.screen.borrow().has_fresh_frame();
        let moved = layout_changed || self.resync || self.at() != self.drawn_scroll;
        // 並びやスクロール位置が変わったことを、ページに伝える
        self.stirred |= layout_changed || self.resync || self.at() != self.told_scroll;
        self.told_scroll = self.at();
        if moved {
            self.resync = false;
            self.sync_kit();
            self.sync_bar();
            self.dirty = true;
        }
        self.sync_field();
        self.sync_editor(moved);
        self.dirty |= self.kit.as_mut().is_some_and(Kit::ime_idle);
        if now - self.last_kit >= KIT_MS && self.kit.as_ref().is_some_and(|kit| !kit.is_empty()) {
            self.last_kit = now;
            self.kit_event(Event::Tick(now as u32));
            self.dirty = true;
        }
        requests
    }

    // 次に tick が要るまでの時間（ms）。needs_draw なら描いた後に呼ぶ
    pub fn rest(&self) -> f64 {
        if self.needs_draw() { 0.0 } else { self.rest_unseen() }
    }

    // 描かれない間の rest
    pub(crate) fn rest_unseen(&self) -> f64 {
        if self.stirred {
            return 0.0;
        }
        let now = live::now_ms();
        let live = self.live.as_ref().map_or(f64::INFINITY, Live::rest);
        let glide = if self.glides.is_empty() { f64::INFINITY } else { live::FRAME_MS };
        let media = self.media_deadline.filter(|_| self.media_press.is_none()).map_or(f64::INFINITY, |deadline| deadline - now);
        let kit = self.kit.as_ref().filter(|kit| !kit.is_empty()).map_or(f64::INFINITY, |_| {
            // 押しっぱなしの繰り返しやツールチップがなければ、カーソルの点滅だけなので間をあける
            let used = self.kit_down != [false; 2] || now - self.kit_used.max(self.touched) < KIT_USED_MS;
            self.last_kit + if used { KIT_MS } else { KIT_REST_MS } - now
        });
        [live, glide, media, kit, self.screen.borrow().rest(), self.frames.rest()].into_iter().fold(f64::INFINITY, f64::min)
    }

    // 画像と JS の読み込みが終わっていない
    pub fn busy(&self) -> bool {
        self.screen.borrow().images_left() > 0
    }

    pub fn needs_draw(&self) -> bool {
        self.dirty || self.full || self.at() != self.drawn_scroll
    }

    // kingy.edit で頼まれた編集をする
    pub fn edits(&mut self, edits: Vec<(NodeId, api::Command)>) {
        if edits.is_empty() {
            return;
        }
        self.stirred = true;
        for (node, command) in edits {
            // 編集は宛先の欄の選択範囲にする（宛先へフォーカスを移してから、その欄の選択を合わせる）
            if let Some(kit) = self.kit.as_mut() {
                kit.focus(node);
            }
            self.follow_field();
            let effects = {
                let Some(kit) = self.kit.as_mut() else { break };
                let screen = self.screen.borrow();
                let Some(doc) = screen.doc() else { break };
                kit.command(node, &command, doc)
            };
            self.apply(effects);
        }
        self.tell_focus();
        self.dirty = true;
    }

    // 出ているダイアログの [x, y, 幅, 高さ]（画素）
    pub fn dialog_rect(&self) -> Option<[i32; 4]> {
        self.kit.as_ref().and_then(|kit| kit.dialog_rect())
    }

    // 出ている変換の候補の [x, y, 幅, 高さ]（画素）
    pub fn candidate_rect(&self) -> Option<[i32; 4]> {
        self.kit.as_ref().and_then(|kit| kit.candidate_rect())
    }

    // 出しているダイアログを、もう描いたか
    pub fn dialog_drawn(&self) -> bool {
        self.kit.as_ref().is_some_and(Kit::dialog_drawn)
    }

    // ダイアログを出している（親に頼んだものを含む）
    pub fn asking(&self) -> bool {
        self.dialog_rect().is_some() || self.relayed.as_ref().is_some_and(|relayed| !relayed.is_empty())
    }

    pub fn dialogs(&mut self, requests: Vec<api::DialogRequest>) {
        self.stirred |= !requests.is_empty();
        if let Some(relayed) = &mut self.relayed {
            return relayed.extend(requests);
        }
        for request in requests {
            match self.kit.as_mut() {
                Some(kit) => kit.dialog(request),
                None => (request.callback)(self, request.cancel, ""),
            }
            self.dirty = true;
        }
    }

    // 部品の中身と場所を、文書と並びに合わせる
    fn sync_kit(&mut self) {
        let Some(kit) = self.kit.as_mut() else { return };
        let places = self.screen.borrow_mut().fields();
        let screen = self.screen.borrow();
        let Some(doc) = screen.doc() else { return };
        let [dx, dy, ..] = self.rect;
        let (dx, dy) = (dx - self.scroll_x, dy - self.scroll as i32);
        let layers: Vec<(NodeId, i32, Vec<[i32; 4]>)> = screen
            .layers()
            .into_iter()
            .map(|(node, z, rects)| (node, z, rects.into_iter().map(|rect| [rect.x + dx, rect.y + dy, rect.w, rect.h]).collect()))
            .collect();
        let clip = if self.app.is_some() { self.rect } else { [self.rect[0], self.rect[1], (self.rect[2] - BAR * self.scale as i32 / 100).max(0), self.rect[3]] };
        let place = |rect: layout::Rect| [rect.x + dx, rect.y + dy, rect.w, rect.h];
        kit.sync(doc, |node| screen.seen(node).map(place), |node| screen.clip(node).map(place), &layers, clip, places);
    }

    // JS が動かした入力欄の選択を、部品に合わせる
    pub(crate) fn follow_field(&mut self) {
        let Some(kit) = self.kit.as_mut() else { return };
        if let (Some(node), Some(live)) = (kit.focused_field(), self.live.as_ref()) {
            kit.follow_selection(live.field_selection(node));
        }
    }

    // ページの入力欄の選択を、ページと画面に合わせる。カーソルが欄の外へ出ていたら、中をスクロールする
    fn sync_field(&mut self) {
        let ratio = self.ratio();
        self.follow_field();
        let Some(kit) = self.kit.as_mut() else { return };
        let scrolls = {
            let mut screen = self.screen.borrow_mut();
            screen.set_field_selection(kit.field_selection());
            let Some(doc) = screen.doc() else { return };
            let px = |v: i32| (f64::from(v) * ratio / 64.0 + 0.5) as i32;
            kit.field_scrolls(|node| {
                let (x, y) = doc.scroll_offset(node);
                (px(x), px(y))
            })
        };
        if scrolls.is_empty() {
            return;
        }
        for (node, (x, y)) in scrolls {
            let units = |v: i32| (f64::from(v) * 64.0 / ratio) as i32;
            self.screen.borrow_mut().edit(node, |doc| doc.set_scroll_offset(node, (units(x), units(y))));
        }
        self.sync_kit();
        self.dirty = true;
    }

    // at を含む、開ける <select> のメニューを出す
    fn open_select(&mut self, target: NodeId) -> bool {
        let Some(kit) = self.kit.as_mut() else { return false };
        let screen = self.screen.borrow();
        let Some(doc) = screen.doc() else { return false };
        let select = core::iter::successors(Some(target), |&n| doc.parent(n)).find(|&n| doc.is_html(n, engine::names::SELECT));
        let Some(select) = select.filter(|&n| doc.attr(n, engine::names::DISABLED).is_none()) else { return false };
        if doc.listbox_rows(select).is_some() {
            let option = core::iter::successors(Some(target), |&n| doc.parent(n)).find(|&n| doc.is_html(n, engine::names::OPTION));
            drop(screen);
            if let (Some(live), Some(option)) = (self.live.as_mut(), option) {
                live.choose(option);
            }
            return true;
        }
        let Some(rect) = screen.seen(select) else { return false };
        kit.open_select(doc, select, Point { x: rect.x + self.rect[0] - self.scroll_x, y: rect.y + rect.h + self.rect[1] - self.scroll as i32 });
        self.dirty = true;
        true
    }

    // JS が focus() で動かしたフォーカスを、部品に伝える
    pub(crate) fn follow_focus(&mut self) {
        let Some(focus) = self.live.as_ref().map(Live::focused) else { return };
        if focus == self.kit_focus {
            return;
        }
        self.finish_field();
        let (Some(live), Some(kit)) = (self.live.as_ref(), self.kit.as_mut()) else { return };
        match live.focused() {
            Some(node) if kit.focus(node) => self.kit_focus = Some(node),
            _ if self.kit_focus.is_some() => {
                kit.blur();
                self.kit_focus = None;
            }
            _ => {}
        }
    }

    // 部品のフォーカスを、ページ（document.activeElement、focus・blur イベント）に伝える
    pub(crate) fn tell_focus(&mut self) {
        // blur で外しただけで、文書のフォーカスは残っている
        if self.asleep {
            return;
        }
        let focus = self.kit.as_ref().and_then(Kit::focused);
        if focus != self.kit_focus {
            self.kit_focus = focus;
            if let Some(live) = self.live.as_mut() {
                live.set_focus(focus);
            }
        }
    }

    // 利用者の操作を受けたことがあるか（引き継いだものを含む）
    pub fn used(&self) -> bool {
        self.live.as_ref().is_some_and(Live::used)
    }

    // 文書のフォーカスのある要素
    pub fn focused(&self) -> Option<NodeId> {
        self.live.as_ref().and_then(Live::focused)
    }

    // ページのフォーカスを node に移す（部品でない要素にも）
    pub fn focus_node(&mut self, node: Option<NodeId>) {
        self.finish_field();
        if let Some(kit) = self.kit.as_mut() {
            kit.blur();
        }
        self.kit_focus = None;
        if let Some(live) = self.live.as_mut() {
            live.set_focus(node);
        }
    }

    // 部品の未確定の文字列を、そのまま確定する
    fn finish_field(&mut self) {
        let effects = match (self.kit.as_mut(), self.screen.borrow().doc()) {
            (Some(kit), Some(doc)) if kit.focused().is_some() => kit.finish(doc),
            _ => return,
        };
        self.apply(effects);
    }

    // またキーを受ける（blur で外したフォーカスを戻す）
    pub fn refocus(&mut self) {
        self.asleep = false;
        self.live.iter_mut().for_each(|live| live.set_focused(true));
        if let Some(node) = self.left.take().filter(|_| self.focused().is_none())
            && self.screen.borrow().doc().is_some_and(|doc| doc.is_alive(node))
            && let Some(live) = self.live.as_mut()
        {
            web::input::focus_element(live.vm(), node);
        }
        if let Some(frame) = self.frames_key() {
            return frame.refocus();
        }
        if let (Some(node), Some(kit)) = (self.focused(), self.kit.as_mut()) {
            kit.focus(node);
        }
        self.touch_caret(false);
    }

    // キーを受けなくなる（ほかのフレームを触った）。文書のフォーカスは残す
    pub fn blur(&mut self) {
        self.asleep = true;
        self.live.iter_mut().for_each(|live| live.set_focused(false));
        self.finish_editor();
        self.finish_field();
        if let Some(frame) = self.frames_key() {
            frame.blur();
        }
        self.media_press = None;
        self.update_media_pointer(None, true);
        if let Some(kit) = self.kit.as_mut() {
            kit.blur();
            self.dirty = true;
        }
    }

    fn kit_event(&mut self, event: Event) {
        if !matches!(event, Event::Tick(_)) {
            let now = live::now_ms();
            self.kit_used = now;
            if now - self.last_kit >= KIT_MS {
                // 間をあけていても、ダブルクリックなどの間隔を正しく測れるように
                self.last_kit = now;
                self.kit_event(Event::Tick(now as u32));
            }
        }
        let effects = {
            let Some(kit) = self.kit.as_mut() else { return };
            let screen = self.screen.borrow();
            let Some(doc) = screen.doc() else { return };
            kit.event(event, doc)
        };
        self.apply(effects);
        self.answer();
        if let Some(top) = self.kit.as_mut().and_then(Kit::take_scrolled) {
            self.scroll = (top.max(0) as u32 * self.unit()).min(self.max_scroll());
            self.dirty = true;
        }
        if !matches!(event, Event::Tick(_)) {
            self.tell_focus();
        }
    }

    // 閉じたダイアログの答えを、ページに渡す
    pub(crate) fn answer(&mut self) {
        let Some(kit) = self.kit.as_mut() else { return };
        let answers = kit.take_answers();
        for (callback, button, text) in answers {
            callback(self, button, &text);
        }
    }

    // 部品で起きたことを、文書に書いてページに伝える
    pub(crate) fn apply(&mut self, effects: Vec<Effect>) {
        let mut left = effects.iter().filter(|effect| effect.value.is_some()).count();
        for effect in effects {
            let node = effect.node;
            if let Some((name, value)) = effect.attr {
                self.screen.borrow_mut().edit(node, |doc| match &value {
                    Some(value) => doc.set_attr(node, name, value),
                    None => {
                        doc.remove_attr(node, name);
                    }
                });
                self.resync = true;
            }
            if let (Some((value, (kind, data))), Some(selection)) = (effect.value, effect.selection) {
                left -= 1;
                // 続けて次の編集もしていたら、もう取り消せない
                let ok = self.live.as_mut().is_none_or(|live| live.before_input(node, data.as_deref(), kind)) || left > 0;
                if ok {
                    self.screen.borrow_mut().edit(node, |doc| doc.set_user_value(node, &value));
                    if let Some(live) = self.live.as_mut() {
                        live.typed(node, data.as_deref(), kind, selection);
                    }
                }
                // ページが値・選択・フォーカスを変えていたら、次のキーの前に部品を合わせる
                if left == 0 {
                    if let (Some(kit), Some(doc)) = (self.kit.as_mut(), self.screen.borrow().doc()) {
                        kit.follow_value(node, doc, !ok);
                    }
                    self.follow_field();
                    self.follow_focus();
                }
                self.resync = true;
            } else if let (Some((start, end, backward)), Some(live)) = (effect.selection, self.live.as_mut()) {
                live.selected(node, start, end, backward);
            }
            if let (Some(option), Some(live)) = (effect.option, self.live.as_mut()) {
                live.choose(option);
            }
            let Some(live) = self.live.as_mut() else { continue };
            for &event in effect.events {
                match event {
                    "click" => live.fire_click(node),
                    "native-submit" => live.submit(node),
                    event => live.fire(node, event),
                }
            }
        }
    }

    // 画面のバッファに、文書と部品を描く。画面に出し直す範囲を返す
    pub fn draw(&mut self, pixels: &mut [u32], width: usize, height: usize, stride: usize) -> Option<[i32; 4]> {
        let doc = self.draw_doc(pixels, stride);
        union(doc, self.draw_kit(pixels, width, height, stride))
    }

    // 文書だけを描く（部品は draw_kit で、ほかのものを重ねてから描く）
    pub fn draw_doc(&mut self, pixels: &mut [u32], stride: usize) -> Option<[i32; 4]> {
        self.dirty = false;
        self.clamp_scroll();
        let area = self.content();
        let height = pixels.len() / stride.max(1);
        self.scrolled = core::mem::replace(&mut self.drawn_scroll, (self.scroll_x, self.scroll as i32)) != self.at() || core::mem::take(&mut self.full);
        let mut screen = self.screen.borrow_mut();
        if self.scrolled {
            // ページをずらすと、上に重ねた絵も一緒に動くので、描き直す
            if self.lidded || screen.visible_media().is_some() || self.kit.as_ref().is_some_and(Kit::popped) {
                screen.invalidate();
            }
            for rect in self.kit.iter().flat_map(Kit::painted) {
                screen.overlaid([rect.x, rect.y, rect.w, rect.h]);
            }
        }
        let changed = if screen.doc().is_some() {
            screen.draw(pixels, stride, area, (self.scroll_x, self.scroll as i32), None)
        } else {
            // 文書がない（読み込む前）ときは白くする
            if self.scrolled {
                fill(pixels, stride, height, area, 0xffffff);
            }
            self.scrolled.then_some(area)
        };
        if let (Some(rect), Some(kit)) = (changed, self.kit.as_mut()) {
            kit.touch(rect);
        }
        changed
    }

    // 前に描いたとき、メニューやダイアログを重ねた
    pub fn popped(&self) -> bool {
        self.kit.as_ref().is_some_and(Kit::popped)
    }

    pub fn draw_kit(&mut self, pixels: &mut [u32], width: usize, height: usize, stride: usize) -> Option<[i32; 4]> {
        self.draw_kit_over(&[], pixels, width, height, stride, |_, _| {})
    }

    // draw_kit と同じ。部品の下を描き直したあと、その所に、文書の上に重なるもの（同じプロセスで動かすページ）と、
    // さらにその上に出る文書の所（covers）も描き直す
    pub fn draw_kit_over(&mut self, covers: &[[i32; 4]], pixels: &mut [u32], width: usize, height: usize, stride: usize, mut over: impl FnMut(&mut [u32], [i32; 4])) -> Option<[i32; 4]> {
        let kit = self.kit.as_mut().filter(|kit| !kit.is_empty())?;
        let mut screen = self.screen.borrow_mut();
        // 部品は、下のページを描き直してから描く
        kit.paint(pixels, width, height, stride, core::mem::take(&mut self.scrolled), |pixels, rect| {
            screen.repaint(pixels, rect);
            over(pixels, rect);
            for &cover in covers {
                if let Some(rect) = intersect(cover, rect) {
                    screen.repaint(pixels, rect);
                }
            }
        })
    }

    // 前の draw と同じバッファの rect を描き直す（上に重ねて描いたものを消す）
    pub fn repaint(&mut self, pixels: &mut [u32], rect: [i32; 4]) {
        let [x, y, w, h] = self.rect;
        let (x0, y0) = (rect[0].max(x), rect[1].max(y));
        let (x1, y1) = ((rect[0] + rect[2]).min(x + w), (rect[1] + rect[3]).min(y + h));
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        self.screen.borrow_mut().repaint(pixels, [x0, y0, x1 - x0, y1 - y0]);
        if let Some(kit) = self.kit.as_mut().filter(|kit| !kit.is_empty()) {
            kit.touch([x0, y0, x1 - x0, y1 - y0]);
        }
        self.dirty = true;
    }

    // 次は全部描き直す
    pub fn invalidate(&mut self) {
        self.screen.borrow_mut().invalidate();
        self.full = true;
        self.dirty = true;
    }

    pub(crate) fn css(&self, at: Point) -> (f64, f64) {
        let ratio = self.ratio();
        (f64::from(at.x - self.rect[0]) / ratio, f64::from(at.y - self.rect[1]) / ratio)
    }

    // つまみを at まで引く
    fn drag_thumb(&mut self, at: Point) {
        let Some((node, vertical, from, start)) = self.thumb else { return };
        let scale = self.screen.borrow().scale64();
        let Some(s) = self.screen.borrow().scroller(node) else { return };
        let [x, y] = s.thumbs(scale);
        let (view, thumb, range, moved) = if vertical {
            (s.view.1, y.map_or(0, |t| t.h), s.max.1 - s.min.1, at.y - from)
        } else {
            (s.view.0, x.map_or(0, |t| t.w), s.max.0 - s.min.0, at.x - from)
        };
        let to = start + (i64::from(moved) * i64::from(range) / i64::from((view - thumb).max(1))) as i32;
        if let Some(live) = self.live.as_mut() {
            if vertical { live.scroll_node(node, s.at.0, to) } else { live.scroll_node(node, to, s.at.1) }
        }
        self.dirty = true;
    }

    // ポインタが動いた（None は外へ出た）。buttons は押しているボタン
    pub fn pointer_move(&mut self, at: Option<Point>, buttons: i32) {
        if buttons != 0 {
            self.touched = live::now_ms();
        }
        if self.thumb.is_some() {
            if let Some(at) = at.filter(|_| buttons & 1 != 0) {
                self.drag_thumb(at);
                return;
            }
            self.thumb = None;
        }
        self.kit_event(at.map_or(Event::Leave, Event::Move));
        if self.drag.is_none() && self.frames_move(at, buttons) {
            return;
        }
        self.update_media_pointer(at, false);
        if self.media_press.is_some() {
            self.dirty = true;
            return;
        }
        let css = at.map(|at| self.css(at));
        if let Some(live) = self.live.as_mut() {
            self.hover = live.pointer_move(css, buttons);
        }
        if let Some(at) = at.filter(|_| buttons & 1 != 0) {
            self.drag_to(at);
        }
    }

    // ページの画素の位置（スクロールを足したもの）
    pub(crate) fn page_px(&self, at: Point) -> (i32, i32) {
        (at.x - self.rect[0] + self.scroll_x, at.y - self.rect[1] + self.scroll as i32)
    }

    fn media_at(&self, at: Point) -> Option<(NodeId, Part)> {
        if !inside(self.content(), at) {
            return None;
        }
        let (x, y) = self.page_px(at);
        self.screen.borrow().media_hit(Point { x, y })
    }

    fn update_media_pointer(&mut self, at: Option<Point>, activity: bool) {
        let moved = self.media_pointer != at;
        self.media_pointer = at;
        let point = at.filter(|&at| inside(self.content(), at)).map(|at| {
            let (x, y) = self.page_px(at);
            Point { x, y }
        });
        let mut screen = self.screen.borrow_mut();
        let under = point.and_then(|p| screen.media_node_at(p));
        let visible = match self.media_press {
            Some((node, _)) => under.filter(|&under| under == node),
            _ if moved || activity => under,
            _ => screen.visible_media().filter(|&node| under == Some(node)),
        };
        if !screen.media_visibility(visible) {
            self.media_deadline = None;
        } else if moved || activity {
            self.media_deadline = Some(live::now_ms() + MEDIA_CONTROLS_MS);
        }
        let hover = point.zip(under).and_then(|(at, node)| screen.media_part(node, at).map(|part| (node, part)));
        let scrub = match (self.media_press, at) {
            (Some((node, Part::Timeline)), Some(at)) => {
                screen.media_position(node, self.page_px(at).0).map(|pos| (node, pos))
            }
            _ => None,
        };
        screen.media_pointer(hover, self.media_press, scrub);
    }

    fn reveal_media_focus(&mut self) {
        let mut screen = self.screen.borrow_mut();
        let shown = screen.media_visibility(self.focused());
        self.media_deadline = shown.then(|| live::now_ms() + MEDIA_CONTROLS_MS);
        if shown {
            self.media_pointer = None;
            screen.media_pointer(None, None, None);
        }
    }

    // Tab。文書の順で、次（back なら前）の要素へフォーカスを移す
    fn step_focus(&mut self, back: bool) {
        let Some(live) = self.live.as_mut() else { return };
        web::input::focus_next(live.vm(), back);
        let node = self.focused();
        self.passed = node.is_none() && self.frames.outside.is_some();
        // iframe の中は、端から始める
        if let Some(frame) = node.and_then(|node| self.frames.frame(node)) {
            frame.left = None;
        }
        self.frames_focus();
        self.follow_focus();
        let effects = self.kit.as_mut().map(Kit::select_line).unwrap_or_default();
        self.apply(effects);
        self.reveal_media_focus();
    }

    fn media_key(&mut self, key: Key) -> bool {
        let Some(live) = self.live.as_mut() else { return false };
        let Some(node) = live.focused() else { return false };
        let action = match key {
            Key::Character(b' ') | Key::Enter => ControlAction::TogglePlayback,
            Key::Left => ControlAction::SeekBy(-5.0),
            Key::Right => ControlAction::SeekBy(5.0),
            Key::Home => ControlAction::SeekFraction(0.0),
            Key::End => ControlAction::SeekFraction(1.0),
            Key::Character(b'm' | b'M') => ControlAction::ToggleMute,
            _ => return false,
        };
        media::control(live.vm(), node, action)
    }

    // 続けて押した回数（1〜3）
    fn count_click(&mut self, at: Point) -> i32 {
        let now = live::now_ms();
        let (last, place, count) = self.clicks;
        let near = (at.x - place.x).abs() <= CLICK_NEAR && (at.y - place.y).abs() <= CLICK_NEAR;
        let count = if now - last <= CLICK_MS && near { count % 3 + 1 } else { 1 };
        self.clicks = (now, at, count);
        count
    }

    // 文書の選択が変わっていたら、画面に写す
    pub(crate) fn sync_selection(&mut self) {
        let Some(live) = self.live.as_mut() else { return };
        let version = live.selection_version();
        if version == self.selection_version {
            return;
        }
        self.selection_version = version;
        let selection = live.selection().map(|(start, end, _)| (start, end));
        self.touch_caret(false);
        self.screen.borrow_mut().set_selection(selection);
        self.dirty = true;
    }

    // 利用者の操作で、文書の選択を変える
    pub(crate) fn select(&mut self, range: Option<(DocPoint, DocPoint)>) {
        if let Some(live) = self.live.as_mut() {
            live.select(range);
        }
        self.sync_selection();
    }

    // 左を押した target から、字を選び始める（mousedown がキャンセルされなかったとき）
    fn start_select(&mut self, target: NodeId, at: Point, clicks: i32, shift: bool) {
        self.drag = None;
        let (x, y) = self.page_px(at);
        let host = self.host_of(target);
        let (caret, unit) = {
            let mut screen = self.screen.borrow_mut();
            // user-select: none の所と、引っ張って動かすもの（リンク・画像）からは選ばない
            if host.is_none() && (!screen.selectable(target) || screen.doc().is_some_and(|doc| draggable(doc, target))) {
                return;
            }
            let caret = match host {
                Some(host) => screen.editor_at(host, x, y),
                None => screen.caret_at(x, y),
            };
            let Some(caret) = caret else {
                drop(screen);
                self.select(None);
                return;
            };
            let unit = match screen.all_root(caret.point.0) {
                Some(el) => screen.doc().map_or((caret.point, caret.point), |doc| around(doc, el)),
                None if clicks == 2 => screen.doc().map_or((caret.point, caret.point), |doc| select::word(doc, caret.point, caret.after)),
                None if clicks >= 3 => screen.paragraph(caret.point.0),
                None => (caret.point, caret.point),
            };
            (caret, unit)
        };
        let Some(live) = self.live.as_mut() else { return };
        if shift && clicks == 1 {
            // 今の選択の起点から広げる
            if let Some((start, end, backward)) = live.selection() {
                let anchor = if backward { end } else { start };
                self.drag = Some(Drag { unit: (anchor, anchor), out: caret.out, clicks, last: (anchor, caret.point), host });
                self.select(Some((anchor, caret.point)));
                return;
            }
        }
        if !live.select_start(caret.point.0) {
            return;
        }
        self.drag = Some(Drag { unit, out: caret.out, clicks, last: unit, host });
        self.select(Some(unit));
    }

    // 字を選んでいるドラッグを at まで広げる
    fn drag_to(&mut self, at: Point) {
        if self.drag.is_none() {
            return;
        }
        // はみ出したら、その分スクロールする
        let [left, top, width, height] = self.content();
        let locked = self.screen.borrow().locked();
        if !locked.0 {
            let over = (at.x - left).min(0) + (at.x - left - width + 1).max(0);
            self.scroll_across(self.scroll_x.saturating_add(over));
        }
        if at.y < top {
            self.scroll_by(i64::from(at.y - top));
        } else if at.y >= top + height {
            self.scroll_by(i64::from(at.y - top - height + 1));
        }
        let (x, y) = self.page_px(at);
        let Some(drag) = self.drag.as_ref() else { return };
        let range = {
            let mut screen = self.screen.borrow_mut();
            let caret = match drag.host {
                Some(host) => screen.editor_at(host, x, y),
                None => screen.caret_at(x, y),
            };
            let Some(caret) = caret else { return };
            let back = caret.out < drag.out;
            let unit = match screen.all_root(caret.point.0) {
                Some(el) => screen.doc().map_or((caret.point, caret.point), |doc| around(doc, el)),
                None if drag.clicks == 2 => screen.doc().map_or((caret.point, caret.point), |doc| select::word(doc, caret.point, caret.after)),
                None if drag.clicks >= 3 => screen.paragraph(caret.point.0),
                None => (caret.point, caret.point),
            };
            if back { (drag.unit.1, unit.0) } else { (drag.unit.0, unit.1) }
        };
        if let Some(drag) = self.drag.as_mut().filter(|drag| drag.last != range) {
            drag.last = range;
            self.select(Some(range));
        }
    }

    // Ctrl+A: 本文をすべて選ぶ
    pub(crate) fn select_all(&mut self) {
        let body = {
            let screen = self.screen.borrow();
            let Some(doc) = screen.doc() else { return };
            let body = doc.descendants(doc.root()).find(|&n| doc.is_html(n, engine::names::BODY));
            body.map(|n| ((n, 0), (n, doc.children(n).count() as u32)))
        };
        if body.is_some() {
            self.select(body);
        }
    }

    pub fn pointer(&mut self, kind: PointerKind, at: Point, mods: (bool, bool)) {
        // ウィンドウが前面に戻る知らせは、押した知らせより後に届くことがある
        if self.asleep && matches!(kind, PointerKind::Down(_)) {
            self.refocus();
        }
        self.touched = live::now_ms();
        let (x, y) = self.css(at);
        if let Some(live) = self.live.as_mut() {
            live.mods = mods;
        }
        let which = |button| (if button == kingy::MouseButton::Right { Mouse::Right } else { Mouse::Left }, if button == kingy::MouseButton::Right { 2 } else { 0 });
        match kind {
            PointerKind::Down(button) => {
                let (mouse, number) = which(button);
                if let Some(hit) = self.kit.as_ref().and_then(|kit| kit.candidate_at(at)) {
                    self.candidate_down[number / 2] = true;
                    if number == 0 && let Some(key) = hit && let Some(host) = self.editing_host() {
                        self.editor_key(host, key, (false, false, false), false);
                    } else if number == 0 && let Some(key) = hit {
                        let effects = {
                            let screen = self.screen.borrow();
                            let Some(doc) = screen.doc() else { return };
                            self.kit.as_mut().unwrap().key(key, false, false, false, doc)
                        };
                        self.apply(effects);
                        self.dirty = true;
                    }
                    return;
                }
                self.finish_editor();
                let kit = self.kit.as_ref().is_some_and(|kit| kit.wants(at));
                self.kit_down[number / 2] = kit;
                // ページの入力欄は、ふつうの要素としてイベントも受け取る
                let field = self.kit.as_ref().and_then(|kit| kit.field_at(at));
                if field.is_some() {
                    let clicks = if number == 0 { self.count_click(at) } else { 1 };
                    if let Some(live) = self.live.as_mut() {
                        let (target, ok) = live.pointer_down(x, y, number as i32, clicks);
                        self.active = Some(target);
                        if !ok {
                            self.kit_down[number / 2] = false;
                            return;
                        }
                    }
                }
                if kit {
                    self.kit_event(Event::Down(at, mouse, Mods { shift: mods.0, ctrl: mods.1, alt: false }));
                    // 入力欄に移ったら、本文の選択は外す
                    let field = self.kit.as_ref().and_then(Kit::focused);
                    if field.is_some_and(|node| self.screen.borrow().doc().is_some_and(|doc| crate::kit::types_text(doc, node))) {
                        self.select(None);
                    }
                    return;
                }
                if self.frames_down(kind, at, mods) {
                    self.dirty = true;
                    return;
                }
                if number == 0 && let Some((node, part)) = self.media_at(at) {
                    self.focus_node(Some(node));
                    self.media_press = Some((node, part));
                    self.update_media_pointer(Some(at), true);
                    self.dirty = true;
                    return;
                }
                let (px, py) = self.page_px(at);
                let thumb = if number == 0 { self.screen.borrow().thumb_at(px, py) } else { None };
                if let Some((node, vertical)) = thumb
                    && let Some(s) = self.screen.borrow().scroller(node)
                {
                    self.thumb = Some(if vertical { (node, true, at.y, s.at.1) } else { (node, false, at.x, s.at.0) });
                    return;
                }
                if let Some(kit) = self.kit.as_mut() {
                    kit.blur();
                }
                self.kit_focus = None;
                let clicks = if number == 0 { self.count_click(at) } else { 1 };
                if let Some(live) = self.live.as_mut() {
                    let (target, ok) = live.pointer_down(x, y, number as i32, clicks);
                    self.active = Some(target);
                    self.pressed = Some(target);
                    if ok && number == 0 && !self.open_select(target) {
                        self.start_select(target, at, clicks, mods.0);
                    }
                }
                self.update_media_pointer(Some(at), true);
            }
            PointerKind::Up(button) => {
                let (mouse, number) = which(button);
                if core::mem::take(&mut self.candidate_down[number / 2]) {
                    return;
                }
                if self.frames_up(kind, at, mods) {
                    self.dirty = true;
                    return;
                }
                if number == 0 && self.thumb.take().is_some() {
                    return;
                }
                if number == 0 && let Some((node, part)) = self.media_press.take() {
                    let action = if part == Part::Timeline {
                        self.screen.borrow().media_position(node, self.page_px(at).0).map(ControlAction::SeekFraction)
                    } else if self.media_at(at) == Some((node, part)) {
                        Some(if part == Part::Play { ControlAction::TogglePlayback } else { ControlAction::ToggleMute })
                    } else {
                        None
                    };
                    if let (Some(live), Some(action)) = (self.live.as_mut(), action) {
                        live.acted();
                        web::input::activate(live.vm()); // ページの pointer_down を通らない
                        media::control(live.vm(), node, action);
                    }
                    self.update_media_pointer(Some(at), true);
                    self.dirty = true;
                    return;
                }
                let pressed = self.active.take().is_some();
                if number == 0 {
                    self.drag = None;
                }
                let kit = core::mem::take(&mut self.kit_down[number / 2]);
                if kit {
                    self.kit_event(Event::Up(at, mouse));
                }
                if kit && !pressed {
                    return;
                }
                if let Some(live) = self.live.as_mut() {
                    let clicks = if number == 0 { self.clicks.2 } else { 1 };
                    live.pointer_up(x, y, number as i32, clicks);
                }
            }
            PointerKind::Wheel(notches) => {
                if let Some(node) = self.kit.as_ref().and_then(|kit| kit.field_at(at)) {
                    let delta = f64::from(notches) * WHEEL as f64;
                    if !self.dispatch_wheel(at, delta, mods) {
                        return;
                    }
                    let offset = |frame: &Frame| frame.screen.borrow().doc().map(|doc| doc.scroll_offset(node));
                    let before = offset(self);
                    self.kit_event(Event::Wheel(at, i32::from(notches)));
                    self.sync_field();
                    if before == offset(self) {
                        self.wheel_page(delta, mods.0);
                    }
                    self.dirty = true;
                    return;
                }
                if self.kit.as_ref().is_some_and(|kit| kit.wants(at)) {
                    self.kit_event(Event::Wheel(at, i32::from(notches)));
                    return;
                }
                self.wheel(at, f64::from(notches) * WHEEL as f64, mods);
            }
            PointerKind::Leave => self.pointer_move(None, 0),
            PointerKind::Move => {}
        }
        self.dirty = true;
    }

    // 押しているボタンを、ここで押したものとして離す必要があるか
    pub fn holding(&self) -> bool {
        self.candidate_down.iter().any(|&down| down) || self.kit_down.iter().any(|&down| down) || self.thumb.is_some() || self.active.is_some() || self.media_press.is_some() || self.frames.grabbed()
    }

    // ホストが受け取ったホイール量（CSS px）を DOM に伝えてからスクロールする。
    pub fn wheel(&mut self, at: Point, delta: f64, mods: (bool, bool)) {
        if self.dispatch_wheel(at, delta, mods) {
            self.wheel_page(delta, mods.0);
        }
    }

    // ネイティブのスクロールビューでは既定の移動量をホストが決める。
    pub fn dispatch_wheel(&mut self, at: Point, delta: f64, mods: (bool, bool)) -> bool {
        if self.frames_wheel(at, delta, mods) {
            return false;
        }
        let (x, y) = self.css(at);
        let Some(live) = self.live.as_mut() else { return true };
        live.mods = mods;
        if !live.wheel(x, y, 0.0, delta) {
            return false;
        }
        let target = live.hit(x, y);
        // Shift を押している間は横へ
        let by = (delta * self.ratio()) as i32;
        !self.glide_from(target, if mods.0 { (by, 0) } else { (0, by) })
    }

    // トラックパッドでスクロールした（by は論理座標。右・下へが正）。使ったら true
    pub fn scroll_fine(&mut self, at: Point, by: (i32, i32), mods: (bool, bool)) -> bool {
        self.touched = live::now_ms();
        self.dirty = true;
        if self.frames_scroll(at, by, mods) {
            return true;
        }
        let field = self.kit.as_ref().and_then(|kit| kit.field_at(at));
        if field.is_none() && self.kit.as_ref().is_some_and(|kit| kit.wants(at)) {
            // 部品はホイールの目盛りで動く
            self.notch += by.1;
            let notches = self.notch / kingy::SCROLL_NOTCH;
            self.notch %= kingy::SCROLL_NOTCH;
            if notches != 0 {
                self.kit_event(Event::Wheel(at, notches));
            }
            return true;
        }
        let device = |v: i32| f64::from(v) * self.scale as f64 / 100.0;
        let (dx, dy) = (device(by.0), device(by.1));
        let (x, y) = self.css(at);
        let ratio = self.ratio();
        if let Some(live) = self.live.as_mut() {
            live.mods = mods;
            if !live.wheel(x, y, dx / ratio, dy / ratio) {
                return true;
            }
        }
        // Shift を押している間は横へ
        let (dx, dy) = if mods.0 && by.0 == 0 { (dy, 0.0) } else { (dx, dy) };
        let (dx, dy) = (self.fine.0 + dx, self.fine.1 + dy);
        let (px, py) = (dx as i32, dy as i32);
        self.fine = (dx - f64::from(px), dy - f64::from(py));
        if self.live.as_mut().is_some_and(|live| live.scroll_inner_pixels(x, y, px, py)) {
            return true;
        }
        if let Some(node) = field {
            let offset = |frame: &Frame| frame.screen.borrow().doc().map(|doc| doc.scroll_offset(node));
            let before = offset(self);
            if let Some(kit) = self.kit.as_mut() {
                kit.scroll_field(at, py);
            }
            self.sync_field();
            if before != offset(self) {
                return true;
            }
        }
        let before = self.at();
        // なめらかなスクロールは、画面に出ている所でやめて、そこから動かす（先に描くのは、いちばん外の文書だけ）
        if self.frames.outside.is_none() {
            let rest = self.catch_up();
            pulse::keep_lead(rest);
        }
        let locked = self.screen.borrow().locked();
        if !locked.0 {
            self.scroll_across(self.scroll_x.saturating_add(px));
        }
        if !locked.1 {
            self.scroll_by(i64::from(py));
        }
        self.at() != before
    }

    // ホイールで、ページを delta（CSS px）だけ動かした。Shift を押している間は横へ。行き先が変われば true
    pub(crate) fn wheel_page(&mut self, delta: f64, shift: bool) -> bool {
        let by = (delta * self.scale as f64 / 100.0) as i32;
        let locked = self.screen.borrow().locked();
        if shift { !locked.0 && self.glide_by(None, (by, 0)) } else { !locked.1 && self.glide_by(None, (0, by)) }
    }

    pub fn scroll_to(&mut self, offset: u32) {
        self.scroll = offset.min(self.max_scroll());
    }

    pub(crate) fn scroll_across(&mut self, x: i32) {
        let (left, right) = self.scroll_sides();
        self.scroll_x = x.clamp(left, right);
    }

    pub(crate) fn scroll_by(&mut self, delta: i64) {
        self.scroll_to(i64::from(self.scroll).saturating_add(delta).clamp(0, i64::from(u32::MAX)) as u32);
    }

    // 2本指で横に動かした。Alt+← か Alt+→ を押したことにする。部品やスクロールには渡さない
    pub fn swiped(&mut self, key: Key) {
        if self.kit.as_ref().is_some_and(|kit| kit.dialog_open() || kit.menu_open()) {
            return;
        }
        self.touched = live::now_ms();
        self.dirty = true;
        if let Some(live) = self.live.as_mut() {
            (live.mods, live.alt, live.numpad) = ((false, false), true, false);
            live.key(key, false, None);
            live.alt = false;
        }
    }

    // キーをページに渡す。ページか部品かスクロールが使ったら true
    // mods = (Shift, Ctrl, Alt)。numpad は、テンキーのキー
    pub fn key(&mut self, key: Key, mods: (bool, bool, bool), numpad: bool) -> bool {
        self.touched = live::now_ms();
        let (shift, ctrl, alt) = mods;
        let modal = self.kit.as_ref().is_some_and(|kit| kit.dialog_open() || kit.menu_open());
        if !modal && let Some(frame) = self.frames_key() {
            let used = frame.key(key, mods, numpad);
            if core::mem::take(&mut frame.passed) {
                self.step_focus(shift || key == Key::BackTab);
                return true;
            }
            return used;
        }
        if let Some(live) = self.live.as_mut() {
            live.mods = (shift, ctrl);
            live.alt = alt;
            live.numpad = numpad;
        }
        self.dirty = true;
        // ダイアログや、選択リストなどのメニューが出ている間は、キーはそれだけに届く
        // 日本語入力が使うキーは、キャンセルされても日本語入力に渡す
        let ime = if modal { None } else { self.kit.as_ref().and_then(|kit| kit.ime_key(key, ctrl)) };
        if !modal && self.live.as_mut().is_some_and(|live| !live.key(key, shift, ime)) && ime.is_none() {
            return true;
        }
        if !modal {
            self.follow_focus();
        }
        if !modal && !ctrl && !alt {
            if self.media_key(key) {
                self.reveal_media_focus();
                return true;
            }
            // iframe の中では、端を越えたら外の文書へ移る
            let steps = matches!(key, Key::Tab | Key::BackTab) && ime.is_none();
            if steps && (self.frames.outside.is_some() || self.screen.borrow().has_media_controls()) {
                self.step_focus(shift || key == Key::BackTab);
                return true;
            }
        }
        if !modal && ctrl && !alt && let Key::Character(c) = key && self.shortcut(c.to_ascii_lowercase(), shift) {
            return true;
        }
        if !modal && let Some(host) = self.editing_host() && self.editor_key(host, key, mods, numpad) {
            return true;
        }
        let focused = modal || self.kit.as_ref().is_some_and(|kit| kit.focused().is_some());
        if !focused && !matches!(key, Key::Tab | Key::BackTab) {
            return !alt && !ctrl && self.scroll_key(key);
        }
        if !self.kit_key(key, numpad, shift, ctrl) {
            return false;
        }
        // 入力欄で使わないキー（ファンクションキー・Esc・Ctrl の組み合わせ）は、使っていないことにする
        let editing = matches!(key, Key::Character(b'a' | b'c' | b'v' | b'x' | b'y' | b'z' | b'A' | b'C' | b'V' | b'X' | b'Y' | b'Z'));
        modal || !(alt || ctrl && !editing || matches!(key, Key::Escape | Key::F1 | Key::F2 | Key::F3 | Key::F4 | Key::F5 | Key::F6 | Key::F7 | Key::F8 | Key::F9 | Key::F10 | Key::F11 | Key::F12))
    }

    // スクロールに使うキーなら動かして true
    fn scroll_key(&mut self, key: Key) -> bool {
        let page = self.rect[3] * 9 / 10;
        let across = self.content()[2] * 9 / 10;
        let line = (WHEEL * self.scale as i64 / 100) as i32;
        // フォーカスか最後に押した所が、中でスクロールできる箱の中なら、その箱を動かす
        let ratio = self.ratio();
        if let Some(node) = self.focused().or(self.pressed) {
            let line = (WHEEL as f64 * ratio) as i32;
            let by = match key {
                Key::Up => (0, -line),
                Key::Down => (0, line),
                Key::Left => (-line, 0),
                Key::Right => (line, 0),
                Key::PageUp => (0, -page),
                Key::PageDown | Key::Character(b' ') => (0, page),
                Key::Home => (0, i32::MIN / 2),
                Key::End => (0, i32::MAX / 2),
                _ => (0, 0),
            };
            if by != (0, 0) && self.glide_from(node, by) {
                return true;
            }
        }
        let by = match key {
            Key::Up => (0, -line),
            Key::Down => (0, line),
            // 横に動けないページでは使わない
            Key::Left | Key::Right if self.scroll_sides() == (0, 0) => return false,
            Key::Left => (-line, 0),
            Key::Right => (line, 0),
            Key::PageUp => (0, -page),
            // 縦書きのページでは、文章の進む向きへ動く
            Key::Character(b' ') if self.screen.borrow().sideways() => (if self.scroll_sides().0 < 0 { -across } else { across }, 0),
            Key::PageDown | Key::Character(b' ') => (0, page),
            Key::Home => (0, i32::MIN / 2),
            Key::End => (0, i32::MAX / 2),
            _ => return false,
        };
        let locked = self.screen.borrow().locked();
        if if by.0 != 0 { locked.0 } else { locked.1 } {
            return false;
        }
        self.glide_by(None, by);
        true
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        self.screen.borrow_mut().clear();
        self.live = None;
    }
}

// 引っ張って動かすもの（リンク・画像・draggable）の中か
fn draggable(doc: &engine::Document, node: NodeId) -> bool {
    let mut at = Some(node);
    while let Some(n) = at {
        if doc.kind(n) == engine::NodeKind::Element {
            if let Some(v) = doc.attr(n, engine::names::DRAGGABLE) {
                return v.eq_ignore_ascii_case("true");
            }
            if (doc.is_html(n, engine::names::A) && doc.attr(n, engine::names::HREF).is_some()) || doc.is_html(n, engine::names::IMG) {
                return true;
            }
        }
        at = doc.parent(n);
    }
    false
}

// 要素の前と後ろの位置（要素をまるごと選ぶ）
fn around(doc: &engine::Document, el: NodeId) -> (DocPoint, DocPoint) {
    let Some(parent) = doc.parent(el) else { return ((el, 0), (el, doc.children(el).count() as u32)) };
    let i = doc.children(parent).position(|c| c == el).unwrap_or(0) as u32;
    ((parent, i), (parent, i + 1))
}

// 画面の大きさ（画素）と、ウィンドウの外側の大きさ（論理）
pub struct Viewport {
    pub screen: (u64, u64),
    pub outer: Option<(u64, u64)>,
}

fn fill(pixels: &mut [u32], stride: usize, height: usize, rect: [i32; 4], color: u32) {
    let [x, y, w, h] = rect;
    let (x0, y0) = (x.max(0) as usize, y.max(0) as usize);
    let (x1, y1) = ((x + w).max(0) as usize, ((y + h).max(0) as usize).min(height));
    for row in y0..y1 {
        let start = row * stride;
        if let Some(line) = pixels.get_mut(start + x0..start + x1.min(stride)) {
            line.fill(color);
        }
    }
}
