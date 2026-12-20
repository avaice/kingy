//! Kingy の UI 部品。部品は状態を持ち、渡された矩形に描き、入力を受けて、起きたことを返す。
//! 矩形を決めるのは呼ぶ側（Rust なら Panel に置く位置、HTML なら CSS のレイアウト）
#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod area;
mod button;
mod canvas;
mod check;
mod dialog;
mod edit;
mod field;
mod label;
mod list;
mod menu;
mod panel;
mod progress;
mod scrollbar;
mod select;
pub mod skin;
mod slider;
mod status;
mod tabs;
mod tree;

use core::any::Any;

use font::{Font, Fonts, Missing, Style};

pub use area::TextArea;
pub use button::{Button, ToolButton};
pub use canvas::{Align, Canvas, Icon, Way};
pub use check::{Checkbox, Radio};
pub use dialog::{Choice, Dialog};
pub use field::TextField;
pub use label::Label;
pub use list::{Column, List, Row};
pub use menu::{Closed, Item, MenuBar, MenuRequest};
pub use panel::{Id, Panel};
pub use progress::Progress;
pub use scrollbar::Scrollbar;
pub use select::Select;
pub use slider::Slider;
pub use status::StatusBar;
pub use tabs::Tabs;
pub use tree::{Node, Tree};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub w: i32,
    pub h: i32,
}

/// 画素の矩形
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn right(self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(self) -> i32 {
        self.y + self.h
    }

    pub fn contains(self, p: Point) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    /// 四辺を d ずつ内側へ（負なら外側へ）
    pub fn inset(self, d: i32) -> Rect {
        Rect { x: self.x + d, y: self.y + d, w: (self.w - 2 * d).max(0), h: (self.h - 2 * d).max(0) }
    }

    pub fn intersect(self, other: Rect) -> Rect {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        Rect {
            x,
            y,
            w: (self.right().min(other.right()) - x).max(0),
            h: (self.bottom().min(other.bottom()) - y).max(0),
        }
    }

    pub fn union(self, other: Rect) -> Rect {
        if self.w == 0 || self.h == 0 {
            return other;
        }
        if other.w == 0 || other.h == 0 {
            return self;
        }
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Rect { x, y, w: self.right().max(other.right()) - x, h: self.bottom().max(other.bottom()) - y }
    }
}

/// 字と倍率
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub font: Font,
    pub scale: i32, // 100 で等倍
}

impl Look {
    /// 部品の字の大きさ（等倍での px）
    pub const TEXT: u32 = 12;

    /// 倍率 scale で使う字を用意する。まだ読んでいないフォントが要るなら Err
    pub fn new(fonts: &mut Fonts, scale: i32) -> Result<Look, Missing> {
        Ok(Look { font: fonts.font(Style::default(), Look::TEXT * scale as u32 / 100)?, scale })
    }

    /// 等倍での長さを画素にする
    pub fn px(self, v: i32) -> i32 {
        v * self.scale / 100
    }

    /// 線の太さ
    pub fn line(self) -> i32 {
        self.px(1).max(1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mouse {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Escape,
    Tab,
    Backspace,
    Delete,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    F(u8),
    Alt, // 単独で押して離すと、メニューバーに入る
}

/// 部品への入力。座標は矩形と同じ座標系
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Move(Point), // 上にいる間と、押し始めてから離すまで届く
    Leave,
    Down(Point, Mouse, Mods),
    Up(Point, Mouse),
    Wheel(Point, i32), // 手前に回すと正
    Double(Point),     // 同じ所で続けて押した2回目を、離した
    Key(Key, Mods),
    KeyUp(Key),
    Focus,
    Blur,
    Tick(u32), // 今の時刻（ミリ秒）。押しっぱなしの繰り返しなどに使う
}

/// 字を扱う部品（入力欄）への操作
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit<'a> {
    Copy,
    Cut,
    Paste,
    Insert(&'a str),
    SelectAll,
    Undo,
    Redo,
    /// 未確定の文字列（日本語入力の途中）を置き換える。空なら消す。範囲は、その中で変換している文節
    Compose(&'a str, Option<core::ops::Range<usize>>),
}

/// 部品で起きたこと
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message {
    Click,
    Change,
    Select,       // 一覧の選択が変わった
    Open,         // 一覧の行をダブルクリックしたか、Enter を押した
    Menu(Point),  // 右クリックか Shift+F10。その場所にメニューを出す（選択も変わっていることがある）
    Sort(usize),  // 一覧の見出しを押した（列の番号）
    Command(u32), // メニューの項目を選んだ（Item の id）
    Submit,       // 入力欄で Enter を押した
    Answer(u32),  // ダイアログのボタンを押した（Choice の value）
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reply {
    pub redraw: bool,
    pub used: bool, // キーを使った（false なら呼ぶ側が Tab や Enter として扱う）
    pub message: Option<Message>,
}

impl Reply {
    pub const NONE: Reply = Reply { redraw: false, used: false, message: None };
    pub const REDRAW: Reply = Reply { redraw: true, used: true, message: None };

    pub const fn message(message: Message) -> Reply {
        Reply { redraw: true, used: true, message: Some(message) }
    }

    pub const fn redraw_if(changed: bool) -> Reply {
        Reply { redraw: changed, used: true, message: None }
    }
}

pub trait Widget: Any {
    /// Opt in to timed hover feedback. Rows and trees change immediately.
    fn fade_hover(&self) -> bool {
        false
    }
    /// 望む大きさ
    fn size(&self, fonts: &Fonts, look: Look) -> Size;
    /// rect に描く。フォーカスの枠だけは rect の外（2px まで）に出ることがある
    fn paint(&self, canvas: &mut Canvas, rect: Rect);
    fn event(&mut self, fonts: &Fonts, look: Look, rect: Rect, event: Event) -> Reply;
    fn disabled(&self) -> bool;
    /// フォーカスを受ける（Tab で止まる）
    fn focusable(&self) -> bool {
        !self.disabled()
    }
    /// at がこの部品の上か。矩形の中に、下の部品へ通したい所があるなら false を返す
    fn hit(&self, _fonts: &Fonts, _look: Look, rect: Rect, at: Point) -> bool {
        rect.contains(at)
    }
    /// Some を返している間、呼ぶ側がその場所にメニューを出す
    fn menu(&self, _fonts: &Fonts, _look: Look, _rect: Rect) -> Option<MenuRequest<'_>> {
        None
    }
    /// 出していたメニューが閉じた。used を返すと、選ばれた項目の Message::Command の代わりに、返した message が届く
    fn menu_closed(&mut self, _fonts: &Fonts, _look: Look, _rect: Rect, _how: Closed) -> Reply {
        Reply::NONE
    }
    /// キーを全部受け取る（メニューバーをキーで選んでいる間）
    fn grabs_keys(&self) -> bool {
        false
    }
    /// 字を扱う部品なら、選んでいる文字（選んでいなければ空）
    fn selection(&self) -> Option<&str> {
        None
    }
    /// 未確定の文字列（日本語入力の途中）がある
    fn composing(&self) -> bool {
        false
    }
    /// 字への操作。字を扱わない部品は何もしない
    fn edit(&mut self, _fonts: &Fonts, _look: Look, _rect: Rect, _edit: Edit) -> Reply {
        Reply::NONE
    }
}
