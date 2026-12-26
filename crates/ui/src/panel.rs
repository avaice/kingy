//! 部品を並べる面。入力を部品に配り、フォーカスと Tab・Enter・Esc、メニュー、クリップボードをまとめる
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::any::Any;

use font::Fonts;

use crate::menu::Popup;
use crate::{
    Button, Canvas, Closed, Dialog, Edit, Event, Item, Key, Look, Message, Mods, Mouse, Point, Radio, Rect, Reply,
    Tabs, Widget,
};

/// Panel に置いた部品の番号
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Id(usize);

struct Slot {
    rect: Rect,
    widget: Box<dyn Widget>,
    hover_level: u16,
    group: usize,                 // 同じ番号のラジオから1つだけ選ぶ（0 は組なし）
    page: Option<(usize, usize)>, // タブと、そのページの番号。そのページを選んでいる間だけ出る
    dirty: bool,
    tip: String, // ポインターを乗せておくと出る説明。空なら出ない
    hidden: bool,
    covers: Vec<Rect>, // 上に重なっているもの（ページのメニューなど）。そこには描かず、入力も受けない
}

// 出ているダイアログ
struct Modal {
    owner: usize,
    dialog: Dialog,
}

// 出ているツールチップ
struct Tip {
    owner: usize,
    rect: Rect,
    dirty: bool,
}

pub struct Panel {
    pub look: Look,
    appearance: u8,
    pub face: u32,         // 部品の下の色
    touched: Rect,         // 下の絵が描き直された範囲（重なる部品を描き直す）
    pub clipboard: String, // コピーした文字。OS のクリップボードとつなぐなら、呼ぶ側が読み書きする
    items: Vec<Slot>,
    groups: usize,
    focus: Option<usize>,
    hover: Option<usize>,
    capture: Option<usize>, // 左ボタンを押し始めた部品。離すまで入力はここへ届く
    default: Option<usize>,
    cancel: Option<usize>,
    active: bool,                           // この面のあるウィンドウが前面にある
    keyboard: bool,                         // 最後の操作がキーボードだった
    now: Option<u32>,                       // 最後の Tick の時刻。Tick が来ていなければ None
    last_down: Option<(usize, Point, u32)>, // 直前に左ボタンを押した部品・場所・時刻
    double: bool,                           // 今押しているのは、続けて押した2回目
    popup: Option<Popup>,                   // 開いているメニュー。開いている間、入力はまずここへ届く
    damage: Rect,                           // 閉じたメニューがあった所。次の paint で描き直す
    bounds: Rect,                           // 描く先の大きさ。メニューをこの中に収める
    rest: Option<(usize, Option<u32>)>, // ポインターが乗っている説明つきの部品と、乗った時刻（None なら、乗り直すまで出さない）
    tip: Option<Tip>,
    modal: Option<Box<Modal>>, // 出ている間、入力はここだけに届く
    answer: String,            // 最後に閉じたダイアログの入力欄の字
}

impl Panel {
    /// Apply the shell preference byte without fetching files from each app.
    pub fn set_appearance(&mut self, flags: u8) {
        if self.appearance != flags {
            self.appearance = flags;
            for item in &mut self.items {
                item.dirty = true;
            }
        }
    }

    pub fn new(look: Look, face: u32) -> Panel {
        Panel {
            look,
            face,
            appearance: 0,
            touched: Rect::default(),
            clipboard: String::new(),
            items: Vec::new(),
            groups: 0,
            focus: None,
            hover: None,
            capture: None,
            default: None,
            cancel: None,
            active: true,
            keyboard: false,
            now: None,
            last_down: None,
            double: false,
            popup: None,
            damage: Rect::default(),
            bounds: Rect::new(-(1 << 20), -(1 << 20), 1 << 21, 1 << 21),
            rest: None,
            tip: None,
            modal: None,
            answer: String::new(),
        }
    }

    /// 部品を置く。Tab は置いた順に回る
    pub fn add(&mut self, rect: Rect, widget: impl Widget) -> Id {
        self.items.push(Slot {
            rect,
            hover_level: 0,
            widget: Box::new(widget),
            group: 0,
            page: None,
            dirty: true,
            tip: String::new(),
            hidden: false,
            covers: Vec::new(),
        });
        Id(self.items.len() - 1)
    }

    /// 置いてある部品を別の部品に入れ替える
    pub fn replace(&mut self, id: Id, widget: impl Widget) {
        let item = &mut self.items[id.0];
        item.widget = Box::new(widget);
        item.dirty = true;
    }

    /// 部品を隠す（描かず、入力も届かない）
    pub fn hide(&mut self, fonts: &Fonts, id: Id, hidden: bool) {
        if self.items[id.0].hidden == hidden {
            return;
        }
        if hidden {
            if self.focus == Some(id.0) {
                self.set_focus(fonts, None);
            }
            if self.hover == Some(id.0) {
                self.hover = None;
            }
            if self.capture == Some(id.0) {
                self.capture = None;
            }
            self.damage = self.damage.union(self.items[id.0].rect);
        }
        self.items[id.0].hidden = hidden;
        self.items[id.0].dirty = true;
    }

    /// 下の絵（paint_over の under が描くもの）の rect が描き直された。次の paint で、重なる部品を描き直す
    pub fn touch(&mut self, rect: Rect) {
        self.touched = self.touched.union(rect);
    }

    /// 次の paint で、rect を下から描き直す
    pub fn damage(&mut self, rect: Rect) {
        self.damage = self.damage.union(rect);
    }

    /// at にある部品
    pub fn hit(&self, fonts: &Fonts, at: Point) -> Option<Id> {
        self.at(fonts, at).map(Id)
    }

    /// 左ボタンを押している部品がある（離すまで、入力はその部品へ届く）
    pub fn captured(&self) -> bool {
        self.capture.is_some()
    }

    /// フォーカスを外す
    pub fn blur(&mut self, fonts: &Fonts) {
        self.set_focus(fonts, None);
    }

    pub fn rect(&self, id: Id) -> Rect {
        self.items[id.0].rect
    }

    /// 部品の上に重なっているもの。そこには描かず、入力も受けない
    pub fn set_covers(&mut self, id: Id, covers: Vec<Rect>) {
        let item = &mut self.items[id.0];
        if item.covers != covers {
            item.covers = covers;
            item.dirty = true;
        }
    }

    pub fn set_rect(&mut self, id: Id, rect: Rect) {
        self.items[id.0].rect = rect;
        self.items[id.0].dirty = true;
    }

    pub fn get<T: Widget>(&self, id: Id) -> Option<&T> {
        (&*self.items[id.0].widget as &dyn Any).downcast_ref()
    }

    /// 書き換えるために借りる。次の paint で描き直す
    pub fn get_mut<T: Widget>(&mut self, id: Id) -> Option<&mut T> {
        self.items[id.0].dirty = true;
        (&mut *self.items[id.0].widget as &mut dyn Any).downcast_mut()
    }

    /// ポインターを 0.5 秒乗せておくと出る説明
    pub fn set_tip(&mut self, id: Id, text: &str) {
        self.hide_tip();
        self.items[id.0].tip = text.into();
    }

    /// Enter で押すボタン
    pub fn set_default(&mut self, id: Id) {
        self.default = Some(id.0);
    }

    /// Esc で押すボタン
    pub fn set_cancel(&mut self, id: Id) {
        self.cancel = Some(id.0);
    }

    /// ラジオを1つの組にする
    pub fn group(&mut self, ids: &[Id]) {
        self.groups += 1;
        for id in ids {
            self.items[id.0].group = self.groups;
        }
    }

    /// タブのページごとに、そこに置く部品を決める。選んだページの部品だけが出る。部品はタブの矩形の中に、タブより後に置く
    pub fn pages(&mut self, tabs: Id, pages: &[&[Id]]) {
        for (page, ids) in pages.iter().enumerate() {
            for id in ids.iter().filter(|id| id.0 != tabs.0) {
                self.items[id.0].page = Some((tabs.0, page));
            }
        }
    }

    // 出ているか（選んでいないページの部品は出ない）
    fn visible(&self, index: usize) -> bool {
        if self.items[index].hidden {
            return false;
        }
        let Some((tabs, page)) = self.items[index].page else { return true };
        let selected = (&*self.items[tabs].widget as &dyn Any).downcast_ref::<Tabs>().map(Tabs::selected);
        self.visible(tabs) && selected.is_none_or(|selected| selected == page)
    }

    pub fn focused(&self) -> Option<Id> {
        self.focus.map(Id)
    }

    pub fn focus(&mut self, fonts: &Fonts, id: Id) {
        self.set_focus(fonts, Some(id.0));
    }

    /// at を左上にしてメニューを出す（右クリックメニュー）。選ばれたら (owner, Message::Command) が届く
    pub fn popup(&mut self, fonts: &Fonts, owner: Id, items: Vec<Item>, at: Point) {
        self.close_menu(fonts, Closed::Other);
        self.hide_tip();
        let mut popup = Popup::new(owner.0, None, items, at, 0, None);
        popup.measure(fonts, self.look, self.bounds);
        self.popup = Some(popup);
    }

    /// ダイアログを出す。閉じるまで、下の部品は操作できない。
    /// ボタンが押されたら、(owner, Message::Answer(その値)) が届く
    pub fn dialog(&mut self, fonts: &Fonts, owner: Id, mut dialog: Dialog) {
        self.close_menu(fonts, Closed::Other);
        self.hide_tip();
        if let Some(old) = self.modal.take() {
            self.damage = self.damage.union(old.dialog.rect());
        }
        if let Some(old) = self.hover.take() {
            self.send(fonts, old, Event::Leave);
        }
        self.capture = None;
        self.release_keys(fonts, None);
        if let Some(focus) = self.focus {
            self.send(fonts, focus, Event::Blur);
        }
        dialog.start(fonts, self.keyboard, self.active);
        dialog.place(self.bounds);
        self.modal = Some(Box::new(Modal { owner: owner.0, dialog }));
    }

    pub fn dialog_open(&self) -> bool {
        self.modal.is_some()
    }

    /// 出ているダイアログの矩形
    pub fn dialog_rect(&self) -> Option<Rect> {
        self.modal.as_ref().map(|modal| modal.dialog.rect())
    }

    /// 最後に閉じたダイアログの入力欄の字（Dialog::field）
    pub fn answer_text(&self) -> &str {
        &self.answer
    }

    // ダイアログが出ている間の入力
    fn modal_event(&mut self, fonts: &Fonts, event: Event) -> Option<(Id, Message)> {
        match event {
            Event::Tick(now) => self.now = Some(now),
            Event::Focus | Event::Blur => self.active = event == Event::Focus,
            _ => {}
        }
        let value = self.modal.as_mut()?.dialog.event(fonts, event, &mut self.clipboard)?;
        let modal = self.modal.take()?;
        self.answer = modal.dialog.text().into();
        self.damage = self.damage.union(modal.dialog.rect());
        self.set_keyboard(modal.dialog.keyboard());
        if let (true, Some(focus)) = (self.active, self.focus) {
            self.send(fonts, focus, Event::Focus);
        }
        Some((Id(modal.owner), Message::Answer(value)))
    }

    pub(crate) fn look(&self) -> Look {
        self.look
    }

    pub(crate) fn keyboard(&self) -> bool {
        self.keyboard
    }

    pub fn menu_open(&self) -> bool {
        self.popup.is_some()
    }

    /// フォーカスのある部品が字を扱うなら、未確定の文字列（日本語入力の途中）があるか
    pub fn composing(&self) -> Option<bool> {
        if let Some(modal) = &self.modal {
            return modal.dialog.composing();
        }
        let widget = &self.items[self.focus?].widget;
        widget.selection().map(|_| widget.composing())
    }

    /// フォーカスのある部品の字を操作する。コピーと貼り付けは clipboard を使う
    pub fn edit(&mut self, fonts: &Fonts, edit: Edit) -> Option<(Id, Message)> {
        if let Some(modal) = &mut self.modal {
            modal.dialog.edit(fonts, edit, &mut self.clipboard);
            return None;
        }
        let focus = self.focus?;
        let selected = self.items[focus].widget.selection()?;
        let reply = match edit {
            Edit::Copy | Edit::Cut => {
                if selected.is_empty() {
                    return None;
                }
                self.clipboard = selected.into();
                if edit == Edit::Copy {
                    return None;
                }
                self.apply(fonts, focus, edit)
            }
            Edit::Paste => {
                let text = core::mem::take(&mut self.clipboard);
                let reply = self.apply(fonts, focus, Edit::Insert(&text));
                self.clipboard = text;
                reply
            }
            edit => self.apply(fonts, focus, edit),
        };
        reply.message.map(|message| (Id(focus), message))
    }

    fn apply(&mut self, fonts: &Fonts, index: usize, edit: Edit) -> Reply {
        let item = &mut self.items[index];
        let reply = item.widget.edit(fonts, self.look, item.rect, edit);
        item.dirty |= reply.redraw;
        reply
    }

    fn hide_tip(&mut self) {
        if let Some(tip) = self.tip.take() {
            self.damage = self.damage.union(tip.rect);
        }
    }

    // ツールチップを部品のすぐ下に置く。下に収まらなければ上に置く
    fn place_tip(&self, fonts: &Fonts, owner: usize) -> Rect {
        let look = self.look;
        let item = &self.items[owner];
        let w = crate::canvas::text_width(fonts, look, &item.tip) + 2 * look.px(6) + 2 * look.line();
        let h = look.px(22);
        let below = item.rect.bottom() + look.px(4);
        let y = if below + h > self.bounds.bottom() { item.rect.y - look.px(4) - h } else { below };
        Rect { x: item.rect.x.min(self.bounds.right() - w).max(self.bounds.x), y, w, h }
    }

    // ツールチップを出す・消す。乗ってから 0.5 秒で出て、押す・キーを打つ・別の部品へ移ると消える
    fn sync_tip(&mut self, fonts: &Fonts, event: Event) {
        let over = self.hover.filter(|&index| !self.items[index].tip.is_empty());
        if over != self.rest.map(|(index, _)| index) {
            self.hide_tip();
            self.rest = over.map(|index| (index, self.now));
        }
        let busy = self.popup.is_some() || self.capture.is_some();
        if busy || matches!(event, Event::Down(..) | Event::Wheel(..) | Event::Key(..) | Event::Blur) {
            self.hide_tip();
            if let Some(rest) = &mut self.rest {
                rest.1 = None;
            }
        }
        if let (Event::Tick(now), Some((owner, Some(since))), None) = (event, self.rest, &self.tip)
            && now.wrapping_sub(since) >= 500
        {
            self.tip = Some(Tip { owner, rect: self.place_tip(fonts, owner), dirty: true });
        }
    }

    // メニューを閉じる。部品が出したメニューなら、その部品の返事を返す
    fn close_menu(&mut self, fonts: &Fonts, how: Closed) -> Option<Reply> {
        let popup = self.popup.take()?;
        self.damage = self.damage.union(popup.rect);
        popup.key?;
        let item = &mut self.items[popup.owner];
        let reply = item.widget.menu_closed(fonts, self.look, item.rect, how);
        item.dirty |= reply.redraw;
        Some(reply)
    }

    // 部品が出したいメニューに合わせて、開く・切り替える・閉じる
    fn sync_menu(&mut self, fonts: &Fonts, event: Event) {
        let look = self.look;
        let request = self
            .items
            .iter()
            .enumerate()
            .find_map(|(index, item)| Some((index, item.widget.menu(fonts, look, item.rect)?)));
        let new = match (request, &self.popup) {
            (Some((index, request)), popup) => {
                if popup.as_ref().is_some_and(|popup| popup.owner == index && popup.key == Some(request.key)) {
                    return;
                }
                let (key, items) = (Some(request.key), request.items.to_vec());
                let mut popup = Popup::new(index, key, items, request.at, request.min_width, request.hot);
                if let Event::Down(at, Mouse::Left, _) = event {
                    popup.pressed = Some(at);
                }
                popup.measure(fonts, look, self.bounds);
                Some(popup)
            }
            (None, Some(popup)) if popup.key.is_some() => None,
            _ => return,
        };
        if let Some(old) = core::mem::replace(&mut self.popup, new) {
            self.damage = self.damage.union(old.rect);
        }
    }

    // メニューが開いている間の入力。None なら、いつもどおりに配る
    fn menu_event(&mut self, fonts: &Fonts, event: Event) -> Option<Option<(Id, Message)>> {
        let look = self.look;
        let popup = self.popup.as_mut()?;
        let (owner, driven, inside) = (popup.owner, popup.key.is_some(), |at| popup.rect.contains(at));
        let pick = |panel: &mut Panel, index: usize| {
            let id = panel.popup.as_ref()?.items[index].id;
            match panel.close_menu(fonts, Closed::Picked(id)) {
                // 選択欄は、選んだことを自分の変化として伝える
                Some(reply) if reply.used => reply.message.map(|message| (Id(owner), message)),
                _ => Some((Id(owner), Message::Command(id))),
            }
        };
        match event {
            Event::Move(at) => {
                let inside = inside(at);
                popup.still(look, at);
                if inside {
                    popup.hover(look, at);
                } else if driven {
                    // 外では、メニューを出した部品だけが動きを受ける（メニューバーの隣の見出しへ移る）
                    let on_owner = self.items[owner].rect.contains(at);
                    self.send(fonts, owner, if on_owner { event } else { Event::Leave });
                }
                Some(None)
            }
            Event::Down(at, ..) => {
                let inside = inside(at);
                popup.pressed = None;
                self.set_keyboard(false);
                if inside {
                    return Some(None);
                }
                // 外を押したら閉じる。押した先へはそのまま届く
                self.close_menu(fonts, Closed::Outside(at));
                None
            }
            Event::Up(at, Mouse::Left) => {
                // メニューが押した場所に重なって開いたとき、その押下を離しただけでは選ばない
                let index = if popup.still(look, at) { None } else { popup.item_at(look, at) };
                (self.capture, self.double) = (None, false);
                Some(index.and_then(|index| pick(self, index)))
            }
            Event::Key(key, _) => {
                let hot = popup.hot;
                let step = |popup: &mut Popup, from, step| popup.set_hot(popup.step(from, step));
                let mut result = None;
                match key {
                    Key::Down => step(popup, hot, 1),
                    Key::Up => step(popup, hot, -1),
                    Key::Home => step(popup, None, 1),
                    Key::End => step(popup, None, -1),
                    Key::Enter | Key::Char(' ') => result = hot.and_then(|hot| pick(self, hot)),
                    Key::Escape => _ = self.close_menu(fonts, Closed::Escape),
                    Key::Alt | Key::F(10) => _ = self.close_menu(fonts, Closed::Other),
                    Key::Left | Key::Right if driven => _ = self.send(fonts, owner, event),
                    _ => {}
                }
                self.set_keyboard(true);
                Some(result)
            }
            Event::Blur => {
                self.close_menu(fonts, Closed::Other);
                None
            }
            Event::Up(..) | Event::Wheel(..) | Event::Double(_) | Event::KeyUp(_) => Some(None),
            Event::Leave | Event::Focus | Event::Tick(_) => None,
        }
    }

    fn radio(&self, index: usize) -> Option<&Radio> {
        (&*self.items[index].widget as &dyn Any).downcast_ref()
    }

    fn radio_mut(&mut self, index: usize) -> Option<&mut Radio> {
        (&mut *self.items[index].widget as &mut dyn Any).downcast_mut()
    }

    // point にある部品。重なっていたら、後に置いたほう
    fn at(&self, fonts: &Fonts, point: Point) -> Option<usize> {
        (0..self.items.len()).rev().find(|&index| {
            let item = &self.items[index];
            self.visible(index)
                && item.rect.contains(point)
                && !item.covers.iter().any(|cover| cover.contains(point))
                && item.widget.hit(fonts, self.look, item.rect, point)
        })
    }

    fn send(&mut self, fonts: &Fonts, index: usize, event: Event) -> Reply {
        let item = &mut self.items[index];
        let reply = item.widget.event(fonts, self.look, item.rect, event);
        item.dirty |= reply.redraw;
        reply
    }

    fn set_focus(&mut self, fonts: &Fonts, focus: Option<usize>) {
        if focus == self.focus {
            return;
        }
        if let Some(old) = self.focus {
            self.send(fonts, old, Event::Blur);
        }
        self.focus = focus;
        if let (Some(new), true) = (focus, self.active) {
            self.send(fonts, new, Event::Focus);
        }
    }

    // 出ていて、無効でない
    fn usable(&self, index: usize) -> bool {
        self.visible(index) && !self.items[index].widget.disabled()
    }

    // Tab で止まる所。組になったラジオは、選ばれている1つ（なければ先頭）だけ
    fn stop(&self, index: usize) -> bool {
        let item = &self.items[index];
        if !self.visible(index) || !item.widget.focusable() {
            return false;
        }
        if item.group == 0 {
            return true;
        }
        let members = || (0..self.items.len()).filter(|&i| self.items[i].group == item.group && self.usable(i));
        let chosen = members().find(|&i| self.radio(i).is_some_and(|radio| radio.checked));
        chosen.or(members().next()) == Some(index)
    }

    // from の次（step が -1 なら前）に止まる所
    fn next_stop(&self, from: Option<usize>, step: isize) -> Option<usize> {
        let count = self.items.len() as isize;
        let start = from.map_or(if step > 0 { -1 } else { count }, |from| from as isize);
        (1..=count).map(|n| (start + step * n).rem_euclid(count) as usize).find(|&i| Some(i) != from && self.stop(i))
    }

    // 無効になった部品からフォーカスを移し、Enter で押されるボタンを決め直す
    fn settle(&mut self, fonts: &Fonts) {
        if self.focus.is_some_and(|focus| !self.visible(focus) || !self.items[focus].widget.focusable()) {
            let next = self.next_stop(self.focus, 1);
            self.set_focus(fonts, next);
        }
        // 出なくなった部品は、ポインターの下にも押している最中にもない
        if let Some(old) = self.hover.filter(|&hover| !self.visible(hover)) {
            self.hover = None;
            self.send(fonts, old, Event::Leave);
        }
        self.capture = self.capture.filter(|&capture| self.visible(capture));
        let enabled = |index: &usize| self.usable(*index);
        let button = |index: &usize| (&*self.items[*index].widget as &dyn Any).is::<Button>();
        let target = self.focus.filter(button).or(self.default).filter(enabled);
        for (index, item) in self.items.iter_mut().enumerate() {
            if let Some(button) = (&mut *item.widget as &mut dyn Any).downcast_mut::<Button>() {
                let enter = target == Some(index);
                item.dirty |= core::mem::replace(&mut button.enter, enter) != enter;
            }
        }
    }

    pub(crate) fn set_keyboard(&mut self, keyboard: bool) {
        if core::mem::replace(&mut self.keyboard, keyboard) != keyboard
            && let Some(focus) = self.focus
        {
            self.items[focus].dirty = true;
        }
    }

    // index のラジオを選び、同じ組のほかを外す
    fn choose(&mut self, index: usize) {
        let group = self.items[index].group;
        for other in 0..self.items.len() {
            if (self.items[other].group == group && group != 0 || other == index)
                && let Some(radio) = self.radio_mut(other)
            {
                let checked = other == index;
                let changed = core::mem::replace(&mut radio.checked, checked) != checked;
                self.items[other].dirty |= changed;
            }
        }
    }

    /// 入力を配る。部品で何か起きたら、その部品と起きたことを返す。
    /// Event::Tick を送らなければ、押しっぱなしの繰り返し・ダブルクリック・ツールチップは効かない
    pub fn event(&mut self, fonts: &Fonts, event: Event) -> Option<(Id, Message)> {
        if self.modal.is_some() {
            return self.modal_event(fonts, event);
        }
        self.settle(fonts);
        let result = match self.menu_event(fonts, event) {
            Some(result) => result,
            None => self.dispatch(fonts, event),
        };
        if let Some((Id(index), Message::Change)) = result
            && self.radio(index).is_some()
        {
            self.choose(index);
        }
        self.sync_menu(fonts, event);
        self.settle(fonts);
        self.sync_tip(fonts, event);
        result
    }

    fn dispatch(&mut self, fonts: &Fonts, event: Event) -> Option<(Id, Message)> {
        let reply = |index: usize, reply: Reply| reply.message.map(|message| (Id(index), message));
        match event {
            Event::Move(at) => {
                let target = self.capture.or(self.at(fonts, at));
                if self.hover != target {
                    if let Some(old) = self.hover {
                        self.send(fonts, old, Event::Leave);
                    }
                    self.hover = target;
                }
                let target = target?;
                reply(target, self.send(fonts, target, event))
            }
            Event::Leave => {
                let old = self.hover.take()?;
                reply(old, self.send(fonts, old, event))
            }
            Event::Down(at, button, _) => {
                self.set_keyboard(false);
                let target = self.at(fonts, at).filter(|&index| !self.items[index].widget.disabled());
                self.release_keys(fonts, target);
                let target = target?;
                if self.items[target].widget.focusable() {
                    self.set_focus(fonts, Some(target));
                }
                if button == Mouse::Left {
                    self.capture = Some(target);
                    let slop = self.look.px(4);
                    self.double = self.now.zip(self.last_down).is_some_and(|(now, (index, from, time))| {
                        index == target
                            && now.wrapping_sub(time) <= 500
                            && (from.x - at.x).abs() <= slop
                            && (from.y - at.y).abs() <= slop
                    });
                    self.last_down = self.now.filter(|_| !self.double).map(|now| (target, at, now));
                }
                reply(target, self.send(fonts, target, event))
            }
            Event::Up(at, button) => {
                let captured = if button == Mouse::Left { self.capture.take() } else { None };
                let target = captured.or(self.at(fonts, at))?;
                let mut result = reply(target, self.send(fonts, target, event));
                if captured.is_some()
                    && core::mem::take(&mut self.double)
                    && result.is_none()
                    && self.items[target].rect.contains(at)
                {
                    result = reply(target, self.send(fonts, target, Event::Double(at)));
                }
                // 押したまま別の部品の上へ来ていたら、そちらに乗ったことを伝える
                let over = self.at(fonts, at);
                if over != self.hover {
                    self.dispatch(fonts, Event::Move(at));
                }
                result
            }
            Event::Wheel(at, _) | Event::Double(at) => {
                let target = self.at(fonts, at)?;
                reply(target, self.send(fonts, target, event))
            }
            Event::Key(key, mods) => {
                self.set_keyboard(true);
                // キーを全部受け取る部品（キーで選んでいる最中のメニューバー）があれば、そちらが先
                let grab = (0..self.items.len()).find(|&index| self.items[index].widget.grabs_keys());
                // Ctrl+C・X・V は、字を扱う部品とクリップボードの間でここが受け持つ
                let shortcut = match key {
                    Key::Char(c) if mods.ctrl && !mods.alt => "cxv".find(c.to_ascii_lowercase()),
                    _ => None,
                };
                if let (None, Some(which)) = (grab, shortcut)
                    && self.composing().is_some()
                {
                    return self.edit(fonts, [Edit::Copy, Edit::Cut, Edit::Paste][which].clone());
                }
                if let Some(target) = grab.or(self.focus) {
                    let answer = self.send(fonts, target, event);
                    if answer.used {
                        return reply(target, answer);
                    }
                }
                // Alt と F10 は、フォーカスを受けない部品（メニューバー）にも聞く
                if matches!(key, Key::Alt | Key::F(10)) {
                    for index in 0..self.items.len() {
                        if !self.items[index].widget.focusable() && self.send(fonts, index, event).used {
                            return None;
                        }
                    }
                }
                self.key(fonts, key, mods)
            }
            Event::KeyUp(_) => {
                let focus = self.focus?;
                reply(focus, self.send(fonts, focus, event))
            }
            Event::Focus | Event::Blur => {
                self.active = event == Event::Focus;
                self.release_keys(fonts, self.focus);
                let focus = self.focus?;
                reply(focus, self.send(fonts, focus, event))
            }
            Event::Tick(now) => {
                let dt = self.now.map_or(16, |last| now.wrapping_sub(last).min(150)) as u16;
                self.now = Some(now);
                let mut result = None;
                for index in 0..self.items.len() {
                    let slot = &mut self.items[index];
                    if slot.widget.fade_hover() {
                        let old = slot.hover_level;
                        slot.hover_level = if self.hover == Some(index) && !slot.widget.disabled() {
                            (old + dt * 256 / 100).min(256)
                        } else {
                            old.saturating_sub(dt * 256 / 150)
                        };
                        slot.dirty |= old != slot.hover_level;
                    }
                    result = result.or(reply(index, self.send(fonts, index, event)));
                }
                result
            }
        }
    }

    // キーを全部受け取っている部品に、やめさせる（keep は除く）
    fn release_keys(&mut self, fonts: &Fonts, keep: Option<usize>) {
        for index in 0..self.items.len() {
            if Some(index) != keep && self.items[index].widget.grabs_keys() {
                self.send(fonts, index, Event::Blur);
            }
        }
    }

    // フォーカスのある部品が使わなかったキー
    fn key(&mut self, fonts: &Fonts, key: Key, mods: Mods) -> Option<(Id, Message)> {
        let press = |panel: &mut Panel, index: Option<usize>| {
            let index = index.filter(|&index| panel.usable(index))?;
            let reply = panel.send(fonts, index, Event::Key(Key::Enter, Mods::default()));
            reply.message.map(|message| (Id(index), message))
        };
        match key {
            Key::Tab => {
                let next = self.next_stop(self.focus, if mods.shift { -1 } else { 1 });
                if next.is_some() {
                    self.set_focus(fonts, next);
                }
                None
            }
            Key::Enter => press(self, self.default),
            Key::Escape => press(self, self.cancel),
            Key::Left | Key::Up | Key::Right | Key::Down => {
                // 組になったラジオの中は、矢印で動いて選ぶ
                let focus = self.focus?;
                let group = self.items[focus].group;
                if group == 0 {
                    return None;
                }
                let members: Vec<usize> =
                    (0..self.items.len()).filter(|&i| self.items[i].group == group && self.usable(i)).collect();
                let at = members.iter().position(|&i| i == focus)?;
                let step = if matches!(key, Key::Left | Key::Up) { members.len() - 1 } else { 1 };
                let next = members[(at + step) % members.len()];
                self.set_focus(fonts, Some(next));
                if self.radio(next).is_some_and(|radio| !radio.checked) {
                    self.choose(next);
                    return Some((Id(next), Message::Change));
                }
                None
            }
            _ => None,
        }
    }

    /// 変わった部品を描き直し、描いた範囲を返す。all なら全部描く
    pub fn paint(&mut self, canvas: &mut Canvas, all: bool) -> Rect {
        self.paint_over(canvas, all, None)
    }

    /// paint と同じ。部品の下を面の色で塗る代わりに、under（画素と範囲を受け取る）に描かせる。ほかの絵の上に部品を重ねるのに使う
    pub fn paint_over(&mut self, canvas: &mut Canvas, all: bool, mut under: Option<&mut dyn FnMut(&mut [u32], Rect)>) -> Rect {
        self.settle(canvas.fonts);
        let touched = core::mem::take(&mut self.touched);
        canvas.keyboard = self.keyboard && self.modal.is_none();
        canvas.accent = [crate::skin::ACCENT, 0x128365, 0x7841b4, 0x686b70][(self.appearance >> 4 & 3) as usize];
        canvas.flat = self.appearance & 64 != 0;
        let look = canvas.look;
        let margin = 2 * look.line(); // フォーカスの枠が出る分
        let overlaps = |a: Rect, b: Rect| a.intersect(b).w > 0 && a.intersect(b).h > 0;
        // 描く先の大きさが変わったら、メニューを収め直す
        if core::mem::replace(&mut self.bounds, canvas.bounds()) != self.bounds {
            if let Some(popup) = &mut self.popup {
                self.damage = self.damage.union(popup.rect);
                popup.measure(canvas.fonts, look, self.bounds);
            }
            if let Some(modal) = &mut self.modal {
                self.damage = self.damage.union(modal.dialog.rect());
                modal.dialog.place(self.bounds);
            }
            if let Some(owner) = self.tip.as_ref().map(|tip| tip.owner) {
                self.hide_tip();
                self.tip = Some(Tip { owner, rect: self.place_tip(canvas.fonts, owner), dirty: true });
            }
        }
        // 描き直す部品を決める。描き直す部品に重なる、後に置いた部品も描き直す
        let areas: Vec<Rect> = self.items.iter().map(|item| item.rect.inset(-margin)).collect();
        let visible: Vec<bool> = (0..self.items.len()).map(|index| self.visible(index)).collect();
        let choose = |panel: &Panel, damage: Rect| {
            let mut paint: Vec<bool> = Vec::with_capacity(areas.len());
            for (index, item) in panel.items.iter().enumerate() {
                let under = (0..index).any(|below| paint[below] && overlaps(areas[below], areas[index]));
                paint.push(visible[index] && (all || item.dirty || under || overlaps(areas[index], damage) || overlaps(areas[index], touched)));
            }
            paint
        };
        let mut paint = choose(self, self.damage);
        // メニューを描き直すなら、その下から描き直す（丸い角を重ね塗りすると濃くなる）
        let repaint = self.popup.as_mut().is_some_and(|popup| {
            let under = (0..areas.len()).any(|index| paint[index] && overlaps(areas[index], popup.rect));
            core::mem::take(&mut popup.dirty) || all || under || overlaps(self.damage, popup.rect) || overlaps(touched, popup.rect)
        });
        if let (true, Some(popup)) = (repaint, &self.popup) {
            self.damage = self.damage.union(popup.rect);
            paint = choose(self, self.damage);
        }
        // ダイアログも同じ。枠ごと描き直すなら、その下から描き直す
        let damage = self.damage;
        let fresh = self.modal.as_mut().is_some_and(|modal| {
            let rect = modal.dialog.rect();
            let under = (0..areas.len()).any(|index| paint[index] && overlaps(areas[index], rect));
            modal.dialog.stale() || all || under || overlaps(damage, rect) || overlaps(touched, rect)
        });
        if let (true, Some(modal)) = (fresh, &self.modal) {
            self.damage = self.damage.union(modal.dialog.rect());
            paint = choose(self, self.damage);
        }
        // 閉じたメニューの下を描き直す
        let damage = core::mem::take(&mut self.damage);
        let mut painted = damage;
        // ツールチップは、下を描き直したら上に描き直す
        let tip = self.tip.as_mut().and_then(|tip| {
            let under = (0..areas.len()).any(|index| paint[index] && overlaps(areas[index], tip.rect));
            let dirty = core::mem::take(&mut tip.dirty);
            (dirty || all || under || overlaps(damage, tip.rect) || overlaps(touched, tip.rect)).then_some((tip.owner, tip.rect))
        });
        let bounds = canvas.bounds();
        let mut clear = |canvas: &mut Canvas, rect: Rect, face: u32| match under.as_mut() {
            Some(under) => {
                let rect = rect.intersect(bounds);
                if rect.w > 0 && rect.h > 0 {
                    under(canvas.pixels(), rect);
                }
            }
            None => canvas.fill(rect, face),
        };
        clear(canvas, damage, self.face);
        for (index, item) in self.items.iter_mut().enumerate() {
            item.dirty = false;
            if paint[index] {
                // ページの上の部品は、ページの色の上に描く。重なっているものの所は描かない
                let face = if item.page.is_some() { crate::skin::PAGE } else { self.face };
                for piece in uncovered(areas[index], &item.covers) {
                    let clip = canvas.clip(piece);
                    clear(canvas, piece, face);
                    canvas.hover = self.now.filter(|_| item.widget.fade_hover()).map(|_| item.hover_level as u32);
                    item.widget.paint(canvas, item.rect);
                    canvas.hover = None;
                    canvas.set_clip(clip);
                }
                painted = painted.union(areas[index]);
            }
        }
        // メニューは部品の上に重ねる
        if let (true, Some(popup)) = (repaint, &self.popup) {
            popup.paint(canvas);
        }
        if let Some((owner, rect)) = tip {
            let (line, pad) = (look.line(), look.line() + look.px(6));
            canvas.fill(rect, crate::skin::MENU_LINE);
            canvas.fill(rect.inset(line), crate::skin::CONTENT);
            let area = Rect { x: rect.x + pad, w: rect.w - 2 * pad, ..rect };
            canvas.text(area, crate::Align::Left, crate::skin::INK, &self.items[owner].tip);
            painted = painted.union(rect);
        }
        if let Some(modal) = &mut self.modal {
            painted = painted.union(modal.dialog.paint(canvas, fresh));
        }
        painted
    }
}

// rect から covers を除いた残り（重ならない長方形に分ける）
fn uncovered(rect: Rect, covers: &[Rect]) -> Vec<Rect> {
    let mut pieces = alloc::vec![rect];
    for cover in covers {
        let mut rest = Vec::new();
        for piece in pieces {
            let cut = piece.intersect(*cover);
            if cut.w <= 0 || cut.h <= 0 {
                rest.push(piece);
                continue;
            }
            let (right, bottom) = (piece.x + piece.w, piece.y + piece.h);
            let (cut_right, cut_bottom) = (cut.x + cut.w, cut.y + cut.h);
            let parts = [
                Rect::new(piece.x, piece.y, piece.w, cut.y - piece.y),
                Rect::new(piece.x, cut_bottom, piece.w, bottom - cut_bottom),
                Rect::new(piece.x, cut.y, cut.x - piece.x, cut.h),
                Rect::new(cut_right, cut.y, right - cut_right, cut.h),
            ];
            rest.extend(parts.into_iter().filter(|part| part.w > 0 && part.h > 0));
        }
        pieces = rest;
    }
    pieces
}
