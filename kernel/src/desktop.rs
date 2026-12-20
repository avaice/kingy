use crate::{
    font,
    graphics::{self, ORIGIN, Rect, color},
    kbmp, launcher, process, system_ui, timer,
};
use crate::table::Table;
use crate::embed;
use graphics::TOP_ROWS;

pub const BACKGROUND: u32 = 0x3A6EA5;

// ウィンドウの枠
const LINE: usize = 1; // 枠の線
const EDGE: usize = 2; // 枠の線と、そのすぐ内側の明るい線
const TITLE: usize = LINE + 24; // 枠の上端から、アプリの画面まで
const RADIUS: usize = 4;
const BUTTON_WIDTH: usize = 20;
const BUTTON_HEIGHT: usize = 18;
const GRIP: usize = 12; // 右下の角からこの範囲をつかむと、大きさを変える
const GHOST: usize = 3; // 動かしている間に描く枠の太さ
const KEEP: usize = 32; // 画面の外へ動かしても、窓の横はこれだけ画面に残す

// タイトルバーのボタン（右から）
const CLOSE: usize = 0;
const MAXIMIZE: usize = 1;
const MINIMIZE: usize = 2;

const OUTLINE: u32 = 0x14161A;
const RING: u32 = 0xEEF1F5;
const BODY: u32 = 0x000000; // アプリの画面のまわり
const WHITE: u32 = 0xFFFFFF;
// 前面のウィンドウと、そうでないウィンドウの色
struct Colors {
    bar: u32,
    ink: u32,  // 最小化・最大化の印
    text: u8,  // 題名
    off: u32,  // 使えないボタンの印
    hot: u32,  // ポインターが乗ったボタン
    down: u32, // 押しているボタン
    close: [u32; 3], // 閉じるボタンの面・枠・上端の線
}
const FRONT: Colors = Colors {
    bar: 0x2460B9,
    ink: WHITE,
    text: color::WHITE,
    off: 0x7A9CD3,
    hot: 0x4F84D6,
    down: 0x1B4C96,
    close: [0xCF3A2B, 0x7D1A10, 0xE2695C],
};
const BACK: Colors = Colors {
    bar: 0xBCC1CA,
    ink: 0x4A505B,
    text: color::GRAY,
    off: 0x9298A3,
    hot: 0xD0D4DB,
    down: 0xA3A9B3,
    close: [0x8A909B, 0x666C78, 0xA3A9B3],
};
const CLOSE_HOT: u32 = 0xE04A3A;
const CLOSE_DOWN: [u32; 3] = [0xA82A1E, 0x7D1A10, 0x8A2016];
const MIN_WIDTH: usize = 200;
const MIN_HEIGHT: usize = 144;
const CLICK_QUEUE_SIZE: usize = 32;
const EVENT_QUEUE_SIZE: usize = 64;
pub const OVERLAYS: usize = 8; // シェル（デスクトップ）が最前面に表示できる矩形の数

// マウスのボタン（PS/2 のパケットと同じビット）
pub const LEFT: u8 = 1;
pub const RIGHT: u8 = 2;

// アプリに渡すマウスの出来事
const MOVE: u64 = 1;
const DOWN: u64 = 2;
const UP: u64 = 3;
const WHEEL: u64 = 4;
const LEAVE: u64 = 5;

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
    layout_changed: bool,
    overlay_task: usize,       // overlays を指定したタスク（シェル）
    overlays: [Rect; OVERLAYS], // シェルの画面の中の矩形（画素）。全部の窓より前に表示する
    shell_events: [u64; EVENT_QUEUE_SIZE], // overlays の中のポインターの知らせ。前面かどうかに関わらずシェルに渡す
    shell_read: usize,
    shell_write: usize,
    shell_capture: u8, // overlays の中で押し始めて、まだ離していないボタン
    shell_hover: bool, // ポインターが overlays の中にある（押したまま外へ出ている間も）
    reserved: usize,   // シェルが画面の下に取った高さ（論理）。窓はその上に置く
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
    layout_changed: false,
    overlay_task: 0,
    overlays: [Rect::new(0, 0, 0, 0); OVERLAYS],
    shell_events: [0; EVENT_QUEUE_SIZE],
    shell_read: 0,
    shell_write: 0,
    shell_capture: 0,
    shell_hover: false,
    reserved: 0,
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
    (frame.w.saturating_sub(2 * EDGE), frame.h.saturating_sub(TITLE + EDGE))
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
    let outer = |(w, h): (usize, usize), none: (usize, usize)| {
        (if w == 0 { none.0 } else { w + 2 * EDGE }, if h == 0 { none.1 } else { h + TITLE + EDGE })
    };
    let desktop = desktop();
    let window = &mut desktop.windows[task];
    *window = Window {
        bounds: default_bounds(task),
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

// task（シェル）の画面のうち areas（画素）を、全部の窓より前に表示する
pub fn set_overlays(task: usize, areas: &[Rect]) {
    let desktop = desktop();
    let mut next = [Rect::new(0, 0, 0, 0); OVERLAYS];
    for (slot, area) in next.iter_mut().zip(areas) {
        *slot = *area;
    }
    if desktop.overlay_task != task || desktop.overlays != next {
        (desktop.overlay_task, desktop.overlays) = (task, next);
        desktop.layout_changed = true;
    }
}

// 今、最前面に表示している矩形（窓の座標の画素）。全画面のアプリが前面にいる間と、確認の画面を出している間は出さない
fn overlays(desktop: &Desktop) -> impl Iterator<Item = Rect> + '_ {
    let task = desktop.overlay_task;
    let active = task != 0 && !process::confirming() && !fullscreen();
    let dest = active.then(|| view(desktop.windows[task]).1);
    desktop.overlays.iter().filter_map(move |area| {
        let dest = dest?;
        Rect::new(dest.x + area.x, dest.y + area.y, area.w, area.h).intersect(dest)
    })
}

fn in_overlay(px: usize, py: usize) -> bool {
    overlays(desktop()).any(|area| area.contains(px, py))
}

pub fn remove(task: usize) {
    let desktop = desktop();
    if desktop.overlay_task == task {
        desktop.overlay_task = 0;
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
    desktop.windows[task].minimized = false;
    stop_drag();
}

pub fn hide(task: usize) {
    let desktop = desktop();
    desktop.windows[task].minimized = true;
    stop_drag();
}

pub fn minimized(task: usize) -> bool {
    desktop().windows.get(task).is_some_and(|window| window.minimized)
}

pub fn front() -> Option<usize> {
    let desktop = desktop();
    desktop.visible().last()
}

impl Desktop {
    fn visible(&self) -> impl DoubleEndedIterator<Item = usize> + '_ {
        self.order
            .iter()
            .copied()
            .filter(|&task| task != 0 && self.windows[task].shown())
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

pub fn draw() {
    graphics::compose(|| {
        let desktop = desktop();
        system_ui::paint_background();
        // 手前の窓の丸い角から奥の窓が見えるよう、奥から順に枠と中身を重ねる
        on_desk(|| {
            for task in desktop.visible() {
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
            }
            if let Some(screen) = process::screen(desktop.overlay_task) {
                let (source, dest) = view(desktop.windows[desktop.overlay_task]);
                for area in overlays(desktop) {
                    graphics::blit(screen, source, dest, area);
                }
            }
        });
        desktop.layout_changed = false;
        for window in desktop.windows.iter_mut() {
            window.damage = None;
        }
        Rect::new(0, 0, graphics::pixel_width(), graphics::pixel_height())
    });
    if let Some(area) = desktop().outline {
        paint_outline(area);
    }
}

// アプリのシステムコールごとには合成せず、同じ表示周期の変更をまとめる。
pub fn flush() {
    if process::at_home() {
        return;
    }
    if process::confirming() {
        return system_ui::update_progress();
    }
    if desktop().layout_changed {
        return draw();
    }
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
    if system_ui::booting() || process::at_home() || process::confirming() || desktop().layout_changed {
        return;
    }
    let desktop = desktop();
    let Some(i) = desktop.order.iter().position(|&id| id == task) else { return };
    if let Some(area) = desktop.outline.filter(|_| flush_window(desktop, i, task)) {
        paint_outline(area);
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

// 半径 radius の角の、上から row 行目で左右に空ける幅
pub fn corner(radius: usize, row: usize) -> usize {
    let dy = 2 * (radius - row) - 1;
    (0..radius)
        .find(|&x| (2 * (radius - x) - 1).pow(2) + dy * dy <= 4 * radius * radius)
        .unwrap_or(radius)
}

// 角の丸い四角。top・bottom が false なら、その側の角は丸めない
pub fn round(area: Rect, radius: usize, rgb: u32, top: bool, bottom: bool) {
    let (above, below) = (if top { radius } else { 0 }, if bottom { radius } else { 0 });
    for row in 0..radius {
        let gap = corner(radius, row);
        let line = Rect::new(area.x + gap, area.y + row, area.w - 2 * gap, 1);
        if top {
            paint(line, rgb);
        }
        if bottom {
            paint(Rect { y: area.bottom() - 1 - row, ..line }, rgb);
        }
    }
    paint(Rect::new(area.x, area.y + above, area.w, area.h - above - below), rgb);
}

// タイトルバーのボタンの場所。which は右から何番目か
fn button(frame: Rect, which: usize) -> Rect {
    Rect::new(
        frame.right() - LINE - 3 - BUTTON_WIDTH - which * (BUTTON_WIDTH + 2),
        frame.y + LINE + 3,
        BUTTON_WIDTH,
        BUTTON_HEIGHT,
    )
}

// 大きさを変えられない窓では、最大化のボタンは使えない
fn button_at(window: Window, x: usize, y: usize) -> Option<usize> {
    (CLOSE..=MINIMIZE)
        .filter(|&which| !window.bare() && !(window.fixed && which == MAXIMIZE))
        .find(|&which| button(window.bounds(), which).contains(x, y))
}

// ボタンの印（10×10）
fn draw_glyph(which: usize, x: usize, y: usize, rgb: u32) {
    match which {
        CLOSE => {
            for row in 0..10 {
                let from = row.min(9 - row);
                paint(Rect::new(x + from, y + row, 2, 1), rgb);
                paint(Rect::new(x + 8 - from, y + row, 2, 1), rgb);
            }
        }
        MAXIMIZE => {
            paint(Rect::new(x, y, 10, 2), rgb);
            paint(Rect::new(x, y + 9, 10, 1), rgb);
            paint(Rect::new(x, y + 2, 1, 7), rgb);
            paint(Rect::new(x + 9, y + 2, 1, 7), rgb);
        }
        _ => paint(Rect::new(x + 1, y + 7, 8, 2), rgb),
    }
}

fn draw_frame(window: Window, task: usize) {
    let frame = window.bounds();
    let colors = if process::foreground() == task { FRONT } else { BACK };
    round(frame, RADIUS, OUTLINE, true, true);
    round(inset(frame, LINE), RADIUS - LINE, RING, true, true);
    let inside = inset(frame, EDGE);
    round(inside, RADIUS - EDGE, BODY, true, true);
    let bar = Rect::new(inside.x, inside.y, inside.w, TITLE - EDGE);
    round(bar, RADIUS - EDGE, colors.bar, true, false);

    let app = process::app(task);
    let mut x = frame.x + LINE + 8;
    if let Some(icon) = launcher::small_icon(app) {
        let width = icon.width as usize;
        kbmp::draw_kbmp(icon, x, frame.y + LINE + 4, 1, true);
        x += width + 6;
    }
    let name = launcher::title(app);
    let room = button(frame, MINIMIZE).x.saturating_sub(6 + x);
    let (len, _) = font::fit(name, name.len(), room, true);
    font::draw_small_text(x, frame.y + LINE + 4, &name[..len], colors.text);

    let (hot, down) = (desktop().button_hot, desktop().button_down);
    for which in CLOSE..=MINIMIZE {
        let area = button(frame, which);
        let hot = hot == Some((task, which));
        let down = hot && down == Some((task, which));
        if which == CLOSE {
            // 赤いのは前面のウィンドウか、ポインターが乗っているとき
            let [face, edge, top] = match (down, hot) {
                (true, _) => CLOSE_DOWN,
                (false, true) => [if process::foreground() == task { CLOSE_HOT } else { FRONT.close[0] }, FRONT.close[1], FRONT.close[2]],
                (false, false) => colors.close,
            };
            let face_area = inset(area, LINE);
            round(area, 3, edge, true, true);
            round(face_area, 2, top, true, true);
            round(Rect::new(face_area.x, face_area.y + 1, face_area.w, face_area.h - 1), 2, face, false, true);
        } else if hot {
            round(area, 3, if down { colors.down } else { colors.hot }, true, true);
        }
        let ink = match which {
            CLOSE => WHITE,
            MAXIMIZE if window.fixed => colors.off,
            _ => colors.ink,
        };
        draw_glyph(which, area.x + 5, area.y + 4 + down as usize, ink);
    }
}

// 窓の中の、アプリの画面を写す範囲（画素）
fn content(window: Window) -> Rect {
    let frame = window.bounds();
    if window.bare() {
        return frame.pixels();
    }
    Rect::new(
        frame.x + EDGE,
        frame.y + TITLE,
        frame.w - 2 * EDGE,
        frame.h - TITLE - EDGE,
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
        if task == 0 || !desktop.windows[task].shown() {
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

fn push_shell_event(kind: u64, detail: u8, x: isize, y: isize) {
    let desktop = desktop();
    let event = kind << 48 | (detail as u64) << 40 | (desktop.shell_capture as u64) << 32 | (x as u16 as u64) << 16 | y as u16 as u64;
    let last = (desktop.shell_write + EVENT_QUEUE_SIZE - 1) % EVENT_QUEUE_SIZE;
    if kind == MOVE && desktop.shell_read != desktop.shell_write && desktop.shell_events[last] >> 48 == MOVE {
        desktop.shell_events[last] = event; // 続けて動いたら、最後の位置だけ残す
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
    let kind = event >> 48;
    let desktop = desktop();
    let last = (desktop.event_write + EVENT_QUEUE_SIZE - 1) % EVENT_QUEUE_SIZE;
    if kind == MOVE && desktop.event_read != desktop.event_write && desktop.events[last] >> 48 == MOVE {
        desktop.events[last] = event; // 続けて動いたら、最後の位置だけ残す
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
        desktop.layout_changed = true;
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

pub fn pointer(px: usize, py: usize, buttons: u8, before: u8, wheel: i8) {
    handle_pointer(px, py, buttons, before, wheel);
    let x = graphics::logical(px).min(graphics::width() - 1);
    let y = graphics::logical(py).min(graphics::height() - 1);
    graphics::set_cursor(if resize_cursor(ORIGIN + x, y) { graphics::Pointer::Resize } else { graphics::Pointer::Arrow });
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
    let on_title = !window.bare() && y < frame.y + TITLE;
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
            bounds.y = y.saturating_sub(dy).clamp(area.y, area.bottom() - TITLE);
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
