//! アプリから使うUIコンポーネント。

mod area;
mod controls;
mod dialog;
mod ime;
mod input;
mod key_hints;
mod text_area;
mod text_field;
mod text_view;

use core::cell::Cell;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};

pub use crate::keyboard::{JIS, Key, Keyboard};
pub use area::Area;
pub use controls::{Button, Checkbox, ListRows, SelectableList, Slider};
pub use dialog::{Dialog, DialogResult};
pub use input::{ControlEvent, FocusGroup, Focusable, UiEvent};
pub use key_hints::KeyHints;
pub use text_area::TextArea;
pub use text_field::TextField;
pub use text_view::TextView;

/// 初回と、updateがtrueを返したときに画面を描きます。
/// drawではアプリの画面全体を組み立てます。
pub fn run<State>(
    state: &mut State,
    update: impl FnMut(&mut State, Key) -> bool,
    draw: impl FnMut(&State),
) -> ! {
    run_idle(state, update, |_| false, draw)
}

/// runと同じですが、キーが無くても1秒ごとにtickを呼び、trueを返したら描き直します。
pub fn run_ticking<State>(
    state: &mut State,
    update: impl FnMut(&mut State, Key) -> bool,
    mut tick: impl FnMut(&mut State) -> bool,
    draw: impl FnMut(&State),
) -> ! {
    let mut second = crate::time();
    let idle = |state: &mut State| {
        let now = crate::time();
        now != core::mem::replace(&mut second, now) && tick(state)
    };
    run_idle(state, update, idle, draw)
}

/// runと同じですが、キーが無い間もidleを呼び続け、trueを返したら描き直します。
pub fn run_idle<State>(
    state: &mut State,
    mut update: impl FnMut(&mut State, Key) -> bool,
    mut idle: impl FnMut(&mut State) -> bool,
    mut draw: impl FnMut(&State),
) -> ! {
    let mut keyboard = Keyboard::new();
    let mut blink = Blink::new();
    draw_frame(|| draw(state));
    loop {
        let key = poll_key(&mut keyboard).map(KeyHints::resolve_click);
        let mut redraw = key.is_some_and(|key| update(state, key));
        redraw |= idle(state);
        redraw |= blink.flipped(key.is_some());
        if redraw {
            draw_frame(|| draw(state));
        }
        if key.is_none() && !redraw {
            crate::wait(crate::IDLE_MS);
        }
    }
}

fn draw_frame(draw: impl FnOnce()) {
    let buffered = crate::syscall(crate::BEGIN_FRAME, [0; 6]) == 0;
    if !buffered {
        crate::clear();
    }
    FRAME.fetch_add(1, Relaxed);
    key_hints::clear_actions();
    CURSOR_DRAWN.store(false, Relaxed);
    draw();
    ime::draw_candidates();
    if buffered {
        crate::syscall(crate::PRESENT_FRAME, [0; 6]);
    } else {
        CURSOR_DRAWN.store(false, Relaxed); // 描き直すたびに画面がちらつくので、点滅させない
    }
}

// 最後に描いたフレームに表示された部品だけをクリックできる。
static FRAME: AtomicUsize = AtomicUsize::new(0);

struct HitArea(Cell<Option<(usize, Area)>>);

impl HitArea {
    const fn new() -> Self {
        Self(Cell::new(None))
    }

    fn set(&self, area: Area) {
        self.0.set(Some((FRAME.load(Relaxed), area)));
    }

    fn clear(&self) {
        self.0.set(None);
    }

    fn at(&self, x: u64, y: u64) -> Option<Area> {
        let (frame, area) = self.0.get()?;
        (frame == FRAME.load(Relaxed) && area.contains(x, y)).then_some(area)
    }
}

// カーソルの点滅。0.5秒ごとに切り替え、キーが来たら点灯からやり直す
static CURSOR_ON: AtomicBool = AtomicBool::new(true);
static CURSOR_DRAWN: AtomicBool = AtomicBool::new(false); // 最後に描いた画面に、点滅するカーソルがある

/// 点滅するカーソルを今描くかどうかを返します。
fn cursor_on() -> bool {
    CURSOR_DRAWN.store(true, Relaxed);
    CURSOR_ON.load(Relaxed)
}

struct Blink {
    since: u64, // 点灯し始めた時刻
    half: u64,  // 点灯と消灯それぞれの長さ
}

impl Blink {
    fn new() -> Self {
        Self { since: crate::ticks(), half: (crate::ticks_per_second() / 2).max(1) }
    }

    // 画面のカーソルを切り替える時が来たら true を返す
    fn flipped(&mut self, key: bool) -> bool {
        let now = crate::ticks();
        if key {
            self.since = now;
        }
        let drawn = CURSOR_DRAWN.load(Relaxed);
        let on = !drawn || now.wrapping_sub(self.since) / self.half % 2 == 0;
        CURSOR_ON.swap(on, Relaxed) != on && drawn
    }
}

// poll_key が最後に返したキーは、テンキーのもの（入力欄が日本語入力に伝える）
static NUMPAD: AtomicBool = AtomicBool::new(false);

fn numpad() -> bool {
    NUMPAD.load(Relaxed)
}

/// キーまたは左クリックを受け取ります。キーが無ければアプリの実行順を譲ります。
pub fn poll_key(keyboard: &mut Keyboard) -> Option<Key> {
    while let Some(code) = crate::get_key_code() {
        if let Some(key) = keyboard.process(code) {
            NUMPAD.store(keyboard.numpad(), Relaxed);
            return Some(key);
        }
    }
    let (x, y) = crate::poll_click()?;
    let now = crate::ticks();
    let [last, last_x, last_y] = [(&LAST_CLICK[0], now), (&LAST_CLICK[1], x), (&LAST_CLICK[2], y)]
        .map(|(slot, value)| slot.swap(value, Relaxed));
    let double = now.wrapping_sub(last) <= crate::ticks_per_second() / 2
        && x.abs_diff(last_x) <= DOUBLE_CLICK_SLOP
        && y.abs_diff(last_y) <= DOUBLE_CLICK_SLOP;
    if double {
        LAST_CLICK[1].store(u64::MAX, Relaxed); // 3回目を、次のダブルクリックにしない
    }
    DOUBLE_CLICK.store(double, Relaxed);
    ime::click(x, y)
}

// 直前のクリックの時刻と位置
static LAST_CLICK: [AtomicU64; 3] = [AtomicU64::new(0), AtomicU64::new(u64::MAX), AtomicU64::new(0)];
static DOUBLE_CLICK: AtomicBool = AtomicBool::new(false);
const DOUBLE_CLICK_SLOP: u64 = 4; // 2回のクリックの間に動いてよい距離

/// 最後に受け取ったクリックが、同じ場所で続けて押した2回目なら true を返します。
pub fn double_clicked() -> bool {
    DOUBLE_CLICK.load(Relaxed)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Color {
    Normal,
    Muted,
    Success,
    Error,
    Black,
    Blue,
    Green,
    Cyan,
    Red,
    Magenta,
    Brown,
    LightGray,
    Gray,
    LightBlue,
    LightGreen,
    LightCyan,
    LightRed,
    LightMagenta,
    Yellow,
    White,
}

impl Color {
    const fn palette_index(self) -> u8 {
        match self {
            Self::Black => 0,
            Self::Blue => 1,
            Self::Green => 2,
            Self::Cyan => 3,
            Self::Red => 4,
            Self::Magenta => 5,
            Self::Brown => 6,
            Self::Muted | Self::LightGray => 7,
            Self::Gray => 8,
            Self::LightBlue => 9,
            Self::Success | Self::LightGreen => 10,
            Self::LightCyan => 11,
            Self::Error | Self::LightRed => 12,
            Self::LightMagenta => 13,
            Self::Yellow => 14,
            Self::Normal | Self::White => 15,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FontSize {
    Normal,
    Small,
}

impl FontSize {
    pub const fn line_height(self) -> u64 {
        match self {
            Self::Normal => 30,
            Self::Small => 16,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Style {
    color: Color,
    font_size: FontSize,
}

impl Style {
    pub const fn new() -> Self {
        Self {
            color: Color::Normal,
            font_size: FontSize::Normal,
        }
    }

    pub const fn color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    pub const fn font_size(mut self, font_size: FontSize) -> Self {
        self.font_size = font_size;
        self
    }
}

impl Default for Style {
    fn default() -> Self {
        Self::new()
    }
}

/// 一行のテキストをAppの描画領域に表示します。
pub struct Text<'a> {
    bytes: &'a [u8],
    style: Style,
}

impl<'a> Text<'a> {
    pub const fn new(text: &'a str) -> Self {
        Self::from_bytes(text.as_bytes())
    }

    /// UTF-8として解釈し、不正なバイト列は描画時に置換文字にします。
    pub const fn from_bytes(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            style: Style::new(),
        }
    }

    pub const fn style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }

    /// 座標を指定して描画します。成功なら0、256バイトを超える場合や
    /// 座標が描画領域外の場合は[`crate::ERROR`]を返します。
    pub fn draw_at(&self, x: u64, y: u64) -> u64 {
        if self.bytes.is_empty() {
            return 0;
        }

        let color = self.style.color.palette_index();
        match self.style.font_size {
            FontSize::Normal => crate::print(self.bytes, x, y, color),
            FontSize::Small => crate::print_small(self.bytes, x, y, color),
        }
    }
}

// 部品の配色
const OUTLINE: Color = Color::Gray; // 入力欄やリストの枠
const FOCUS: Color = Color::LightCyan; // フォーカスのある部品の枠と、選択中の行
const FACE: Color = Color::White; // ボタンの面
const FACE_EDGE: Color = Color::LightGray; // ボタンの下の縁
const ON_FACE: Color = Color::Black; // 明るい面に書く文字
const PANEL: Color = Color::LightBlue; // ダイアログの地

// 部品の大きさ
const BORDER: u64 = 2; // 枠の太さ
const PAD_X: u64 = 10; // 枠と文字の間（左右）
const PAD_Y: u64 = 6; // 枠と文字の間（上下）
const GAP: u64 = 10; // 横に並べるものの間
/// リストや入力欄で使うスクロールバーの幅です。
pub const SCROLL_WIDTH: u64 = 6;

fn draw_line(bytes: &[u8], style: Style, x: u64, y: u64, width: u64) -> usize {
    let mut consumed = 0;
    let mut advance = 0;
    while consumed < bytes.len() && advance < width {
        let remaining = &bytes[consumed..];
        let (len, pixels) = fit(remaining, width - advance, style.font_size);
        if len == 0 {
            break;
        }
        Text::from_bytes(&remaining[..len]).style(style).draw_at(x + advance, y);
        consumed += len;
        advance += pixels;
    }
    consumed
}

fn fit(bytes: &[u8], width: u64, font_size: FontSize) -> (usize, u64) {
    crate::fit_text(bytes, width, font_size == FontSize::Small)
}

// width に入るバイト数と、その幅
fn measure(bytes: &[u8], width: u64, font_size: FontSize) -> (usize, u64) {
    let mut consumed = 0;
    let mut advance = 0;
    while consumed < bytes.len() {
        let (len, pixels) = fit(&bytes[consumed..], width - advance, font_size);
        if len == 0 {
            break;
        }
        consumed += len;
        advance += pixels;
    }
    (consumed, advance)
}

/// 一行の文字列を描いたときの幅を返します。
pub fn text_width(bytes: &[u8], font_size: FontSize) -> u64 {
    measure(bytes, u32::MAX as u64, font_size).1
}

const fn control_height(font_size: FontSize) -> u64 {
    font_size.line_height() + 2 * (BORDER + PAD_Y)
}

fn outline(focused: bool) -> Color {
    if focused { FOCUS } else { OUTLINE }
}

// 塗りつぶした部品の外側に、すき間を空けて描くフォーカスの枠
fn focus_ring(area: Area) {
    area.grow(BORDER + 1).frame(BORDER, FOCUS);
}

/// areaの右端に、全体のうち最初に見えている位置と表示範囲を示すバーを描きます。
/// total、visible、firstには同じ単位（行数や画素数）を使います。
pub fn scroll_indicator(area: Area, total: usize, visible: usize, first: usize) {
    if total <= visible || area.width < SCROLL_WIDTH {
        return;
    }
    let track = Area {
        x: area.x + area.width - SCROLL_WIDTH,
        width: SCROLL_WIDTH,
        ..area
    };
    let (total, visible) = (total as u64, visible as u64);
    let thumb_height = (track.height * visible / total).max(6).min(track.height);
    let travel = track.height - thumb_height;
    let offset = travel * (first as u64).min(total - visible) / (total - visible);

    track.fill(Color::Black);
    Area { y: track.y + offset, height: thumb_height, ..track }
        .shrink(1, 1)
        .fill(FACE_EDGE);
}

// UTF-8 の text で、index の前の文字が始まる位置
fn previous_char(text: &[u8], index: usize) -> usize {
    (0..index).rev().find(|&i| is_char_start(text[i])).unwrap_or(0)
}

// index の次の文字が始まる位置
fn next_char(text: &[u8], index: usize) -> usize {
    (index + 1..text.len()).find(|&i| is_char_start(text[i])).unwrap_or(text.len())
}

fn is_char_start(byte: u8) -> bool {
    byte & 0xC0 != 0x80
}

fn activates(key: Key) -> bool {
    matches!(key, Key::Enter | Key::Character(b' '))
}
