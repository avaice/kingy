use crate::{
    graphics::{self, ORIGIN, Rect},
    launcher, memory, process, system_ui, timer,
};
use crate::table::Table;
use crate::embed;
use graphics::TOP_ROWS;
mod effects;
use effects::Action;
use ::touchpad::Phase;

pub const BACKGROUND: u32 = 0x3A6EA5;

// ウィンドウの枠
const GRIP: usize = 12; // 右下の角からこの範囲をつかむと、大きさを変える
const GHOST: usize = 3; // 動かしている間に描く枠の太さ
const KEEP: usize = 32; // 画面の外へ動かしても、窓の横はこれだけ画面に残す

// タイトルバーのボタン（右から）
const CLOSE: usize = 0;
const MAXIMIZE: usize = 1;
const MINIMIZE: usize = 2;

const OUTLINE: u32 = 0x14161A; // 動かしている間の枠
const WHITE: u32 = 0xFFFFFF;
const BODY: u32 = 0x000000; // アプリの画面のまわり
const NO_FRAME: u32 = 0xBCC1CA; // シェルが枠の絵をくれないときの枠
const BUTTON_STATES: usize = 7; // ボタンの絵の列: 前面・背面・乗った（前面）・乗った（背面）・押した・使えない（前面）・使えない（背面）

// 枠の寸法（論理）。シェルが FRAME_STYLE で決める
#[derive(Clone, Copy, PartialEq)]
pub struct Layout {
    pub title: usize,           // 枠の上端から、アプリの画面まで
    pub edge: usize,            // 左右と下の枠の太さ
    pub button: (usize, usize), // タイトルバーのボタンの幅と高さ
    pub close: usize,           // 0 は従来の等幅ボタン
    pub effects: u8,            // 0x80: glass, 0..1: quality, 2: shadow, 3: motion
    pub gap: usize,             // ボタンの間
    pub right: usize,           // 枠の右端から、いちばん右のボタンまで
    pub top: usize,             // 枠の上端から、ボタンまで
    pub radius: usize,          // タイトルバーの上の角の丸の半径
}

const DEFAULT_LAYOUT: Layout = Layout { title: 25, edge: 2, button: (20, 18), close: 0, effects: 0, gap: 2, right: 4, top: 4, radius: 0 };

// bits 4–5: selection palette, bit 6: flat controls. The shell alone writes.
pub fn appearance() -> u8 {
    layout().effects
}

fn layout() -> Layout {
    desktop().layout
}

// シェルが描いた絵。1 画素が u32 で、上位 8 bit が不透明度
#[derive(Clone, Copy)]
struct Image {
    addr: usize, // 続いたページ
    pages: usize,
    width: usize,
    height: usize,
}

impl Image {
    // RGBA の並び（canvas の ImageData と同じ）から作る
    fn new(rgba: &[u8], width: usize) -> Option<Self> {
        let height = if width == 0 { 0 } else { rgba.len() / 4 / width };
        if height == 0 || rgba.len() != width * height * 4 {
            return None;
        }
        let pages = rgba.len().div_ceil(memory::PAGE_SIZE);
        let addr = memory::alloc_contiguous(pages)?;
        for (i, p) in rgba.chunks_exact(4).enumerate() {
            let pixel = u32::from(p[3]) << 24 | u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2]);
            unsafe { core::ptr::write((addr as *mut u32).add(i), pixel) };
        }
        Some(Self { addr, pages, width, height })
    }

    fn at(self, x: usize, y: usize) -> u32 {
        if x >= self.width || y >= self.height {
            return 0;
        }
        unsafe { core::ptr::read((self.addr as *const u32).add(y * self.width + x)) }
    }

    fn free(self) {
        for page in 0..self.pages {
            memory::free(self.addr + page * memory::PAGE_SIZE);
        }
    }
}

const MIN_WIDTH: usize = 200;
const MIN_HEIGHT: usize = 144;
const CLICK_QUEUE_SIZE: usize = 32;
const EVENT_QUEUE_SIZE: usize = 64;
pub const OVERLAYS: usize = 8; // シェル（デスクトップ）が最前面に表示できる矩形の数
const GLASS_ALPHA: u32 = 0xC0; // 透かす矩形で、シェルの絵を重ねる濃さ

// マウスのボタン（PS/2 のパケットと同じビット）
pub const LEFT: u8 = 1;
pub const RIGHT: u8 = 2;

// アプリに渡すマウスの出来事
const MOVE: u64 = 1;
const DOWN: u64 = 2;
const UP: u64 = 3;
const WHEEL: u64 = 4;
const LEAVE: u64 = 5;
const SCROLL: u64 = 6; // トラックパッドのスクロール（scroll_event）

#[derive(Clone, Copy)]
struct Window {
    bounds: Rect,
    minimized: bool,
    drawn: bool, // アプリが一度でも画面に出した。それまで窓を見せない（起動中の黒い窓を出さない）
    maximized: bool,
    background: bool, // デスクトップ。枠なしで作業領域いっぱいに、一番後ろに置く
    fullscreen: bool, // 枠なしで画面いっぱいに出す。前面にいる間だけ
    fixed: bool, // ユーザーは大きさを変えられない（アプリは変えられる）
    min: (usize, usize), // 窓の大きさ（枠を含む。論理）の範囲
    max: (usize, usize),
    damage: Option<Rect>,
    client: (usize, usize), // アプリの画面の大きさ（論理）。大きさを変え終えたときに決まる
    seen: (usize, usize),   // アプリに伝えた大きさ。アプリが描いているのはこの大きさ
    target: (usize, usize),
    entering: Option<Action>,
    light: [u16; 3],
    frame: Option<(Image, usize)>, // シェルが描いた枠の絵と、その上の枠の高さ（画素）
}

impl Window {
    const EMPTY: Self = Self {
        bounds: Rect::new(0, 0, 0, 0),
        minimized: false,
        drawn: false,
        maximized: false,
        background: false,
        fullscreen: false,
        fixed: false,
        min: (MIN_WIDTH, MIN_HEIGHT),
        max: (usize::MAX, usize::MAX),
        damage: None,
        client: (0, 0),
        seen: (0, 0),
        frame: None,
        target: (0, 0),
        entering: None,
        light: [0; 3],
    };

    fn shown(self) -> bool {
        self.drawn && !self.minimized
    }

    // 枠がない
    fn bare(self) -> bool {
        self.background || self.fullscreen
    }

    fn bounds(self) -> Rect {
        if self.fullscreen {
            Rect::new(ORIGIN, 0, graphics::width(), graphics::height())
        } else if self.background {
            Rect::new(ORIGIN, 0, graphics::width(), graphics::height())
        } else if self.maximized {
            let area = desk();
            Rect::new(area.x, area.y, area.w.min(self.max.0), area.h.min(self.max.1))
        } else {
            self.bounds
        }
    }
}

#[derive(Clone, Copy)]
enum Drag {
    Move { task: usize, dx: usize, dy: usize },
    Resize { task: usize, dx: usize, dy: usize },
}

struct Desktop {
    windows: Table<Window>, // タスクの番号で引く
    order: Table<usize>,    // 奥から手前。0 は空き
    drag: Option<Drag>,
    outline: Option<Rect>, // 動かしている間、画面に描いている行き先の枠
    click_start: Option<(usize, usize)>,
    clicks: [u64; CLICK_QUEUE_SIZE],
    click_read: usize,
    click_write: usize,
    events: [u64; EVENT_QUEUE_SIZE],
    event_read: usize,
    event_write: usize,
    capture: u8, // 前面のアプリの中で押し始めて、まだ離していないボタン
    hover: bool, // ポインターが前面のアプリの中にある（押したまま外へ出ている間も）
    button_hot: Option<(usize, usize)>,  // ポインターが乗っているタイトルバーのボタン（タスクと、右から何番目か）
    button_down: Option<(usize, usize)>, // 押し始めたボタン。同じボタンの上で離したら実行する
    title_click: Option<(usize, u64, usize, usize)>, // 直前にタイトルバーを押したタスク・時刻・場所
    last_hover: u64,
    layout_changed: bool,
    overlay_task: usize,       // overlays を指定したタスク（シェル）
    overlays: [Rect; OVERLAYS], // シェルの画面の中の矩形（画素）。全部の窓より前に表示する
    overlay_glass: u8,          // overlays のうち、後ろをぼかして透かすもの（ビットの位置が番号）
    backdrops: [Option<graphics::glass::Backdrop>; OVERLAYS], // 透かす矩形の後ろに置く、シェルが描く前の絵
    shell_events: [u64; EVENT_QUEUE_SIZE], // overlays の中のポインターの知らせ。前面かどうかに関わらずシェルに渡す
    shell_read: usize,
    shell_write: usize,
    shell_capture: u8, // overlays の中で押し始めて、まだ離していないボタン
    shell_hover: bool, // ポインターが overlays の中にある（押したまま外へ出ている間も）
    reserved: usize,   // シェルが画面の下に取った高さ（論理）。窓はその上に置く
    layout: Layout,
    buttons: Option<Image>, // シェルが描いたタイトルバーのボタンの絵。あれば、枠の絵が届くまで窓を出さない
}

static mut DESKTOP: Desktop = Desktop {
    windows: Table::new(&Window::EMPTY),
    order: Table::new(&0),
    drag: None,
    outline: None,
    click_start: None,
    clicks: [0; CLICK_QUEUE_SIZE],
    click_read: 0,
    click_write: 0,
    events: [0; EVENT_QUEUE_SIZE],
    event_read: 0,
    event_write: 0,
    capture: 0,
    hover: false,
    button_hot: None,
    button_down: None,
    title_click: None,
    last_hover: 0,
    layout_changed: false,
    overlay_task: 0,
    overlays: [Rect::new(0, 0, 0, 0); OVERLAYS],
    overlay_glass: 0,
    backdrops: [const { None }; OVERLAYS],
    shell_events: [0; EVENT_QUEUE_SIZE],
    shell_read: 0,
    shell_write: 0,
    shell_capture: 0,
    shell_hover: false,
    reserved: 0,
    layout: DEFAULT_LAYOUT,
    buttons: None,
};

// 入力・描画とも割り込みを止めた状態で呼ぶ。
fn desktop() -> &'static mut Desktop {
    unsafe { &mut *(&raw mut DESKTOP) }
}

// 窓を置く所。シェルが下に取った所（バー）を除く
fn work_area() -> Rect {
    Rect::new(0, 0, graphics::width(), graphics::height() - desktop().reserved.min(graphics::height() / 2))
}

fn screen() -> Rect {
    Rect::new(0, 0, graphics::width(), graphics::height())
}

// シェルが画面の下に height（論理）だけ取る。最大化した窓は、その上に収め直す
pub fn reserve(height: usize) {
    let desktop = desktop();
    if desktop.reserved == height {
        return;
    }
    desktop.reserved = height;
    for task in desktop.order.iter().copied().filter(|&task| task != 0) {
        let window = &mut desktop.windows[task];
        if !window.background && !window.maximized {
            place(window, window.bounds.w, window.bounds.h);
        }
        commit(task);
    }
    desktop.layout_changed = true;
}

// 窓の座標は、横を ORIGIN だけずらして持つ（画面の左にはみ出せるように）
fn desk() -> Rect {
    Rect { x: ORIGIN, ..work_area() }
}

// task 番目まで使えるようにする（process::slot）。メモリが足りなければ false
pub fn reach(task: usize) -> bool {
    let desktop = desktop();
    desktop.windows.reach(task) && desktop.order.reach(task)
}

const CASCADE: usize = 4; // 新しい窓を、この数ごとに左上から少しずつずらして置く

fn default_bounds(task: usize) -> Rect {
    let area = desk();
    let step = (task + CASCADE - 1) % CASCADE + 1;
    Rect::new(
        area.x + area.w * step / (5 * (CASCADE + 1)),
        area.y + area.h * step / (5 * (CASCADE + 1)),
        area.w * 4 / 5,
        area.h * 4 / 5,
    )
}

// 大きさ（枠を含む。論理）をアプリが決めた範囲と作業領域に収める。room はそこから広げられる大きさ
fn fit(window: &Window, width: usize, height: usize, room: (usize, usize)) -> (usize, usize) {
    let fit = |v: usize, min: usize, max: usize, room: usize| v.max(min).min(max.min(room));
    (fit(width, window.min.0, window.max.0, room.0), fit(height, window.min.1, window.max.1, room.1))
}

// 窓の大きさを変えて、作業領域からはみ出さないよう動かす
fn place(window: &mut Window, width: usize, height: usize) {
    let area = desk();
    let (w, h) = fit(window, width, height, (area.w, area.h));
    let bounds = &mut window.bounds;
    (bounds.w, bounds.h) = (w, h);
    bounds.x = bounds.x.clamp(area.x, area.right() - w);
    bounds.y = bounds.y.clamp(area.y, area.bottom() - h);
}

pub fn reset_layout() {
    effects::cancel();
    graphics::glass::discard_cache();
    clear_clicks();
    let desktop = desktop();
    for task in desktop.order.iter().copied().filter(|&task| task != 0) {
        let window = &mut desktop.windows[task];
        window.fullscreen = false;
        window.bounds = default_bounds(task);
        place(window, window.bounds.w, window.bounds.h);
        commit(task);
    }
    stop_drag();
}

// 窓の中身の大きさ（論理）
fn client_of(window: Window) -> (usize, usize) {
    let frame = window.bounds();
    if window.bare() {
        return (frame.w, frame.h);
    }
    let layout = layout();
    (frame.w.saturating_sub(2 * layout.edge), frame.h.saturating_sub(layout.title + layout.edge))
}

// いまの窓の大きさを、アプリの画面の大きさにする。アプリは次に大きさを聞いたときに知る
fn commit(task: usize) {
    let window = &mut desktop().windows[task];
    window.client = client_of(*window);
}

// アプリの画面の大きさ（論理）。アプリに伝えたことにはしない
pub fn client(task: usize) -> (usize, usize) {
    match desktop().windows.get(task).filter(|_| process::is_app(task)) {
        Some(window) => window.client,
        None => (graphics::width(), graphics::height()),
    }
}

// アプリに画面の大きさを伝える（論理）。これ以降、アプリはこの大きさで描いているものとして写す
pub fn client_size(task: usize) -> (usize, usize) {
    let Some(window) = desktop().windows.get_mut(task).filter(|_| process::is_app(task)) else {
        return (graphics::width(), graphics::height());
    };
    window.seen = window.client;
    window.client
}

pub fn open(task: usize) {
    let app = process::app(task);
    let (min, max) = launcher::size_limits(app);
    // アプリが決めるのは中身の大きさ。0 は決めない
    let layout = layout();
    let outer = |(w, h): (usize, usize), none: (usize, usize)| {
        (if w == 0 { none.0 } else { w + 2 * layout.edge }, if h == 0 { none.1 } else { h + layout.title + layout.edge })
    };
    let desktop = desktop();
    let window = &mut desktop.windows[task];
    if let Some((image, _)) = window.frame.take() {
        image.free();
    }
    *window = Window {
        bounds: default_bounds(task),
        entering: Some(Action::Open),
        fixed: !launcher::resizable(app),
        min: outer(min, Window::EMPTY.min),
        max: outer(max, Window::EMPTY.max),
        ..Window::EMPTY
    };
    place(window, window.bounds.w, window.bounds.h);
    commit(task);
    desktop.windows[task].seen = desktop.windows[task].client;
    if let Some(slot) = desktop.order.iter_mut().find(|slot| **slot == 0) {
        *slot = task;
    }
}

// task をデスクトップの窓にする
pub fn open_background(task: usize) {
    let desktop = desktop();
    desktop.windows[task] = Window { background: true, fixed: true, ..Window::EMPTY };
    commit(task);
    desktop.windows[task].seen = desktop.windows[task].client;
    // order の先頭（一番後ろ）に入れる
    if let Some(free) = desktop.order.iter().position(|&id| id == 0) {
        desktop.order[..=free].rotate_right(1);
        desktop.order[0] = task;
    }
}

// アプリが一度でも画面に出した
pub fn drawn(task: usize) -> bool {
    desktop().windows.get(task).is_some_and(|window| window.drawn)
}

// 窓の大きさ（枠を含む。論理）。窓がなければ None
pub fn outer_size(task: usize) -> Option<(usize, usize)> {
    let desktop = desktop();
    let frame = desktop.windows[task].bounds();
    (task != 0 && !desktop.windows[task].background && desktop.order.contains(&task)).then_some((frame.w, frame.h))
}

// アプリが窓の大きさ（枠を含む。論理）を変える。作業領域に収めた大きさを返す
pub fn resize(task: usize, width: usize, height: usize) -> Option<(usize, usize)> {
    outer_size(task)?;
    let desktop = desktop();
    let window = &mut desktop.windows[task];
    place(window, width, height);
    window.maximized = false;
    commit(task);
    desktop.layout_changed = true;
    Some((window.bounds.w, window.bounds.h))
}

// 前面のアプリが全画面で出ている
pub fn fullscreen() -> bool {
    desktop().windows.get(process::foreground()).is_some_and(|window| window.fullscreen)
}

// 前面のアプリの窓を、枠もバーもない全画面にするか、元の窓に戻す。アプリは次に大きさを聞いたときに知る
pub fn set_fullscreen(on: bool) {
    let task = process::foreground();
    let desktop = desktop();
    if desktop.windows[task].fullscreen == on {
        return;
    }
    stop_drag();
    desktop.windows[task].fullscreen = on;
    commit(task);
    desktop.layout_changed = true;
}

// ほかの窓やバーを出す前に呼ぶ。全画面だったら true（呼び出し側が全体を描き直す）
pub fn end_fullscreen() -> bool {
    let on = fullscreen();
    if on {
        set_fullscreen(false);
    }
    on
}

// task（シェル）の画面のうち areas（画素）を、全部の窓より前に表示する。glass のビットが立った矩形は、後ろをぼかして透かす
pub fn set_overlays(task: usize, areas: &[Rect], glass: u8) {
    let desktop = desktop();
    let mut next = [Rect::new(0, 0, 0, 0); OVERLAYS];
    for (slot, area) in next.iter_mut().zip(areas) {
        *slot = *area;
    }
    if desktop.overlay_task == task && desktop.overlays == next && desktop.overlay_glass == glass {
        return;
    }
    // 新しく透かす矩形は、シェルがまだその中を描いていないうちに、今の絵を写しておく
    let mut backdrops = [const { None }; OVERLAYS];
    for (i, area) in next.iter().enumerate().filter(|&(i, _)| glass >> i & 1 != 0) {
        let same = (0..OVERLAYS).find(|&j| desktop.overlay_task == task && desktop.overlay_glass >> j & 1 != 0 && desktop.overlays[j] == *area);
        backdrops[i] = match same {
            Some(j) => desktop.backdrops[j].take(),
            None => process::screen(task).and_then(|screen| {
                let (source, _) = view(desktop.windows[task]);
                let part = area.intersect(Rect::new(0, 0, source.w, source.h))?;
                graphics::glass::Backdrop::capture(screen, graphics::pixel_width(), source.x + part.x, source.y + part.y, part.w, part.h)
            }),
        };
    }
    (desktop.overlay_task, desktop.overlays, desktop.overlay_glass, desktop.backdrops) = (task, next, glass, backdrops);
    desktop.layout_changed = true;
}

// 今、最前面に表示している矩形（窓の座標の画素）。全画面のアプリが前面にいる間と、確認の画面を出している間は出さない
fn overlays(desktop: &Desktop) -> impl Iterator<Item = Rect> + '_ {
    overlay_parts(desktop).map(|(area, _, _)| area)
}

// overlays と、それを透かすかどうか（ガラスの効果が切ってあれば透かさない）
fn overlay_parts(desktop: &Desktop) -> impl Iterator<Item = (Rect, bool, usize)> + '_ {
    let task = desktop.overlay_task;
    let active = task != 0 && !process::confirming() && !fullscreen();
    let dest = active.then(|| view(desktop.windows[task]).1);
    let glass = if effects::quality() > 1 { desktop.overlay_glass } else { 0 };
    desktop.overlays.iter().enumerate().filter_map(move |(i, area)| {
        let dest = dest?;
        let area = Rect::new(dest.x + area.x, dest.y + area.y, area.w, area.h).intersect(dest)?;
        Some((area, glass >> i & 1 != 0, i))
    })
}

fn glass_overlays(desktop: &Desktop) -> impl Iterator<Item = Rect> + '_ {
    overlay_parts(desktop).filter(|&(_, glass, _)| glass).map(|(area, _, _)| area)
}

fn in_overlay(px: usize, py: usize) -> bool {
    overlays(desktop()).any(|area| area.contains(px, py))
}

pub fn remove(task: usize) {
    let old = desktop().windows[task];
    if process::is_desktop(task) {
        effects::cancel();
        graphics::glass::discard_cache();
    }
    if old.shown() && old.entering.is_none() && !effects::active() {
        effects::begin(task, old, Action::Close);
    }
    let desktop = desktop();
    if desktop.overlay_task == task {
        desktop.overlay_task = 0;
        desktop.backdrops = [const { None }; OVERLAYS];
    }
    if process::is_desktop(task) {
        // シェルが終わった。次のシェルが描くまでは、枠の絵なしで窓を出す
        if let Some(image) = desktop.buttons.take() {
            image.free();
        }
        desktop.layout_changed = true;
    }
    if let Some((image, _)) = desktop.windows[task].frame.take() {
        image.free();
    }
    desktop.windows[task] = Window::EMPTY;
    if let Some(slot) = desktop.order.iter_mut().find(|slot| **slot == task) {
        *slot = 0;
    }
    stop_drag();
}

pub fn raise(task: usize) {
    let desktop = desktop();
    let Some(i) = desktop.order.iter().position(|&id| id == task) else {
        return;
    };
    if desktop.windows[task].background {
        return stop_drag();
    }
    desktop.order[i..].rotate_left(1);
    if desktop.windows[task].minimized {
        desktop.windows[task].entering = Some(Action::Restore);
    }
    desktop.windows[task].minimized = false;
    stop_drag();
}

pub fn hide(task: usize) {
    let old = desktop().windows[task];
    if !effects::active() {
        effects::begin(task, old, Action::Minimize);
    }
    let desktop = desktop();
    desktop.windows[task].minimized = true;
    desktop.windows[task].entering = None;
    stop_drag();
}

pub fn minimized(task: usize) -> bool {
    desktop().windows.get(task).is_some_and(|window| window.minimized)
}

pub fn front() -> Option<usize> {
    let desktop = desktop();
    desktop.visible().last()
}

// 見えている窓の、画面の中の範囲（画素）。手前から
pub fn window_areas() -> impl Iterator<Item = Rect> {
    let desktop = desktop();
    desktop
        .visible()
        .rev()
        .filter(|&task| !desktop.windows[task].background)
        .filter_map(|task| graphics::unshift(desktop.windows[task].bounds().pixels()))
}

impl Desktop {
    fn visible(&self) -> impl DoubleEndedIterator<Item = usize> + '_ {
        self.order
            .iter()
            .copied()
            .filter(|&task| task != 0 && self.windows[task].shown() && self.framed(self.windows[task]))
    }

    // シェルが枠を描いているなら、その窓の枠の絵が届いている
    fn framed(&self, window: Window) -> bool {
        window.bare() || window.frame.is_some() || self.buttons.is_none()
    }
}

// アプリの画面のバッファの中で、アプリが描く範囲
pub fn app_pixels() -> Rect {
    let top = graphics::px(TOP_ROWS);
    Rect::new(0, top, graphics::pixel_width(), graphics::pixel_height())
}

pub fn invalidate(task: usize, area: Rect) {
    if let Some(area) = app_pixels().intersect(area) {
        let desktop = desktop();
        if !desktop.windows[task].drawn {
            desktop.windows[task].drawn = true;
            desktop.layout_changed = true;
        }
        let damage = &mut desktop.windows[task].damage;
        *damage = Some(damage.map_or(area, |old| old.union(area)));
    }
}

// Rebuild a clipped region back to front. A translucent title samples the
// pixels below it, so include the whole filter strip before painting.
fn scene(desktop: &Desktop, area: Rect, skip: Option<usize>) {
    graphics::view(area, || {
        for task in desktop.visible() {
            if skip == Some(task) {
                continue;
            }
            let window = desktop.windows[task];
            if window.fullscreen {
                paint(window.bounds(), BODY);
            } else if !window.background {
                draw_frame(window, task);
            }
            let (source, dest) = view(window);
            if let Some(screen) = process::screen(task) {
                graphics::blit(screen, source, dest, dest);
            }
            if task == desktop.overlay_task {
                for (area, glass, i) in overlay_parts(desktop) {
                    if let (true, Some(backdrop)) = (glass, &desktop.backdrops[i]) {
                        backdrop.draw(area);
                    }
                }
            }
        }
        if let Some(screen) = process::screen(desktop.overlay_task) {
            let (source, dest) = view(desktop.windows[desktop.overlay_task]);
            for (overlay, glass, _) in overlay_parts(desktop) {
                if !glass {
                    graphics::blit(screen, source, dest, overlay);
                    continue;
                }
                graphics::glass::blur_overlay(overlay, effects::quality() == 3);
                let stride = graphics::pixel_width();
                let from = screen + (source.y * stride + source.x) * graphics::BYTES_PER_PIXEL;
                graphics::blend_image(from, stride, dest, overlay, GLASS_ALPHA);
            }
        }
    });
}

// whole_glass: 透かす矩形の後ろが変わったので、矩形全体をぼかし直す
fn repaint(desktop: &Desktop, mut area: Rect, whole_glass: bool) {
    if effects::quality() > 1 {
        // Include connected title strips, even when windows overlap.
        loop {
            let before = area;
            for glass in glass_overlays(desktop).filter(|_| whole_glass) {
                if glass.intersect(area).is_some() {
                    area = area.union(glass);
                }
            }
            for task in desktop.visible() {
                let win = desktop.windows[task];
                if win.bare() {
                    continue;
                }
                let rect = win.bounds().pixels();
                let title = Rect::new(rect.x, rect.y, rect.w, content(win).y - rect.y);
                if title.intersect(area).is_some() {
                    area = area.union(title);
                }
            }
            if area == before {
                break;
            }
        }
    }
    if let Some(clip) = graphics::unshift(area) {
        graphics::compose(|| {
            scene(desktop, clip, None);
            clip
        });
    }
}

pub fn draw() {
    let desktop = desktop();
    let all = screen().pixels();
    let front = process::foreground();
    // Superseded transitions must never mask a replacement task.
    if effects::skip().is_some_and(|id| id != front) {
        effects::cancel()
    }
    graphics::compose(|| {
        system_ui::paint_background();
        scene(desktop, all, effects::skip());
        if desktop.visible().last() == Some(front) {
            let w = desktop.windows[front];
            if let Some(action) = w.entering {
                if effects::begin(front, w, action) {
                    system_ui::paint_background();
                    scene(desktop, all, Some(front));
                }
            }
        }
        if core::mem::take(&mut desktop.layout_changed) {
            process::wake_all(); // 窓の大きさや並びが変わった
        }
        for window in desktop.windows.iter_mut() {
            window.damage = None;
        }
        for i in 0..desktop.order.len() {
            let id = desktop.order[i];
            if id != 0 && desktop.windows[id].shown() && desktop.framed(desktop.windows[id]) {
                desktop.windows[id].entering = None;
            }
        }
        all
    });
    if effects::active() && !effects::tick() {
        desktop.layout_changed = true
    }
    if let Some(area) = desktop.outline {
        paint_outline(area);
    }
}

fn hover_step() {
    if !effects::motion() {
        return;
    }
    let d = desktop();
    let now = effects::now();
    let elapsed = now.saturating_sub(d.last_hover).clamp(1, 32) as u16;
    d.last_hover = now;
    for i in 0..d.order.len() {
        let task = d.order[i];
        if task == 0 {
            continue;
        }
        let win = &mut d.windows[task];
        let old = win.light;
        for (index, v) in win.light.iter_mut().enumerate() {
            if d.button_hot == Some((task, index)) {
                *v = (*v + elapsed * 256 / 100).min(256);
            } else {
                *v = v.saturating_sub(elapsed * 256 / 150);
            }
        }
        if old != win.light && win.shown() && !win.bare() {
            let r = win.bounds().pixels();
            repaint(d, Rect::new(r.x, r.y, r.w, graphics::px(d.layout.title) + 1), true);
        }
    }
}

pub fn flush() {
    if process::at_home() {
        effects::cancel();
        return;
    }
    if process::confirming() {
        effects::cancel();
        return system_ui::update_progress();
    }
    if effects::active() {
        if effects::tick() {
            return;
        }
        return draw();
    }
    if desktop().layout_changed {
        return draw();
    }
    hover_step();
    let desktop = desktop();
    let mut redrawn = false;
    for i in 0..desktop.order.len() {
        let task = desktop.order[i];
        redrawn |= task != 0 && flush_window(desktop, i, task);
    }
    if let Some(area) = desktop.outline.filter(|_| redrawn) {
        paint_outline(area);
    }
}

// アプリが present した変更は、表示周期を待たずに画面に出す。システムコールの中（割り込みは止まっている）で呼ぶ
pub fn present(task: usize) {
    if effects::active() || system_ui::booting() || process::at_home() || process::confirming() || desktop().layout_changed {
        return;
    }
    let desktop = desktop();
    // 最前面の矩形は、絵を出した後に変わる。古い矩形に新しい絵を出さないよう、flush でまとめて出す
    if task == desktop.overlay_task {
        return;
    }
    let Some(i) = desktop.order.iter().position(|&id| id == task) else { return };
    if flush_window(desktop, i, task) {
        if let Some(area) = desktop.outline {
            paint_outline(area);
        }
    }
}

// order の i 番目の task の変更を画面に出す。出したら true
fn flush_window(desktop: &mut Desktop, i: usize, task: usize) -> bool {
    let window = &mut desktop.windows[task];
    let Some(area) = window.damage.take().filter(|_| window.shown()) else { return false };
    redraw_app(desktop, i, task, area, true);
    true
}

// 窓の座標で、画面の中だけに描く
fn on_desk(draw: impl FnOnce()) {
    graphics::view(screen().pixels(), draw);
}

fn paint(area: Rect, rgb: u32) {
    graphics::rect_rgb(area.x, area.y, area.w, area.h, rgb);
}

pub fn inset(area: Rect, by: usize) -> Rect {
    Rect::new(area.x + by, area.y + by, area.w - 2 * by, area.h - 2 * by)
}

// タイトルバーのボタンの場所。which は右から何番目か
fn button(frame: Rect, which: usize) -> Rect {
    let layout = layout();
    let (w, h) = layout.button;
    let close = if layout.close == 0 { w } else { layout.close };
    Rect::new(
        frame.right().saturating_sub(layout.right + close + which * (w + layout.gap)),
        frame.y + layout.top,
        if which == CLOSE { close } else { w },
        h,
    )
}

// 大きさを変えられない窓では、最大化のボタンは使えない
fn button_at(window: Window, x: usize, y: usize) -> Option<usize> {
    (CLOSE..=MINIMIZE)
        .filter(|&which| !window.bare() && !(window.fixed && which == MAXIMIZE))
        .find(|&which| button(window.bounds(), which).contains(x, y))
}

// 枠はシェルの絵を重ねる。ボタンは、ポインターの様子に合う絵を選んで重ねる
fn draw_frame(window: Window, task: usize) {
    let frame = window.bounds();
    let front = process::foreground() == task;
    let (outer, inner) = (frame.pixels(), content(window));
    if window.frame.is_some() {
        effects::shadow(outer, front);
        if effects::quality() > 1 {
            graphics::glass::blur(task, Rect::new(outer.x, outer.y, outer.w, inner.y - outer.y), effects::quality() == 3, graphics::px(layout().radius));
        }
    }
    match window.frame {
        Some((image, top)) => draw_image(image, top, front, outer, inner),
        None => paint(frame, NO_FRAME),
    }
    graphics::fill_pixels(inner, BODY);
    let Some(sheet) = desktop().buttons else { return };
    let (cell_w, cell_h) = (sheet.width / BUTTON_STATES, sheet.height / 3);
    let (hot, down) = (desktop().button_hot, desktop().button_down);
    for which in CLOSE..=MINIMIZE {
        let area = button(frame, which).pixels();
        let hot = hot == Some((task, which));
        let state = match () {
            _ if window.fixed && which == MAXIMIZE => 5 + !front as usize,
            _ if hot && down == Some((task, which)) => 4,
            _ if hot => 2 + !front as usize,
            _ => !front as usize,
        };
        let (sx, sy) = (state * cell_w, which * cell_h);
        let dest = Rect { w: area.w.min(cell_w), h: area.h.min(cell_h), ..area };
        if effects::motion() && state < 4 {
            let normal = (!front as usize) * cell_w;
            let level = window.light[which] as u32;
            graphics::blend(dest, dest, |x, y| {
                let a = sheet.at(normal + x, sy + y);
                let b = sheet.at(normal + 2 * cell_w + x, sy + y);
                let alpha = ((a >> 24) * (256 - level) + (b >> 24) * level) >> 8;
                graphics::glass::mix(a, b, level) | (alpha << 24)
            });
        } else {
            graphics::blend(dest, dest, |x, y| sheet.at(sx + x, sy + y));
        }
    }
}

// 枠の絵を、窓の枠（画素）に合わせて重ねる。絵は前面用と背面用を縦に並べたもので、それぞれ上の枠の top 行と、下の枠の行。
// 左右の枠は、上の枠の最後の行の左右の端を伸ばす（太さは下の枠と同じ）。横の大きさが違えば、真ん中の列を伸ばすか削る
fn draw_image(image: Image, top: usize, front: bool, outer: Rect, inner: Rect) {
    let half = image.height / 2;
    let base = if front { 0 } else { half };
    let side = half - top;
    let (iw, dw) = (image.width, outer.w);
    let column = move |dx: usize| {
        if dw >= iw {
            let (left, right) = (iw / 2, iw - iw / 2);
            if dx < left { dx } else if dx >= dw - right { dx + iw - dw } else { left }
        } else if dx < dw / 2 {
            dx
        } else {
            dx + iw - dw
        }
    };
    let row = base + top - 1;
    let parts = [
        (Rect::new(outer.x, outer.y, outer.w, inner.y - outer.y), 0),
        (Rect::new(outer.x, inner.bottom(), outer.w, outer.bottom() - inner.bottom()), 0),
        (Rect::new(outer.x, inner.y, inner.x - outer.x, inner.h), 0),
        (Rect::new(inner.right(), inner.y, outer.right() - inner.right(), inner.h), inner.right() - outer.x),
    ];
    graphics::blend(parts[0].0, outer, |x, y| image.at(column(x), base + y.min(top - 1)));
    graphics::blend(parts[1].0, outer, |x, y| image.at(column(x), base + top + y.min(side - 1)));
    for (area, offset) in &parts[2..] {
        graphics::blend(*area, outer, |x, _| image.at(column(x + offset), row));
    }
}

// シェルが描いた task の枠の絵（RGBA）。width は窓の幅（画素）、top は上の枠の高さ（画素）
pub fn set_frame(task: usize, rgba: &[u8], width: usize, top: usize, target: u64) -> bool {
    let desktop = desktop();
    if task == 0 || !desktop.order.contains(&task) || desktop.windows[task].background || width > 8192 {
        return false;
    }
    let Some(image) = Image::new(rgba, width) else { return false };
    let half = image.height / 2;
    if image.height % 2 != 0 || top == 0 || top >= half || half > 512 {
        image.free();
        return false;
    }
    desktop.windows[task].target = (target as u32 as usize, (target >> 32) as usize);
    if let Some((old, _)) = desktop.windows[task].frame.replace((image, top)) {
        old.free();
    }
    desktop.layout_changed = true;
    true
}

// シェルが決めた枠の寸法と、タイトルバーのボタンの絵（RGBA。行は閉じる・最大化・最小化、列は BUTTON_STATES）
pub fn set_style(layout: Layout, rgba: &[u8], width: usize) -> bool {
    if layout.title == 0 || layout.edge == 0 || layout.title > 200 || layout.edge > 50 || width % BUTTON_STATES != 0 || width > 4096 {
        return false;
    }
    let Some(sheet) = Image::new(rgba, width) else { return false };
    if sheet.height % 3 != 0 {
        sheet.free();
        return false;
    }
    let desktop = desktop();
    if let Some(old) = desktop.buttons.replace(sheet) {
        old.free();
    }
    if desktop.layout != layout {
        graphics::glass::discard_cache();
        desktop.layout = layout;
        for task in desktop.order.iter().copied().filter(|&task| task != 0) {
            commit(task);
        }
    }
    desktop.layout_changed = true;
    true
}

// 窓の幅（画素）と、大きさを変えられない・最大化している
pub fn frame_info(task: usize) -> Option<(usize, bool, bool)> {
    let desktop = desktop();
    let window = desktop.windows.get(task).filter(|_| desktop.order.contains(&task))?;
    Some((window.bounds().pixels().w, window.fixed, window.maximized))
}

// 窓の中の、アプリの画面を写す範囲（画素）
fn content(window: Window) -> Rect {
    let frame = window.bounds();
    if window.bare() {
        return frame.pixels();
    }
    let layout = layout();
    Rect::new(
        frame.x + layout.edge,
        frame.y + layout.title,
        frame.w.saturating_sub(2 * layout.edge),
        frame.h.saturating_sub(layout.title + layout.edge),
    )
    .pixels()
}

// アプリが描いている範囲（バッファの中）と、それを写す窓の中の範囲。同じ大きさで、窓より大きければ切る
fn view(window: Window) -> (Rect, Rect) {
    let (area, buffer) = (content(window), app_pixels());
    let w = graphics::px(window.seen.0).min(area.w).min(buffer.w);
    let h = graphics::px(window.seen.1).min(area.h).min(buffer.h);
    (Rect::new(0, buffer.y, w, h), Rect::new(area.x, area.y, w, h))
}

fn redraw_app(desktop: &Desktop, index: usize, task: usize, damage: Rect, publish: bool) {
    let (source, dest) = view(desktop.windows[task]);
    let Some(screen) = process::screen(task) else { return };
    let Some(damage) = damage.intersect(source) else { return };
    let clip = Rect::new(dest.x + damage.x - source.x, dest.y + damage.y - source.y, damage.w, damage.h);
    // 透かした矩形の後ろか中が変わったら、ぼかし直す
    // シェルの変化は透かす矩形の後ろではない（後ろは写しておいた絵）ので、変わった所だけ描き直す
    if glass_overlays(desktop).any(|glass| glass.intersect(clip).is_some()) {
        repaint(desktop, clip, task != desktop.overlay_task);
        return;
    }
    // Keep the fast client-only path unless an updated pixel is seen
    // through glass or a shadow. Opaque foreground clients still occlude.
    if desktop.layout.effects & 128 != 0 {
        for &id in desktop.order.iter().skip(index + 1) {
            if id == 0 {
                continue;
            }
            let win = desktop.windows[id];
            if !win.shown() || win.bare() || !desktop.framed(win) {
                continue;
            }
            if let Some(hit) = effects::expand(win.bounds().pixels(), effects::extent()).intersect(clip) {
                if hit.intersect(content(win)) != Some(hit) {
                    repaint(desktop, clip, true);
                    return;
                }
            }
        }
    }
    let draw = |area| {
        let paint = || on_desk(|| graphics::blit(screen, source, dest, area));
        if publish {
            // アプリだけの更新もポインターを消さずに写せるよう、変更した部分を先にメモリに描く。
            graphics::compose(|| {
                paint();
                graphics::unshift(area).unwrap_or_default()
            });
        } else {
            paint();
        }
    };
    paint_visible(desktop, index + 1, clip, &draw);
    // 最前面の矩形の中は、上の窓があっても写す
    if task == desktop.overlay_task {
        for area in overlays(desktop).filter_map(|area| area.intersect(clip)) {
            draw(area);
        }
    }
}

// 手前の窓と重なる部分と、最前面の矩形を除いてから描く。裏のアプリが更新しても手前の枠や内容を上書きしない。
fn paint_visible(desktop: &Desktop, from: usize, area: Rect, draw: &impl Fn(Rect)) {
    if area.w == 0 || area.h == 0 {
        return;
    }
    for over in overlays(desktop) {
        if let Some(overlap) = area.intersect(over) {
            for piece in around(area, overlap) {
                paint_visible(desktop, from, piece, draw);
            }
            return;
        }
    }
    for (i, &task) in desktop.order.iter().enumerate().skip(from) {
        if task == 0 || !desktop.windows[task].shown() || !desktop.framed(desktop.windows[task]) {
            continue;
        }
        if let Some(overlap) = area.intersect(desktop.windows[task].bounds().pixels()) {
            for piece in around(area, overlap) {
                paint_visible(desktop, i + 1, piece, draw);
            }
            return;
        }
    }
    draw(area);
}

// area から overlap を除いた残り
fn around(area: Rect, overlap: Rect) -> [Rect; 4] {
    [
        Rect::new(area.x, area.y, area.w, overlap.y - area.y),
        Rect::new(area.x, overlap.bottom(), area.w, area.bottom() - overlap.bottom()),
        Rect::new(area.x, overlap.y, overlap.x - area.x, overlap.h),
        Rect::new(overlap.right(), overlap.y, area.right() - overlap.right(), overlap.h),
    ]
}

pub fn clear_clicks() {
    crate::mouse::unlock();
    let desktop = desktop();
    desktop.click_start = None;
    desktop.click_read = desktop.click_write;
    desktop.event_read = desktop.event_write;
    desktop.capture = 0;
    desktop.hover = false;
    desktop.button_hot = None;
    desktop.button_down = None;
}

pub fn pop_click() -> Option<u64> {
    let desktop = desktop();
    let index = desktop.click_read;
    if index == desktop.click_write {
        return None;
    }
    desktop.click_read = (index + 1) % CLICK_QUEUE_SIZE;
    Some(desktop.clicks[index])
}

// blit がこの画素に写した、アプリ側の論理座標を求める。窓の外では負や画面より大きい値になる。
fn app_point(window: Window, px: usize, py: usize) -> (isize, isize) {
    let dest = content(window);
    let logical = |pixel: isize| {
        if pixel < 0 {
            -(graphics::logical(pixel.unsigned_abs()) as isize)
        } else {
            graphics::logical(pixel as usize) as isize
        }
    };
    let (x, y) = (logical(px as isize - dest.x as isize), logical(py as isize - dest.y as isize));
    if dest.contains(px, py) {
        (x.min(window.client.0 as isize - 1), y.min(window.client.1 as isize - 1))
    } else {
        (x, y)
    }
}

// シェルの重ねた表示（バーやメニュー）の上のポインターは、前面のアプリではなくシェルに渡す。
// 前面のアプリを変えないので、バーを押しても窓のフォーカスは動かない。シェルが使ったら true
fn shell_pointer(px: usize, py: usize, buttons: u8, before: u8, wheel: i8) -> bool {
    let desktop = desktop();
    let task = desktop.overlay_task;
    let busy = desktop.drag.is_some() || desktop.capture != 0 || desktop.button_down.is_some();
    let inside = !busy && in_overlay(px, py);
    if !inside && desktop.shell_capture == 0 {
        if desktop.shell_hover {
            desktop.shell_hover = false;
            push_shell_event(LEAVE, 0, 0, 0);
        }
        return false;
    }
    if desktop.hover && process::foreground() != task {
        desktop.hover = false;
        push_event(LEAVE, 0, px, py); // 前面のアプリには、ポインターが出たことを伝える
    }
    let desktop = self::desktop();
    let window = desktop.windows[task];
    let (x, y) = app_point(window, px, py);
    desktop.shell_hover = true;
    push_shell_event(MOVE, 0, x, y);
    for button in [LEFT, RIGHT] {
        if buttons & !before & button != 0 {
            desktop.shell_capture |= button;
            push_shell_event(DOWN, button, x, y);
        }
        if before & !buttons & button != 0 && desktop.shell_capture & button != 0 {
            desktop.shell_capture &= !button;
            push_shell_event(UP, button, x, y);
        }
    }
    if wheel != 0 {
        push_shell_event(WHEEL, wheel as u8, x, y);
    }
    true
}

// スクロールの知らせ。上の 12bit が縦、その下（種類の 4bit をはさむ）の 12bit が横の量（論理画素）、その下の 4bit が phase
fn scroll_event((dx, dy): (i32, i32), phase: Phase, x: isize, y: isize) -> u64 {
    let part = |v: i32| (v.clamp(-2047, 2047) & 0xFFF) as u64;
    part(dy) << 52 | SCROLL << 48 | part(dx) << 36 | (phase as u64) << 32 | (x as u16 as u64) << 16 | y as u16 as u64
}

// before に続けて届いた next を、1つにまとめてよいか
pub fn same_scroll(before: Phase, next: Phase) -> bool {
    next != Phase::Start && (before == Phase::Inertia) == (next == Phase::Inertia)
}

// 同じ所で続けてスクロールしたら、1つにまとめる
pub fn merge_scroll(last: u64, event: u64) -> Option<u64> {
    let scroll = |event: u64| event >> 48 & 0xF == SCROLL;
    if !scroll(last) || !scroll(event) || last as u32 != event as u32 {
        return None;
    }
    let phase = |event: u64| match event >> 32 & 0xF {
        1 => Phase::Start,
        2 => Phase::Move,
        _ => Phase::Inertia,
    };
    if !same_scroll(phase(last), phase(event)) {
        return None;
    }
    let sum = |shift: u32| {
        let part = |event: u64| (event << (52 - shift)) as i64 >> 52;
        Some((part(last) + part(event)) as i32).filter(|sum| sum.abs() <= 2047)
    };
    Some(scroll_event((sum(36)?, sum(52)?), phase(last), (event >> 16) as u16 as isize, event as u16 as isize))
}

fn push_shell_event(kind: u64, detail: u8, x: isize, y: isize) {
    add_shell_event(kind << 48 | (detail as u64) << 40 | (desktop().shell_capture as u64) << 32 | (x as u16 as u64) << 16 | y as u16 as u64);
}

fn add_shell_event(event: u64) {
    let desktop = desktop();
    process::wake(desktop.overlay_task);
    let kind = event >> 48;
    let last = (desktop.shell_write + EVENT_QUEUE_SIZE - 1) % EVENT_QUEUE_SIZE;
    if kind == MOVE && desktop.shell_read != desktop.shell_write && desktop.shell_events[last] >> 48 == MOVE {
        desktop.shell_events[last] = event; // 続けて動いたら、最後の位置だけ残す
        return;
    }
    if desktop.shell_read != desktop.shell_write && let Some(event) = merge_scroll(desktop.shell_events[last], event) {
        desktop.shell_events[last] = event;
        return;
    }
    let next = (desktop.shell_write + 1) % EVENT_QUEUE_SIZE;
    if next == desktop.shell_read {
        desktop.shell_read = (next + 1) % EVENT_QUEUE_SIZE;
    }
    desktop.shell_events[desktop.shell_write] = event;
    desktop.shell_write = next;
}

// シェルに渡す、重ねた表示の上のポインターの知らせ
pub fn pop_shell_event() -> Option<u64> {
    let desktop = desktop();
    let index = desktop.shell_read;
    if index == desktop.shell_write {
        return None;
    }
    desktop.shell_read = (index + 1) % EVENT_QUEUE_SIZE;
    Some(desktop.shell_events[index])
}

pub fn pop_event() -> Option<u64> {
    let desktop = desktop();
    let index = desktop.event_read;
    if index == desktop.event_write {
        return None;
    }
    desktop.event_read = (index + 1) % EVENT_QUEUE_SIZE;
    Some(desktop.events[index])
}

fn signed_logical(pixel: isize) -> isize {
    if pixel < 0 { -(graphics::logical(pixel.unsigned_abs()) as isize) } else { graphics::logical(pixel as usize) as isize }
}

fn encode(kind: u64, detail: u8, x: isize, y: isize) -> u64 {
    kind << 48 | (detail as u64) << 40 | (desktop().capture as u64) << 32 | (x as u16 as u64) << 16 | y as u16 as u64
}

// 前面のアプリに渡す。detail は DOWN・UP ならボタン、WHEEL なら回した量。
// アプリの窓の中に子のタスクの絵が出ていれば、その中の知らせは子に渡す（embed.rs）
fn push_event(kind: u64, detail: u8, px: usize, py: usize) {
    let parent = process::foreground();
    let window = desktop().windows[parent];
    let dest = content(window);
    let (rx, ry) = (px as isize - dest.x as isize, py as isize - dest.y as isize);
    let target = if kind == LEAVE {
        let hovered = embed::hovered(parent);
        embed::hover(parent, embed::NOBODY);
        (hovered != embed::NOBODY && hovered != 0).then(|| (hovered, 0, 0))
    } else {
        let routed = embed::route(parent, rx, ry, kind == DOWN, kind == UP && desktop().capture == 0);
        // 前にポインターがあった方には、出たことを伝える
        if let Some(before) = embed::hover(parent, routed.map_or(0, |(child, ..)| child)) {
            if before == 0 {
                push_app_event(encode(LEAVE, 0, 0, 0));
            } else if before != embed::NOBODY {
                embed::push_event(before, encode(LEAVE, 0, 0, 0));
            }
        }
        routed
    };
    if let Some((child, cx, cy)) = target {
        embed::push_event(child, encode(kind, detail, signed_logical(cx), signed_logical(cy)));
        return;
    }
    let (x, y) = app_point(window, px, py);
    push_app_event(encode(kind, detail, x, y));
}

fn push_app_event(event: u64) {
    process::wake(process::foreground());
    let kind = event >> 48;
    let desktop = desktop();
    let last = (desktop.event_write + EVENT_QUEUE_SIZE - 1) % EVENT_QUEUE_SIZE;
    if kind == MOVE && desktop.event_read != desktop.event_write && desktop.events[last] >> 48 == MOVE {
        desktop.events[last] = event; // 続けて動いたら、最後の位置だけ残す
        return;
    }
    if desktop.event_read != desktop.event_write && let Some(event) = merge_scroll(desktop.events[last], event) {
        desktop.events[last] = event;
        return;
    }
    let next = (desktop.event_write + 1) % EVENT_QUEUE_SIZE;
    if next == desktop.event_read {
        desktop.event_read = (next + 1) % EVENT_QUEUE_SIZE;
    }
    desktop.events[desktop.event_write] = event;
    desktop.event_write = next;
}

// 前面のアプリに、動いたこと・ボタンを離したこと・ホイールを伝える。
fn app_motion(px: usize, py: usize, buttons: u8, wheel: i8) {
    let window = desktop().windows[process::foreground()];
    let inside = content(window).contains(px, py);
    if inside || desktop().capture != 0 {
        push_event(MOVE, 0, px, py);
    }
    let released = desktop().capture & !buttons;
    for button in [LEFT, RIGHT] {
        if released & button != 0 {
            desktop().capture &= !button;
            push_event(UP, button, px, py);
        }
    }
    if wheel != 0 && inside {
        push_event(WHEEL, wheel as u8, px, py);
    }
    let hover = inside || desktop().capture != 0;
    if desktop().hover && !hover {
        push_event(LEAVE, 0, px, py);
    }
    desktop().hover = hover;
}

fn toggle_maximize(task: usize) {
    let window = &mut desktop().windows[task];
    window.maximized = !window.maximized;
    commit(task);
    if process::foreground() == task {
        desktop().layout_changed = true;
    } else {
        process::focus(task);
    }
}

// タイトルバーのボタン：ポインターが乗っているものを覚え、押したのと同じボタンの上で離したら実行する
fn title_buttons(x: usize, y: usize, held: bool) {
    let over = {
        let desktop = desktop();
        let task = desktop
            .visible()
            .rev()
            .find(|&task| desktop.windows[task].bounds().contains(x, y))
            .filter(|_| !process::at_home() && desktop.drag.is_none() && !in_overlay(graphics::px(x), graphics::px(y)));
        task.and_then(|task| Some((task, button_at(desktop.windows[task], x, y)?)))
    };
    let desktop = desktop();
    // 押している間は、押したボタンの上にいるかだけを見る
    let hot = over.filter(|&over| desktop.button_down.is_none_or(|down| down == over));
    if hot != desktop.button_hot {
        desktop.button_hot = hot;
        if !effects::motion() || desktop.button_down.is_some() {
            desktop.layout_changed = true;
        }
    }
    if held {
        return;
    }
    let Some((task, which)) = desktop.button_down.take() else { return };
    desktop.button_hot = None;
    desktop.layout_changed = true;
    if hot == Some((task, which)) {
        match which {
            CLOSE => process::request_close(task),
            MAXIMIZE => toggle_maximize(task),
            _ => process::minimize(task),
        }
    }
}

fn app_click(window: Window, px: usize, py: usize) {
    if !content(window).contains(px, py) {
        return;
    }
    let (x, y) = app_point(window, px, py);
    let desktop = desktop();
    let next = (desktop.click_write + 1) % CLICK_QUEUE_SIZE;
    if next != desktop.click_read {
        desktop.clicks[desktop.click_write] = ((x as u64) << 32) | y as u64;
        desktop.click_write = next;
    }
}

#[cfg(not(feature = "installer"))]
pub fn pointer(px: usize, py: usize, buttons: u8, before: u8, wheel: i8) {
    handle_pointer(px, py, buttons, before, wheel);
    let x = graphics::logical(px).min(graphics::width() - 1);
    let y = graphics::logical(py).min(graphics::height() - 1);
    graphics::set_cursor(if resize_cursor(ORIGIN + x, y) { graphics::Pointer::Resize } else { graphics::Pointer::Arrow });
}

// インストーラーにはデスクトップがないので、クリックをそのまま渡す
#[cfg(feature = "installer")]
pub fn pointer(px: usize, py: usize, buttons: u8, before: u8, _wheel: i8) {
    crate::installer::pointer(px, py, buttons, before);
}

// トラックパッドでスクロールした。ポインターの下の、ホイールと同じ相手に渡す
#[cfg(feature = "installer")]
pub fn scroll(_px: usize, _py: usize, _by: (i32, i32), _phase: Phase) {}

#[cfg(not(feature = "installer"))]
pub fn scroll(px: usize, py: usize, by: (i32, i32), phase: Phase) {
    if system_ui::booting() || process::confirming() {
        return;
    }
    let (px, py) = (graphics::px(ORIGIN) + px, py);
    let desktop = desktop();
    if desktop.drag.is_some() || desktop.button_down.is_some() {
        return;
    }
    if desktop.shell_capture != 0 || desktop.capture == 0 && in_overlay(px, py) {
        let (x, y) = app_point(desktop.windows[desktop.overlay_task], px, py);
        add_shell_event(scroll_event(by, Phase::Inertia, x, y));
        return;
    }
    let parent = process::foreground();
    let window = desktop.windows[parent];
    let dest = content(window);
    if process::at_home() || !dest.contains(px, py) {
        return;
    }
    if let Some((child, x, y)) = embed::route(parent, px as isize - dest.x as isize, py as isize - dest.y as isize, false, false) {
        embed::push_event(child, scroll_event(by, phase, signed_logical(x), signed_logical(y)));
        return;
    }
    let (x, y) = app_point(window, px, py);
    push_app_event(scroll_event(by, phase, x, y));
}

// 右下の角をつかめば、大きさを変えられる
fn grip(window: Window, x: usize, y: usize) -> bool {
    let frame = window.bounds();
    !window.maximized && !window.fixed && !window.fullscreen && x + GRIP >= frame.right() && y + GRIP >= frame.bottom()
}

// 大きさを変えている間と、押せば大きさを変えられる所では、ポインターを斜めの矢印にする
fn resize_cursor(x: usize, y: usize) -> bool {
    let desktop = desktop();
    match desktop.drag {
        Some(Drag::Resize { .. }) => return true,
        Some(Drag::Move { .. }) => return false,
        None => {}
    }
    if system_ui::booting() || process::confirming() || process::at_home() {
        return false;
    }
    if desktop.capture != 0 || desktop.button_down.is_some() || in_overlay(graphics::px(x), graphics::px(y)) {
        return false;
    }
    desktop
        .visible()
        .rev()
        .find(|&task| desktop.windows[task].bounds().contains(x, y))
        .is_some_and(|task| grip(desktop.windows[task], x, y))
}

fn handle_pointer(px: usize, py: usize, buttons: u8, before: u8, wheel: i8) {
    let down = buttons & !before;
    let (pressed, held) = (down & LEFT != 0, buttons & LEFT != 0);
    let x = graphics::logical(px).min(graphics::width() - 1);
    let y = graphics::logical(py).min(graphics::height() - 1);
    if system_ui::booting() {
        stop_drag();
        desktop().click_start = None;
        return;
    }
    if process::confirming() {
        stop_drag();
        if pressed {
            desktop().click_start = Some((px, py));
        } else if !held {
            if let Some((start_x, start_y)) = desktop().click_start.take() {
                if let Some(answer) = system_ui::confirmation_at(x, y).filter(|answer| {
                    system_ui::confirmation_at(graphics::logical(start_x), graphics::logical(start_y)) == Some(*answer)
                }) {
                    process::answer_confirmation(answer);
                }
            }
        }
        return;
    }
    if process::at_home() {
        stop_drag();
    }
    // ここからは窓の座標
    let (x, px) = (ORIGIN + x, graphics::px(ORIGIN) + px);
    if shell_pointer(px, py, buttons, before, wheel) {
        return;
    }
    title_buttons(x, y, held);
    if down == 0 {
        move_drag(x, y);
        if let Some((start_x, start_y)) = desktop().click_start {
            let slop = graphics::px(8);
            if px.abs_diff(start_x) > slop || py.abs_diff(start_y) > slop {
                desktop().click_start = None;
            } else if !held {
                desktop().click_start = None;
                let window = desktop().windows[process::foreground()];
                app_click(window, px, py);
            }
        }
        if !held {
            finish_drag();
        }
    }
    // 動かしている間は、ポインターが窓の中を通ってもアプリには伝えない
    if !process::at_home() && desktop().drag.is_none() {
        app_motion(px, py, buttons, wheel);
    }
    if down == 0 {
        return;
    }
    if process::at_home() {
        return;
    }
    let task = {
        let desktop = desktop();
        desktop
            .visible()
            .rev()
            .find(|&task| desktop.windows[task].bounds().contains(x, y))
    };
    let Some(task) = task else { return };
    let window = desktop().windows[task];
    let frame = window.bounds();
    let on_title = !window.bare() && y < frame.y + layout().title;
    if pressed && on_title {
        if let Some(which) = button_at(window, x, y) {
            process::focus(task);
            let desktop = desktop();
            (desktop.button_down, desktop.button_hot) = (Some((task, which)), Some((task, which)));
            desktop.layout_changed = true;
            return;
        }
        // タイトルバーのダブルクリックは、最大化と元に戻す
        let now = timer::ticks();
        let again = desktop().title_click.take().is_some_and(|(before, time, bx, by)| {
            before == task && now - time <= 500 && x.abs_diff(bx) <= 4 && y.abs_diff(by) <= 4
        });
        if again && !window.fixed {
            stop_drag();
            return toggle_maximize(task);
        }
        desktop().title_click = Some((task, now, x, y));
    }
    process::focus(task);
    if pressed && grip(window, x, y) {
        desktop().drag = Some(Drag::Resize {
            task,
            dx: frame.right() - x,
            dy: frame.bottom() - y,
        });
        return;
    }
    if content(window).contains(px, py) {
        if pressed {
            desktop().click_start = Some((px, py));
        }
        desktop().hover = true;
        for button in [LEFT, RIGHT] {
            if down & button != 0 {
                desktop().capture |= button;
                push_event(DOWN, button, px, py);
            }
        }
        return;
    }
    if pressed && !window.maximized && on_title {
        desktop().drag = Some(Drag::Move {
            task,
            dx: x - frame.x,
            dy: y - frame.y,
        });
    }
}

fn move_drag(x: usize, y: usize) {
    let area = desk();
    let desktop = desktop();
    let Some(drag) = desktop.drag else { return };
    let (task, bounds) = match drag {
        Drag::Move { task, dx, dy } => {
            let mut bounds = desktop.windows[task].bounds;
            // 画面の外にもはみ出せる。タイトルバーはつかめるだけ残す
            bounds.x = x.saturating_sub(dx).clamp((area.x + KEEP).saturating_sub(bounds.w), area.right() - KEEP);
            bounds.y = y.saturating_sub(dy).clamp(area.y, area.bottom() - layout().title);
            (task, bounds)
        }
        Drag::Resize { task, dx, dy } => {
            let window = &desktop.windows[task];
            let mut bounds = window.bounds;
            let room = ((area.right() - bounds.x).min(area.w), area.bottom() - bounds.y);
            let (w, h) = ((x + dx).saturating_sub(bounds.x), (y + dy).saturating_sub(bounds.y));
            (bounds.w, bounds.h) = fit(window, w, h, room);
            (task, bounds)
        }
    };
    // 窓は動かさず、行き先の枠だけを描く
    let moved = bounds != desktop.windows[task].bounds || desktop.outline.is_some();
    if moved && desktop.outline != Some(bounds) {
        erase_outline();
        paint_outline(bounds);
        desktop.outline = Some(bounds);
    }
}

// 離したら、枠の場所に窓を動かす。大きさを変えたら、アプリに新しい大きさを伝える
fn finish_drag() {
    let desktop = desktop();
    let (Some(drag), Some(bounds)) = (desktop.drag, desktop.outline) else {
        return stop_drag();
    };
    let (Drag::Move { task, .. } | Drag::Resize { task, .. }) = drag;
    if bounds == desktop.windows[task].bounds {
        return stop_drag();
    }
    desktop.windows[task].bounds = bounds;
    if let Drag::Resize { .. } = drag {
        commit(task);
    }
    // 枠は、次に全体を描き直すときに消える
    (desktop.drag, desktop.outline) = (None, None);
    desktop.layout_changed = true;
}

fn stop_drag() {
    erase_outline();
    desktop().drag = None;
}

// area の縁の、太さ width の4辺
fn edges(area: Rect, width: usize) -> [Rect; 4] {
    let side = area.h.saturating_sub(2 * width);
    [
        Rect::new(area.x, area.y, area.w, width),
        Rect::new(area.x, area.bottom() - width, area.w, width),
        Rect::new(area.x, area.y + width, width, side),
        Rect::new(area.right() - width, area.y + width, width, side),
    ]
}

// 割り込みの中から、アプリが描いている途中でも画面に描く
fn paint_outline(area: Rect) {
    graphics::on_screen(|| {
        on_desk(|| {
            for (by, rgb) in [OUTLINE, WHITE, OUTLINE].into_iter().enumerate() {
                for edge in edges(inset(area, by), 1) {
                    paint(edge, rgb);
                }
            }
        })
    });
}

fn erase_outline() {
    let Some(area) = desktop().outline.take() else { return };
    for edge in edges(area, GHOST) {
        let Some(edge) = graphics::unshift(edge.pixels()).and_then(|edge| edge.intersect(screen().pixels())) else { continue };
        if !graphics::restore(edge) {
            desktop().layout_changed = true;
        }
    }
}
