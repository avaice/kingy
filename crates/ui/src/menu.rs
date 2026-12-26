//! メニュー。開いた一覧（Popup）は部品の矩形の外に出るので、出す場所と入力は Panel が受け持つ
use alloc::string::String;
use alloc::vec::Vec;

use font::Fonts;

use crate::canvas::text_width;
use crate::{Align, Canvas, Event, Key, Look, Mods, Mouse, Point, Rect, Reply, Size, Widget, skin};

/// メニューの項目。選ぶと Message::Command(id) が届く
#[derive(Clone, Debug, Default)]
pub struct Item {
    pub id: u32,
    pub text: String, // 空なら区切り線
    pub shortcut: String,
    pub disabled: bool,
    pub checked: bool,
}

impl Item {
    pub fn new(id: u32, text: &str) -> Item {
        Item { id, text: text.into(), ..Item::default() }
    }

    pub fn separator() -> Item {
        Item::default()
    }

    /// 右端に出すショートカットの表示（キーを受けるのは呼ぶ側）
    pub fn shortcut(self, shortcut: &str) -> Item {
        Item { shortcut: shortcut.into(), ..self }
    }

    pub fn disabled(self, disabled: bool) -> Item {
        Item { disabled, ..self }
    }

    pub fn checked(self, checked: bool) -> Item {
        Item { checked, ..self }
    }

    fn separates(&self) -> bool {
        self.text.is_empty()
    }
}

/// 部品が出したいメニュー
pub struct MenuRequest<'a> {
    pub key: usize, // 同じ部品が別のメニューに切り替えたら、違う値にする
    pub items: &'a [Item],
    pub at: Point, // 左上
    pub min_width: i32,
    pub hot: Option<usize>, // 開いたときに選んでおく項目
}

/// メニューの閉じ方
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closed {
    Picked(u32),
    Escape,
    Outside(Point), // メニューの外を押した
    Other,
}

/// 開いたメニュー
pub(crate) struct Popup {
    pub owner: usize,
    pub key: Option<usize>, // 部品が出したメニューなら、その key
    pub items: Vec<Item>,
    pub hot: Option<usize>,
    pub rect: Rect, // measure が決める
    pub dirty: bool,
    pub pressed: Option<Point>, // 開いた押下の場所。そこから動かすか、メニューの中を押すまで持つ
    at: Point,
    min_width: i32,
}

impl Popup {
    pub fn new(
        owner: usize,
        key: Option<usize>,
        items: Vec<Item>,
        at: Point,
        min_width: i32,
        hot: Option<usize>,
    ) -> Popup {
        let rect = Rect { x: at.x, y: at.y, w: 0, h: 0 };
        Popup { owner, key, items, hot, rect, dirty: true, pressed: None, at, min_width }
    }

    fn pad(look: Look) -> i32 {
        look.line() + look.px(3)
    }

    fn height(item: &Item, look: Look) -> i32 {
        if item.separates() { look.px(8) } else { look.px(22) }
    }

    /// 大きさを測り、bounds からはみ出さない場所に置く
    pub fn measure(&mut self, fonts: &Fonts, look: Look, bounds: Rect) {
        let widest = |text: fn(&Item) -> &str| {
            self.items.iter().map(|item| text_width(fonts, look, text(item))).max().unwrap_or(0)
        };
        let (text, shortcut) = (widest(|item| &item.text), widest(|item| &item.shortcut));
        let item = look.px(28) + text + if shortcut > 0 { look.px(24) + shortcut } else { 0 } + look.px(12);
        let w = (item + 2 * Self::pad(look)).max(if self.min_width > 0 { self.min_width } else { look.px(170) });
        let h = self.items.iter().map(|item| Self::height(item, look)).sum::<i32>() + 2 * Self::pad(look);
        let x = self.at.x.min(bounds.right() - w).max(bounds.x);
        let y = self.at.y.min(bounds.bottom() - h).max(bounds.y);
        self.rect = Rect { x, y, w, h };
        self.dirty = true;
    }

    fn item_rect(&self, look: Look, index: usize) -> Rect {
        let pad = Self::pad(look);
        let y = self.rect.y + pad + self.items[..index].iter().map(|item| Self::height(item, look)).sum::<i32>();
        Rect { x: self.rect.x + pad, y, w: self.rect.w - 2 * pad, h: Self::height(&self.items[index], look) }
    }

    /// at にある、選べる項目
    pub fn item_at(&self, look: Look, at: Point) -> Option<usize> {
        (0..self.items.len())
            .find(|&index| self.item_rect(look, index).contains(at))
            .filter(|&index| !self.items[index].disabled && !self.items[index].separates())
    }

    /// from の次（step が -1 なら前）の選べる項目。端まで行ったら反対の端へ回る
    pub fn step(&self, from: Option<usize>, step: isize) -> Option<usize> {
        let count = self.items.len() as isize;
        let start = from.map_or(if step > 0 { -1 } else { count }, |from| from as isize);
        (1..=count)
            .map(|n| (start + step * n).rem_euclid(count) as usize)
            .find(|&index| !self.items[index].disabled && !self.items[index].separates())
    }

    /// at が、開いた押下の場所のままか。離れたら、そこへ戻っても false
    pub fn still(&mut self, look: Look, at: Point) -> bool {
        let slop = look.px(4);
        self.pressed = self.pressed.filter(|from| (from.x - at.x).abs() <= slop && (from.y - at.y).abs() <= slop);
        self.pressed.is_some()
    }

    pub fn set_hot(&mut self, hot: Option<usize>) {
        self.dirty |= core::mem::replace(&mut self.hot, hot) != hot;
    }

    /// ポインターが at に来た。無効な項目の上なら選択を外し、区切りや余白の上ならそのまま
    pub fn hover(&mut self, look: Look, at: Point) {
        if let Some(index) = (0..self.items.len()).find(|&index| self.item_rect(look, index).contains(at))
            && !self.items[index].separates()
        {
            self.set_hot((!self.items[index].disabled).then_some(index));
        }
    }

    pub fn paint(&self, canvas: &mut Canvas) {
        let look = canvas.look;
        canvas.frame(self.rect, look.px(4), look.line(), skin::MENU_LINE, skin::MENU, skin::MENU);
        for (index, item) in self.items.iter().enumerate() {
            let area = self.item_rect(look, index);
            if item.separates() {
                let line =
                    Rect { x: area.x + look.px(2), y: area.y + look.px(3), w: area.w - look.px(4), h: look.line() };
                canvas.fill(line, skin::HEAD_LINE);
                canvas.fill(Rect { y: line.y + look.line(), ..line }, skin::CONTENT);
                continue;
            }
            let hot = self.hot == Some(index) && !item.disabled;
            if hot {
                canvas.round(area, look.px(3), skin::SELECT);
            }
            let ink = if item.disabled {
                skin::OFF_INK
            } else if hot {
                skin::SELECT_INK
            } else {
                skin::INK
            };
            if item.checked {
                canvas.check(Point { x: area.x + look.px(9), y: area.y + look.px(6) }, ink);
            }
            let text = Rect { x: area.x + look.px(28), w: (area.w - look.px(28) - look.px(12)).max(0), ..area };
            canvas.text(text, Align::Left, ink, &item.text);
            canvas.text(text, Align::Right, if ink == skin::INK { skin::SHORTCUT } else { ink }, &item.shortcut);
        }
    }
}

/// メニューバー。Alt か F10 でキーボードから入れる
pub struct MenuBar {
    pub menus: Vec<(String, Vec<Item>)>,
    open: Option<usize>,
    hot: Option<usize>, // キーボードで選んでいる見出し
    over: Option<usize>,
    keyboard: bool, // キーで開いた
    swallow: bool,  // 開いている見出しを押して閉じた。同じ押下でもう一度開かない
}

impl MenuBar {
    pub fn new(menus: Vec<(String, Vec<Item>)>) -> MenuBar {
        MenuBar { menus, open: None, hot: None, over: None, keyboard: false, swallow: false }
    }

    fn title(&self, fonts: &Fonts, look: Look, rect: Rect, index: usize) -> Rect {
        let width = |index: usize| text_width(fonts, look, &self.menus[index].0) + 2 * look.px(8);
        let x = rect.x + look.px(2) + (0..index).map(width).sum::<i32>();
        Rect { x, y: rect.y + look.px(1), w: width(index), h: rect.h - 2 * look.px(1) }
    }

    fn title_at(&self, fonts: &Fonts, look: Look, rect: Rect, at: Point) -> Option<usize> {
        (0..self.menus.len()).find(|&index| self.title(fonts, look, rect, index).contains(at))
    }

    // 隣の見出し。端まで行ったら反対の端へ回る
    fn beside(&self, index: usize, key: Key) -> usize {
        let count = self.menus.len();
        (index + if key == Key::Right { 1 } else { count - 1 }) % count
    }
}

impl Widget for MenuBar {
    fn size(&self, fonts: &Fonts, look: Look) -> Size {
        let titles: i32 = self.menus.iter().map(|(title, _)| text_width(fonts, look, title) + 2 * look.px(8)).sum();
        Size { w: titles + 2 * look.px(2), h: look.px(22) }
    }

    fn paint(&self, canvas: &mut Canvas, rect: Rect) {
        let look = canvas.look;
        canvas.fill(rect, skin::FACE);
        for (index, (title, _)) in self.menus.iter().enumerate() {
            let area = self.title(canvas.fonts, look, rect, index);
            let open = self.open == Some(index);
            if open {
                canvas.round(area, look.px(3), skin::SELECT);
            } else if self.hot == Some(index) || self.over == Some(index) {
                canvas.round(area, look.px(3), skin::SELECT_OFF);
            }
            canvas.text(area, Align::Center, if open { skin::SELECT_INK } else { skin::INK }, title);
        }
    }

    fn event(&mut self, fonts: &Fonts, look: Look, rect: Rect, event: Event) -> Reply {
        if self.menus.is_empty() {
            return Reply::NONE;
        }
        let before = (self.open, self.hot, self.over);
        let swallow = core::mem::take(&mut self.swallow);
        let mut used = true;
        match event {
            Event::Move(at) => {
                self.over = self.title_at(fonts, look, rect, at);
                // 開いている間は、隣に乗せるだけで切り替わる
                if let (Some(_), Some(over)) = (self.open, self.over) {
                    (self.open, self.keyboard) = (Some(over), false);
                }
            }
            Event::Leave => self.over = None,
            Event::Down(at, Mouse::Left, _) => {
                if let Some(title) = self.title_at(fonts, look, rect, at).filter(|_| !swallow) {
                    (self.open, self.hot, self.keyboard) = (Some(title), None, false);
                }
            }
            Event::Blur => (self.hot, used) = (None, false),
            // Alt か F10 で見出しに入り、もう一度で抜ける
            Event::Key(Key::Alt | Key::F(10), Mods { shift: false, .. }) if self.open.is_none() => {
                self.hot = if self.hot.is_some() { None } else { Some(0) };
            }
            Event::Key(key, _) => match (self.open, self.hot, key) {
                (Some(open), _, Key::Left | Key::Right) => {
                    (self.open, self.keyboard) = (Some(self.beside(open, key)), true)
                }
                (None, Some(hot), Key::Left | Key::Right) => self.hot = Some(self.beside(hot, key)),
                (None, Some(hot), Key::Down | Key::Up | Key::Enter | Key::Char(' ')) => {
                    (self.open, self.hot, self.keyboard) = (Some(hot), None, true)
                }
                (None, Some(_), Key::Escape) => self.hot = None,
                (None, None, _) => used = false,
                _ => {}
            },
            _ => used = false,
        }
        Reply { redraw: before != (self.open, self.hot, self.over), used, message: None }
    }

    fn disabled(&self) -> bool {
        false
    }

    fn focusable(&self) -> bool {
        false
    }

    fn menu(&self, fonts: &Fonts, look: Look, rect: Rect) -> Option<MenuRequest<'_>> {
        let open = self.open?;
        let at = Point { x: self.title(fonts, look, rect, open).x, y: rect.bottom() };
        let items = &self.menus[open].1;
        // キーで開いたら、最初の項目を選んでおく
        let hot = items.iter().position(|item| !item.disabled && !item.separates()).filter(|_| self.keyboard);
        Some(MenuRequest { key: open, items, at, min_width: 0, hot })
    }

    fn menu_closed(&mut self, fonts: &Fonts, look: Look, rect: Rect, how: Closed) -> Reply {
        let Some(open) = self.open.take() else { return Reply::NONE };
        match how {
            // Esc は一覧だけ閉じて、見出しに戻る
            Closed::Escape => self.hot = Some(open),
            Closed::Outside(at) => self.swallow = self.title_at(fonts, look, rect, at) == Some(open),
            _ => {}
        }
        Reply { redraw: true, used: false, message: None }
    }

    fn grabs_keys(&self) -> bool {
        self.hot.is_some()
    }
}
