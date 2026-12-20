// アプリを右クリックしたときに出すメニュー（スタートメニューのアプリと、バーのボタン）。
// 項目は「固定する」か「固定を外す」だけ。スタートメニューの中なら、スタートメニューの重ねる表示に描く

use crate::{desktop::{self, round}, font, graphics::{self, color, Rect}, keyboard::{self, Key}, language, start_menu};

const ITEM: usize = 22;
const PADDING: usize = 3;
const MIN_WIDTH: usize = 120;
const LINE: u32 = 0x143A75;
const WHITE: u32 = 0xFFFFFF;
const SELECTED: u32 = 0x2460B9;
const SELECTED_DOWN: u32 = 0x1B4C96;

#[derive(Clone, Copy)]
struct Menu {
    app: usize,
    area: Rect,
    in_start: bool,
    hot: bool,
    down: bool,
}

static mut MENU: Option<Menu> = None;

fn menu() -> Option<Menu> {
    unsafe { MENU }
}

pub fn is_open() -> bool {
    menu().is_some()
}

pub fn in_start() -> bool {
    menu().is_some_and(|m| m.in_start)
}

fn label(app: usize) -> &'static [u8] {
    if start_menu::pinned().contains(&app) {
        language::text(b"Unpin", "固定を外す".as_bytes())
    } else {
        language::text(b"Pin", "固定する".as_bytes())
    }
}

fn enabled(app: usize) -> bool {
    start_menu::pinned().contains(&app) || !start_menu::pin_full()
}

// (x, y) を左上にして開く。within からはみ出すなら、左や上へずらす
pub fn open(app: usize, x: usize, y: usize, within: Rect, in_start: bool) {
    close();
    let text = label(app);
    let w = (font::fit(text, text.len(), usize::MAX, true).1 + 2 * (1 + PADDING + 8)).max(MIN_WIDTH);
    let h = ITEM + 2 * (1 + PADDING);
    let x = x.min(within.right().saturating_sub(w)).max(within.x);
    let y = y.min(within.bottom().saturating_sub(h)).max(within.y);
    unsafe { MENU = Some(Menu { app, area: Rect::new(x, y, w, h), in_start, hot: false, down: false }) };
    if !in_start {
        keyboard::clear(); // ここからのキーは、ホームのタスクが読む
    }
    show();
}

// 描き直さずに忘れる（下の表示ごと消えたとき）
pub fn forget() {
    unsafe { MENU = None };
}

pub fn close() {
    let Some(m) = menu() else { return };
    forget();
    if m.in_start {
        if start_menu::is_open() {
            start_menu::redraw();
        }
    } else {
        graphics::hide_overlay();
        keyboard::clear(); // 前にいるアプリに、今のキーの状態を渡す
    }
}

fn show() {
    let Some(m) = menu() else { return };
    if m.in_start {
        start_menu::show(|| {}); // スタートメニューが、いちばん上にこのメニューを描く
    } else {
        graphics::show_overlay(m.area.x, m.area.y, m.area.w, m.area.h, draw);
    }
}

fn item(m: Menu) -> Rect {
    desktop::inset(m.area, 1 + PADDING)
}

pub fn draw() {
    let Some(m) = menu() else { return };
    round(m.area, 3, LINE, true, true);
    round(desktop::inset(m.area, 1), 2, WHITE, true, true);
    let item = item(m);
    let on = enabled(m.app);
    let pressed = m.hot && m.down;
    if m.hot && on {
        round(item, 3, if pressed { SELECTED_DOWN } else { SELECTED }, true, true);
    }
    let ink = if !on { color::GRAY } else if m.hot { color::WHITE } else { color::BLACK };
    let y = (item.y + item.h / 2).saturating_sub(9) + pressed as usize;
    font::draw_small_text(item.x + 8, y, label(m.app), ink);
}

fn set(hot: bool, down: bool) {
    let Some(m) = menu() else { return };
    if (m.hot, m.down) == (hot, down) {
        return;
    }
    unsafe { MENU = Some(Menu { hot, down, ..m }) };
    show();
}

fn fire() {
    let Some(m) = menu() else { return };
    close();
    if enabled(m.app) {
        start_menu::toggle_pin(m.app);
    }
}

// ポインター。開いている間は、ほかのものに渡さない。メニューが使ったら true
pub fn pointer(x: usize, y: usize, pressed: bool, held: bool, menu_pressed: bool) -> bool {
    let Some(m) = menu() else { return false };
    let over = item(m).contains(x, y);
    if (pressed || menu_pressed) && !m.area.contains(x, y) {
        close();
        return !menu_pressed; // 右で押したなら、押した所のメニューを開けるように渡す
    }
    if pressed {
        set(over, over);
    } else if m.down {
        set(over, held);
        if !held && over {
            fire();
        }
    } else {
        set(over, false);
    }
    true
}

pub fn key(key: Key) {
    match key {
        Key::Escape => close(),
        Key::Enter if menu().is_some_and(|m| m.hot) => fire(),
        Key::Up | Key::Down => set(true, false),
        _ => {}
    }
}
