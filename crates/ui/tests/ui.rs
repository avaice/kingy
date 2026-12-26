// build/fonts（./dev.sh build で焼く）がなければ飛ばす
mod common;

use font::Fonts;
use ui::{
    Align, Button, Canvas, Checkbox, Choice, Column, Dialog, Edit, Event, Icon, Id, Item, Key, List, Look, MenuBar,
    Message, Mods, Mouse, Node, Panel, Point, Progress, Radio, Rect, Row, Scrollbar, Select, Slider, StatusBar, Tabs,
    TextArea, TextField, ToolButton, Tree, Widget, skin,
};

const NONE: Mods = Mods { shift: false, ctrl: false, alt: false };
const SHIFT: Mods = Mods { shift: true, ctrl: false, alt: false };
const CTRL: Mods = Mods { shift: false, ctrl: true, alt: false };

fn at(x: i32, y: i32) -> Point {
    Point { x, y }
}

fn down(x: i32, y: i32) -> Event {
    Event::Down(at(x, y), Mouse::Left, NONE)
}

fn up(x: i32, y: i32) -> Event {
    Event::Up(at(x, y), Mouse::Left)
}

fn key(key: Key) -> Event {
    Event::Key(key, NONE)
}

struct Screen {
    fonts: Fonts,
    look: Look,
    pixels: Vec<u32>,
}

const WIDTH: usize = 400;
const HEIGHT: usize = 300;

impl Screen {
    fn new(scale: i32) -> Option<Screen> {
        let mut fonts = Fonts::new();
        let look = common::look(&mut fonts, scale)?;
        Some(Screen { fonts, look, pixels: vec![skin::FACE; WIDTH * HEIGHT] })
    }

    fn paint(&mut self, panel: &mut Panel, all: bool) -> Rect {
        let mut canvas = Canvas::new(&mut self.pixels, WIDTH, HEIGHT, &mut self.fonts, self.look);
        panel.paint(&mut canvas, all)
    }

    fn pixel(&self, x: i32, y: i32) -> u32 {
        self.pixels[y as usize * WIDTH + x as usize]
    }
}

// OK（既定）、キャンセル、無効なボタン、チェック、ラジオ3つ、スライダー
struct Form {
    panel: Panel,
    ok: Id,
    cancel: Id,
    off: Id,
    check: Id,
    radios: [Id; 3],
    slider: Id,
}

fn form(screen: &Screen) -> Form {
    let look = screen.look;
    let mut panel = Panel::new(look, skin::FACE);
    let ok = panel.add(Rect::new(10, 10, 72, 22), Button::new("OK"));
    let cancel = panel.add(Rect::new(90, 10, 72, 22), Button::new("キャンセル"));
    let mut button = Button::new("無効");
    button.disabled = true;
    let off = panel.add(Rect::new(170, 10, 72, 22), button);
    let check = panel.add(Rect::new(10, 40, 100, 20), Checkbox::new("起動音", false));
    let radios = [0, 1, 2].map(|i| panel.add(Rect::new(10 + 70 * i, 70, 60, 20), Radio::new("100%", i == 0)));
    let slider = panel.add(Rect::new(10, 100, 140, 22), Slider::new(0, 10, 6));
    panel.set_default(ok);
    panel.set_cancel(cancel);
    panel.group(&radios);
    Form { panel, ok, cancel, off, check, radios, slider }
}

#[test]
fn button_runs_on_release_and_cancels_outside() {
    let Some(screen) = Screen::new(100) else { return };
    let Form { mut panel, cancel, .. } = form(&screen);
    assert_eq!(panel.event(&screen.fonts, down(100, 20)), None);
    assert_eq!(panel.event(&screen.fonts, up(100, 20)), Some((cancel, Message::Click)));
    // 押したまま外へ出て離すと取り消し。戻ってから離せば実行
    panel.event(&screen.fonts, down(100, 20));
    panel.event(&screen.fonts, Event::Move(at(100, 60)));
    assert_eq!(panel.event(&screen.fonts, up(100, 60)), None);
    panel.event(&screen.fonts, down(100, 20));
    panel.event(&screen.fonts, Event::Move(at(100, 60)));
    panel.event(&screen.fonts, Event::Move(at(100, 20)));
    assert_eq!(panel.event(&screen.fonts, up(100, 20)), Some((cancel, Message::Click)));
}

#[test]
fn space_presses_on_key_up() {
    let Some(screen) = Screen::new(100) else { return };
    let Form { mut panel, cancel, check, .. } = form(&screen);
    panel.focus(&screen.fonts, cancel);
    assert_eq!(panel.event(&screen.fonts, key(Key::Char(' '))), None);
    assert_eq!(panel.event(&screen.fonts, Event::KeyUp(Key::Char(' '))), Some((cancel, Message::Click)));
    panel.focus(&screen.fonts, check);
    panel.event(&screen.fonts, key(Key::Char(' ')));
    assert_eq!(panel.event(&screen.fonts, Event::KeyUp(Key::Char(' '))), Some((check, Message::Change)));
    assert!(panel.get::<Checkbox>(check).unwrap().checked);
}

#[test]
fn tab_skips_disabled_and_stops_once_per_radio_group() {
    let Some(screen) = Screen::new(100) else { return };
    let Form { mut panel, ok, cancel, check, radios, slider, .. } = form(&screen);
    let mut order = Vec::new();
    for _ in 0..6 {
        panel.event(&screen.fonts, key(Key::Tab));
        order.push(panel.focused().unwrap());
    }
    assert_eq!(order, [ok, cancel, check, radios[0], slider, ok]);
    panel.event(&screen.fonts, Event::Key(Key::Tab, SHIFT));
    assert_eq!(panel.focused(), Some(slider));
}

#[test]
fn enter_and_escape() {
    let Some(screen) = Screen::new(100) else { return };
    let Form { mut panel, ok, cancel, check, .. } = form(&screen);
    // フォーカスがボタン以外にあれば既定のボタン、ボタンにあればそのボタン
    panel.focus(&screen.fonts, check);
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((ok, Message::Click)));
    panel.focus(&screen.fonts, cancel);
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((cancel, Message::Click)));
    panel.focus(&screen.fonts, check);
    assert_eq!(panel.event(&screen.fonts, key(Key::Escape)), Some((cancel, Message::Click)));
    // 既定のボタンが無効なら Enter は何もしない
    panel.get_mut::<Button>(ok).unwrap().disabled = true;
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), None);
}

#[test]
fn radios_choose_one() {
    let Some(screen) = Screen::new(100) else { return };
    let Form { mut panel, radios, slider, .. } = form(&screen);
    let checked = |panel: &Panel| radios.map(|id| panel.get::<Radio>(id).unwrap().checked);
    panel.event(&screen.fonts, down(160, 80));
    assert_eq!(panel.event(&screen.fonts, up(160, 80)), Some((radios[2], Message::Change)));
    assert_eq!(checked(&panel), [false, false, true]);
    // 矢印は組の中を回って選ぶ
    assert_eq!(panel.event(&screen.fonts, key(Key::Right)), Some((radios[0], Message::Change)));
    assert_eq!(panel.event(&screen.fonts, key(Key::Up)), Some((radios[2], Message::Change)));
    assert_eq!(panel.event(&screen.fonts, key(Key::Left)), Some((radios[1], Message::Change)));
    assert_eq!(checked(&panel), [false, true, false]);
    assert_eq!(panel.focused(), Some(radios[1]));
    // Tab は選ばれているラジオに止まる
    panel.event(&screen.fonts, key(Key::Tab));
    assert_eq!(panel.focused(), Some(slider));
    panel.event(&screen.fonts, Event::Key(Key::Tab, SHIFT));
    assert_eq!(panel.focused(), Some(radios[1]));
}

#[test]
fn slider_drags_and_steps() {
    let Some(screen) = Screen::new(100) else { return };
    let Form { mut panel, slider, .. } = form(&screen);
    let value = |panel: &Panel| panel.get::<Slider>(slider).unwrap().value();
    // 幅 140、つまみ 10 なので、値 1 つが 13px
    assert_eq!(panel.event(&screen.fonts, down(10 + 5 + 39, 110)), Some((slider, Message::Change)));
    assert_eq!(value(&panel), 3);
    assert_eq!(panel.event(&screen.fonts, Event::Move(at(500, 400))), Some((slider, Message::Change)));
    assert_eq!(value(&panel), 10);
    assert_eq!(panel.event(&screen.fonts, Event::Move(at(-50, 110))), Some((slider, Message::Change)));
    assert_eq!(value(&panel), 0);
    assert_eq!(panel.event(&screen.fonts, up(-50, 110)), None);
    assert_eq!(panel.event(&screen.fonts, Event::Move(at(100, 110))), None);
    assert_eq!(panel.event(&screen.fonts, key(Key::Left)), None);
    assert_eq!(panel.event(&screen.fonts, key(Key::PageUp)), Some((slider, Message::Change)));
    assert_eq!(panel.event(&screen.fonts, key(Key::Right)), Some((slider, Message::Change)));
    assert_eq!(value(&panel), 4);
    assert_eq!(panel.event(&screen.fonts, key(Key::End)), Some((slider, Message::Change)));
    assert_eq!(value(&panel), 10);
}

#[test]
fn disabled_takes_no_input_and_loses_focus() {
    let Some(screen) = Screen::new(100) else { return };
    let Form { mut panel, cancel, off, check, .. } = form(&screen);
    panel.event(&screen.fonts, down(200, 20));
    assert_eq!(panel.event(&screen.fonts, up(200, 20)), None);
    assert_eq!(panel.focused(), None);
    assert!(panel.get::<Button>(off).unwrap().disabled);
    panel.focus(&screen.fonts, cancel);
    panel.get_mut::<Button>(cancel).unwrap().disabled = true;
    panel.event(&screen.fonts, Event::Move(at(0, 0)));
    assert_eq!(panel.focused(), Some(check));
}

#[test]
fn blue_frame_follows_the_button_enter_will_press() {
    let Some(mut screen) = Screen::new(100) else { return };
    let Form { mut panel, cancel, check, .. } = form(&screen);
    screen.paint(&mut panel, true);
    // 枠の上辺と、その1つ内側（青い枠は2本ぶん）
    let frame = |screen: &Screen, x: i32| (screen.pixel(x, 10), screen.pixel(x, 11));
    assert_eq!(frame(&screen, 46), (skin::ACCENT, skin::ACCENT));
    assert_eq!(frame(&screen, 126), (skin::LINE, skin::BUTTON_TOP));
    assert_eq!(frame(&screen, 206), (skin::BUTTON_OFF_LINE, skin::BUTTON_TOP));
    panel.focus(&screen.fonts, cancel);
    screen.paint(&mut panel, false);
    assert_eq!(frame(&screen, 46), (skin::LINE, skin::BUTTON_TOP));
    assert_eq!(frame(&screen, 126), (skin::ACCENT, skin::ACCENT));
    panel.focus(&screen.fonts, check);
    screen.paint(&mut panel, false);
    assert_eq!(frame(&screen, 46), (skin::ACCENT, skin::ACCENT));
}

#[test]
fn focus_frame_shows_only_while_using_the_keyboard() {
    let Some(mut screen) = Screen::new(100) else { return };
    let Form { mut panel, .. } = form(&screen);
    screen.paint(&mut panel, true);
    panel.event(&screen.fonts, key(Key::Tab));
    panel.event(&screen.fonts, key(Key::Tab));
    screen.paint(&mut panel, false);
    assert_eq!(screen.pixel(93, 13), skin::INK); // キャンセルの枠から 3px 内側
    panel.event(&screen.fonts, down(300, 200));
    screen.paint(&mut panel, false);
    assert_eq!(screen.pixel(93, 13), skin::BUTTON);
}

#[test]
fn paints_only_what_changed() {
    let Some(mut screen) = Screen::new(100) else { return };
    let Form { mut panel, .. } = form(&screen);
    screen.paint(&mut panel, true);
    assert_eq!(screen.paint(&mut panel, false), Rect::default());
    panel.event(&screen.fonts, Event::Move(at(20, 50)));
    assert_eq!(screen.paint(&mut panel, false), Rect::new(8, 38, 104, 24));
    panel.event(&screen.fonts, Event::Move(at(21, 50)));
    assert_eq!(screen.paint(&mut panel, false), Rect::default());
    // 何も置いていない所は塗らない
    assert_eq!(screen.pixel(300, 200), skin::FACE);
}

#[test]
fn sizes_follow_the_scale() {
    let Some(screen) = Screen::new(200) else { return };
    let button = Button::new("OK");
    assert_eq!(button.size(&screen.fonts, screen.look), ui::Size { w: 144, h: 44 });
    let Some(screen) = Screen::new(100) else { return };
    assert_eq!(button.size(&screen.fonts, screen.look), ui::Size { w: 72, h: 22 });
    assert_eq!(Slider::new(0, 10, 0).size(&screen.fonts, screen.look), ui::Size { w: 140, h: 22 });
}

#[test]
fn clip_and_round_corners() {
    let Some(mut screen) = Screen::new(100) else { return };
    let mut canvas = Canvas::new(&mut screen.pixels, WIDTH, HEIGHT, &mut screen.fonts, screen.look);
    canvas.set_clip(Rect::new(20, 20, 10, 10));
    canvas.round(Rect::new(0, 0, 100, 100), 3, 0xff0000);
    canvas.set_clip(Rect::new(0, 0, WIDTH as i32, HEIGHT as i32));
    canvas.round(Rect::new(200, 100, 14, 14), 7, 0x000000);
    assert_eq!(screen.pixel(19, 25), skin::FACE);
    assert_eq!(screen.pixel(20, 20), 0xff0000);
    assert_eq!(screen.pixel(30, 25), skin::FACE);
    // 円：四隅は塗らず、中心は塗り、左右・上下で対称
    assert_eq!(screen.pixel(200, 100), skin::FACE);
    assert_eq!(screen.pixel(207, 107), 0x000000);
    for i in 0..14 {
        for j in 0..14 {
            assert_eq!(screen.pixel(200 + i, 100 + j), screen.pixel(213 - i, 100 + j));
            assert_eq!(screen.pixel(200 + i, 100 + j), screen.pixel(200 + i, 113 - j));
        }
    }
}

// 100 行のうち 10 行が見えるスクロールバー。溝は 168px、つまみは 16px、動く幅は 152px
fn scrollbar(screen: &Screen) -> (Panel, Id) {
    let look = screen.look;
    let mut panel = Panel::new(look, skin::FACE);
    let mut bar = Scrollbar::new();
    (bar.total, bar.page) = (100, 10);
    let id = panel.add(Rect::new(300, 10, 16, 200), bar);
    panel.event(&screen.fonts, Event::Tick(0));
    (panel, id)
}

#[test]
fn scrollbar_arrow_repeats_while_held() {
    let Some(screen) = Screen::new(100) else { return };
    let (mut panel, id) = scrollbar(&screen);
    let top = |panel: &Panel| panel.get::<Scrollbar>(id).unwrap().top();
    assert_eq!(panel.event(&screen.fonts, down(305, 205)), Some((id, Message::Change)));
    assert_eq!(panel.event(&screen.fonts, Event::Tick(399)), None);
    assert_eq!(panel.event(&screen.fonts, Event::Tick(400)), Some((id, Message::Change)));
    assert_eq!(panel.event(&screen.fonts, Event::Tick(449)), None);
    assert_eq!(panel.event(&screen.fonts, Event::Tick(450)), Some((id, Message::Change)));
    assert_eq!(top(&panel), 3);
    // 押したまま外へ出ている間は止まり、戻ると続く
    panel.event(&screen.fonts, Event::Move(at(250, 205)));
    assert_eq!(panel.event(&screen.fonts, Event::Tick(600)), None);
    panel.event(&screen.fonts, Event::Move(at(305, 205)));
    assert_eq!(panel.event(&screen.fonts, Event::Tick(650)), Some((id, Message::Change)));
    panel.event(&screen.fonts, up(305, 205));
    assert_eq!(panel.event(&screen.fonts, Event::Tick(900)), None);
    assert_eq!(top(&panel), 4);
    assert_eq!(panel.focused(), None);
}

#[test]
fn scrollbar_track_pages_until_the_thumb_arrives() {
    let Some(screen) = Screen::new(100) else { return };
    let (mut panel, id) = scrollbar(&screen);
    let top = |panel: &Panel| panel.get::<Scrollbar>(id).unwrap().top();
    // 溝の中ほど（先頭が 45 のときのつまみの位置）を押す。1ページは 9 行
    panel.event(&screen.fonts, down(305, 26 + 76 + 8));
    assert_eq!(top(&panel), 9);
    for tick in 0..20 {
        panel.event(&screen.fonts, Event::Tick(400 + 50 * tick));
    }
    assert_eq!(top(&panel), 45);
    panel.event(&screen.fonts, up(305, 110));
}

#[test]
fn scrollbar_thumb_drags_and_wheel_scrolls() {
    let Some(screen) = Screen::new(100) else { return };
    let (mut panel, id) = scrollbar(&screen);
    let top = |panel: &Panel| panel.get::<Scrollbar>(id).unwrap().top();
    panel.event(&screen.fonts, down(305, 30));
    assert_eq!(panel.event(&screen.fonts, Event::Move(at(400, 30 + 76))), Some((id, Message::Change)));
    assert_eq!(top(&panel), 45);
    panel.event(&screen.fonts, Event::Move(at(400, 900)));
    assert_eq!(top(&panel), 90);
    panel.event(&screen.fonts, Event::Move(at(400, -900)));
    assert_eq!(top(&panel), 0);
    panel.event(&screen.fonts, up(400, -900));
    assert_eq!(panel.event(&screen.fonts, Event::Wheel(at(305, 100), 1)), Some((id, Message::Change)));
    assert_eq!(top(&panel), 3);
    assert_eq!(panel.event(&screen.fonts, Event::Wheel(at(305, 100), -5)), Some((id, Message::Change)));
    assert_eq!(top(&panel), 0);
    // 全部見えているときは動かない
    panel.get_mut::<Scrollbar>(id).unwrap().total = 10;
    assert_eq!(panel.event(&screen.fonts, down(305, 205)), None);
    assert_eq!(top(&panel), 0);
}

const NAMES: [&str; 12] =
    ["apple", "banana", "blueberry", "cherry", "date", "fig", "grape", "kiwi", "lemon", "mango", "melon", "peach"];

// 見出しつきで 5 行見える一覧と、既定のボタン。行 i の中は y = 32 + 20 * (i - 先頭) から
fn list(screen: &Screen) -> (Panel, Id, Id) {
    let look = screen.look;
    let mut panel = Panel::new(look, skin::FACE);
    let columns = vec![
        Column::new("名前", 0, Align::Left),
        Column::new("サイズ", 64, Align::Right),
        Column::new("更新日時", 112, Align::Left),
    ];
    let mut list = List::new(columns);
    list.rows = NAMES.iter().map(|name| Row::new(&[name, "1 KB", "2026/12/11"])).collect();
    let id = panel.add(Rect::new(10, 10, 380, 123), list);
    let ok = panel.add(Rect::new(10, 150, 72, 22), Button::new("OK"));
    panel.set_default(ok);
    panel.event(&screen.fonts, Event::Tick(0));
    (panel, id, ok)
}

fn row(index: i32) -> i32 {
    32 + 20 * index + 10
}

fn chosen(panel: &Panel, id: Id) -> Vec<usize> {
    panel.get::<List>(id).unwrap().selected().collect()
}

#[test]
fn list_selects_with_click_shift_and_ctrl() {
    let Some(screen) = Screen::new(100) else { return };
    let (mut panel, id, _) = list(&screen);
    assert_eq!(panel.event(&screen.fonts, down(50, row(2))), Some((id, Message::Select)));
    panel.event(&screen.fonts, up(50, row(2)));
    assert_eq!(chosen(&panel, id), [2]);
    assert_eq!(panel.focused(), Some(id));
    panel.event(&screen.fonts, Event::Down(at(50, row(4)), Mouse::Left, SHIFT));
    assert_eq!(chosen(&panel, id), [2, 3, 4]);
    panel.event(&screen.fonts, Event::Down(at(50, row(3)), Mouse::Left, CTRL));
    assert_eq!(chosen(&panel, id), [2, 4]);
    panel.event(&screen.fonts, Event::Down(at(50, row(0)), Mouse::Left, SHIFT));
    assert_eq!(chosen(&panel, id), [0, 1, 2, 3]);
    // 同じ行をもう一度押しても、選択は変わらない
    panel.event(&screen.fonts, down(50, row(1)));
    assert_eq!(panel.event(&screen.fonts, down(50, row(1))), None);
    // 行のない所を押すと、選択が消える
    panel.get_mut::<List>(id).unwrap().rows.truncate(2);
    assert_eq!(panel.event(&screen.fonts, down(50, row(3))), Some((id, Message::Select)));
    assert_eq!(chosen(&panel, id), []);
}

#[test]
fn list_moves_with_keys() {
    let Some(screen) = Screen::new(100) else { return };
    let (mut panel, id, ok) = list(&screen);
    let top = |panel: &Panel| panel.get::<List>(id).unwrap().top();
    panel.focus(&screen.fonts, id);
    // 何も選んでいなければ Enter は既定のボタン。最初の矢印はカーソルの行を選ぶだけ
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((ok, Message::Click)));
    assert_eq!(panel.event(&screen.fonts, key(Key::Down)), Some((id, Message::Select)));
    assert_eq!(chosen(&panel, id), [0]);
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((id, Message::Open)));
    panel.event(&screen.fonts, key(Key::Down));
    panel.event(&screen.fonts, Event::Key(Key::Down, SHIFT));
    panel.event(&screen.fonts, Event::Key(Key::Down, SHIFT));
    assert_eq!(chosen(&panel, id), [1, 2, 3]);
    panel.event(&screen.fonts, Event::Key(Key::Up, SHIFT));
    assert_eq!(chosen(&panel, id), [1, 2]);
    // 1ページは、見えている 5 行より 1 行少ない
    panel.event(&screen.fonts, key(Key::PageDown));
    assert_eq!((chosen(&panel, id), top(&panel)), (vec![6], 2));
    panel.event(&screen.fonts, key(Key::End));
    assert_eq!((chosen(&panel, id), top(&panel)), (vec![11], 7));
    assert_eq!(panel.event(&screen.fonts, key(Key::End)), None);
    panel.event(&screen.fonts, key(Key::Home));
    assert_eq!((chosen(&panel, id), top(&panel)), (vec![0], 0));
    assert_eq!(panel.event(&screen.fonts, Event::Key(Key::Char('a'), CTRL)), Some((id, Message::Select)));
    assert_eq!(chosen(&panel, id).len(), 12);
    // Tab は一覧の外へ抜ける
    panel.event(&screen.fonts, key(Key::Tab));
    assert_eq!(panel.focused(), Some(ok));
}

#[test]
fn list_jumps_to_typed_name() {
    let Some(screen) = Screen::new(100) else { return };
    let (mut panel, id, _) = list(&screen);
    panel.focus(&screen.fonts, id);
    panel.event(&screen.fonts, key(Key::Char('b')));
    assert_eq!(chosen(&panel, id), [1]);
    // 間が空けば、同じ字で次の行へ
    panel.event(&screen.fonts, Event::Tick(1000));
    panel.event(&screen.fonts, key(Key::Char('B')));
    assert_eq!(chosen(&panel, id), [2]);
    panel.event(&screen.fonts, Event::Tick(2000));
    panel.event(&screen.fonts, key(Key::Char('b')));
    assert_eq!(chosen(&panel, id), [1]);
    // 続けて打てば、1つの語
    panel.event(&screen.fonts, Event::Tick(3000));
    panel.event(&screen.fonts, key(Key::Char('m')));
    panel.event(&screen.fonts, Event::Tick(3200));
    panel.event(&screen.fonts, key(Key::Char('e')));
    assert_eq!(chosen(&panel, id), [10]);
    assert_eq!(panel.get::<List>(id).unwrap().top(), 6);
    assert_eq!(panel.event(&screen.fonts, key(Key::Char('z'))), None);
}

#[test]
fn list_opens_menus_and_sorts() {
    let Some(screen) = Screen::new(100) else { return };
    let (mut panel, id, _) = list(&screen);
    // ダブルクリック。間が空いたり、場所が離れたりしたら数えない
    panel.event(&screen.fonts, down(50, row(1)));
    panel.event(&screen.fonts, up(50, row(1)));
    panel.event(&screen.fonts, Event::Tick(300));
    panel.event(&screen.fonts, down(52, row(1)));
    assert_eq!(panel.event(&screen.fonts, up(52, row(1))), Some((id, Message::Open)));
    panel.event(&screen.fonts, down(52, row(1)));
    assert_eq!(panel.event(&screen.fonts, up(52, row(1))), None);
    panel.event(&screen.fonts, Event::Tick(2000));
    panel.event(&screen.fonts, down(52, row(1)));
    assert_eq!(panel.event(&screen.fonts, up(52, row(1))), None);
    panel.event(&screen.fonts, Event::Tick(2100));
    panel.event(&screen.fonts, down(80, row(1)));
    assert_eq!(panel.event(&screen.fonts, up(80, row(1))), None);
    // 右クリック：選んでいない行ならその行だけを選ぶ。選んである行なら選択はそのまま
    panel.event(&screen.fonts, Event::Down(at(50, row(3)), Mouse::Left, SHIFT));
    assert_eq!(
        panel.event(&screen.fonts, Event::Down(at(60, row(2)), Mouse::Right, NONE)),
        Some((id, Message::Menu(at(60, row(2)))))
    );
    assert_eq!(chosen(&panel, id), [1, 2, 3]);
    assert_eq!(
        panel.event(&screen.fonts, Event::Down(at(60, row(4)), Mouse::Right, NONE)),
        Some((id, Message::Menu(at(60, row(4)))))
    );
    assert_eq!(chosen(&panel, id), [4]);
    // Shift+F10 は、カーソルの行の下
    assert_eq!(
        panel.event(&screen.fonts, Event::Key(Key::F(10), SHIFT)),
        Some((id, Message::Menu(at(11 + 24, 32 + 100))))
    );
    // 見出しは、押して同じ列で離したとき
    panel.event(&screen.fonts, down(300, 20));
    assert_eq!(panel.event(&screen.fonts, up(300, 20)), Some((id, Message::Sort(2))));
    panel.event(&screen.fonts, down(300, 20));
    assert_eq!(panel.event(&screen.fonts, up(100, 20)), None);
    assert_eq!(chosen(&panel, id), [4]);
}

#[test]
fn list_scrolls_by_wheel_and_bar() {
    let Some(screen) = Screen::new(100) else { return };
    let (mut panel, id, _) = list(&screen);
    let top = |panel: &Panel| panel.get::<List>(id).unwrap().top();
    panel.event(&screen.fonts, Event::Wheel(at(50, row(0)), 1));
    assert_eq!(top(&panel), 3);
    panel.event(&screen.fonts, Event::Wheel(at(50, row(0)), 9));
    assert_eq!(top(&panel), 7);
    // 先頭が 7 なので、いちばん上に見えているのは 7 行目
    panel.event(&screen.fonts, down(50, row(0)));
    assert_eq!(chosen(&panel, id), [7]);
    panel.event(&screen.fonts, up(50, row(0)));
    // スクロールバーの上の矢印。選択は変わらない
    panel.event(&screen.fonts, down(385, 15));
    panel.event(&screen.fonts, Event::Tick(400));
    panel.event(&screen.fonts, up(385, 15));
    assert_eq!((top(&panel), chosen(&panel, id)), (5, vec![7]));
}

#[test]
fn list_selection_is_blue_only_with_focus() {
    let Some(mut screen) = Screen::new(100) else { return };
    let (mut panel, id, ok) = list(&screen);
    panel.event(&screen.fonts, down(50, row(1)));
    panel.event(&screen.fonts, up(50, row(1)));
    panel.event(&screen.fonts, Event::Move(at(50, row(3))));
    screen.paint(&mut panel, true);
    let edge = 12; // 行の左端（字のない所）
    assert_eq!(screen.pixel(edge, row(1)), skin::SELECT);
    assert_eq!(screen.pixel(edge, row(3)), skin::ROW_HOT);
    assert_eq!(screen.pixel(edge, row(4)), skin::CONTENT);
    assert_eq!(screen.pixel(edge, 20), skin::HEAD);
    // 枠の線は、スクロールバーの外側にも通る。右上の角は丸いまま
    assert_eq!(screen.pixel(389, 60), skin::LINE);
    assert_eq!(screen.pixel(380, 10), skin::LINE);
    assert_eq!(screen.pixel(389, 10), skin::FACE);
    panel.focus(&screen.fonts, ok);
    screen.paint(&mut panel, false);
    assert_eq!(screen.pixel(edge, row(1)), skin::SELECT_OFF);
    let _ = id;
}

const NEW: u32 = 1;
const OPEN: u32 = 2;
const SAVE: u32 = 3;
const QUIT: u32 = 4;
const COPY: u32 = 5;
const PASTE: u32 = 6;

// メニューバー（ファイル・編集）と、その下の一覧と OK
fn menus(screen: &mut Screen) -> (Panel, Id, Id, Id) {
    let mut panel = Panel::new(screen.look, skin::FACE);
    let file = vec![
        Item::new(NEW, "新規").shortcut("Ctrl+N"),
        Item::new(OPEN, "開く").shortcut("Ctrl+O"),
        Item::new(SAVE, "保存").disabled(true),
        Item::separator(),
        Item::new(QUIT, "終了"),
    ];
    let edit = vec![Item::new(COPY, "コピー"), Item::new(PASTE, "貼り付け").checked(true)];
    let bar = panel.add(Rect::new(0, 0, 400, 22), MenuBar::new(vec![("ファイル".into(), file), ("編集".into(), edit)]));
    let mut list = List::new(vec![]);
    list.rows = NAMES.iter().map(|name| Row::new(&[name])).collect();
    let list = panel.add(Rect::new(10, 150, 200, 102), list);
    let ok = panel.add(Rect::new(300, 150, 72, 22), Button::new("OK"));
    panel.set_default(ok);
    panel.event(&screen.fonts, Event::Tick(0));
    screen.paint(&mut panel, true);
    (panel, bar, list, ok)
}

// 「ファイル」のメニューの項目 i の中ほど。枠 1 + 余白 3、項目は 22px、区切りは 8px
fn file_item(index: i32) -> Point {
    at(40, 22 + 4 + 22 * index + if index > 3 { 8 - 22 } else { 0 } + 11)
}

#[test]
fn menu_bar_opens_and_picks_with_the_mouse() {
    let Some(mut screen) = Screen::new(100) else { return };
    let (mut panel, bar, _, _) = menus(&mut screen);
    // 見出しを押すと開き、項目の上で離すと選ぶ
    panel.event(&screen.fonts, down(20, 10));
    assert!(panel.menu_open());
    assert_eq!(panel.event(&screen.fonts, up(20, 10)), None);
    screen.paint(&mut panel, false);
    panel.event(&screen.fonts, Event::Move(file_item(1)));
    panel.event(&screen.fonts, Event::Down(file_item(1), Mouse::Left, NONE));
    assert_eq!(panel.event(&screen.fonts, Event::Up(file_item(1), Mouse::Left)), Some((bar, Message::Command(OPEN))));
    assert!(!panel.menu_open());
    // 押したまま項目まで動かして離しても選べる
    panel.event(&screen.fonts, down(20, 10));
    screen.paint(&mut panel, false);
    panel.event(&screen.fonts, Event::Move(file_item(4)));
    assert_eq!(panel.event(&screen.fonts, Event::Up(file_item(4), Mouse::Left)), Some((bar, Message::Command(QUIT))));
    // 無効な項目と区切りは選べず、メニューは開いたまま
    panel.event(&screen.fonts, down(20, 10));
    screen.paint(&mut panel, false);
    assert_eq!(panel.event(&screen.fonts, Event::Up(file_item(2), Mouse::Left)), None);
    assert_eq!(panel.event(&screen.fonts, Event::Up(at(40, 22 + 4 + 66 + 4), Mouse::Left)), None);
    assert!(panel.menu_open());
    // 開いている見出しをもう一度押すと閉じる
    panel.event(&screen.fonts, down(20, 10));
    assert!(!panel.menu_open());
    panel.event(&screen.fonts, up(20, 10));
    assert_eq!(panel.focused(), None);
}

#[test]
fn menu_bar_switches_on_hover_and_closes_outside() {
    let Some(mut screen) = Screen::new(100) else { return };
    let (mut panel, bar, list, _) = menus(&mut screen);
    panel.event(&screen.fonts, down(20, 10));
    panel.event(&screen.fonts, up(20, 10));
    screen.paint(&mut panel, false);
    // 開いている間は、隣の見出しに乗せるだけで切り替わる
    let edit = 86; // 「編集」の見出しの中ほど
    panel.event(&screen.fonts, Event::Move(at(edit, 10)));
    screen.paint(&mut panel, false);
    panel.event(&screen.fonts, Event::Move(at(edit, 22 + 4 + 11)));
    assert_eq!(
        panel.event(&screen.fonts, Event::Up(at(edit, 22 + 4 + 11), Mouse::Left)),
        Some((bar, Message::Command(COPY)))
    );
    // 外を押すと閉じ、押した先にもそのまま届く
    panel.event(&screen.fonts, down(20, 10));
    panel.event(&screen.fonts, up(20, 10));
    screen.paint(&mut panel, false);
    assert_eq!(panel.event(&screen.fonts, down(50, 150 + 1 + 30)), Some((list, Message::Select)));
    assert!(!panel.menu_open());
    assert_eq!(chosen(&panel, list), [1]);
    // 開いていなければ、乗せても開かない
    panel.event(&screen.fonts, up(50, 181));
    panel.event(&screen.fonts, Event::Move(at(20, 10)));
    assert!(!panel.menu_open());
}

#[test]
fn menu_bar_works_from_the_keyboard() {
    let Some(mut screen) = Screen::new(100) else { return };
    let (mut panel, bar, list, ok) = menus(&mut screen);
    panel.focus(&screen.fonts, list);
    // Alt で見出しに入る。その間、キーは一覧へ行かない
    panel.event(&screen.fonts, key(Key::Alt));
    assert_eq!(panel.event(&screen.fonts, key(Key::Down)), None);
    assert!(panel.menu_open());
    assert_eq!(chosen(&panel, list), []);
    // 開いたら最初の項目が選ばれている。↓ は無効と区切りを飛ばし、端で回る
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((bar, Message::Command(NEW))));
    panel.event(&screen.fonts, key(Key::F(10)));
    panel.event(&screen.fonts, key(Key::Enter));
    panel.event(&screen.fonts, key(Key::Down));
    panel.event(&screen.fonts, key(Key::Down));
    assert_eq!(panel.event(&screen.fonts, key(Key::Char(' '))), Some((bar, Message::Command(QUIT))));
    panel.event(&screen.fonts, key(Key::Alt));
    panel.event(&screen.fonts, key(Key::Up));
    panel.event(&screen.fonts, key(Key::Up));
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((bar, Message::Command(QUIT))));
    // ←→ で隣のメニューへ（端で回る）。Esc は一覧を閉じて見出しに戻り、もう一度で抜ける
    panel.event(&screen.fonts, key(Key::Alt));
    panel.event(&screen.fonts, key(Key::Right));
    panel.event(&screen.fonts, key(Key::Down));
    panel.event(&screen.fonts, key(Key::Right));
    panel.event(&screen.fonts, key(Key::Left));
    panel.event(&screen.fonts, key(Key::End));
    panel.event(&screen.fonts, key(Key::Escape));
    assert!(!panel.menu_open());
    panel.event(&screen.fonts, key(Key::Enter));
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((bar, Message::Command(COPY))));
    panel.event(&screen.fonts, key(Key::Alt));
    panel.event(&screen.fonts, key(Key::Escape));
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((ok, Message::Click)));
    // Alt をもう一度押すか、ほかを押すと抜ける
    panel.event(&screen.fonts, key(Key::Alt));
    panel.event(&screen.fonts, key(Key::Alt));
    assert_eq!(panel.event(&screen.fonts, key(Key::Down)), Some((list, Message::Select)));
    panel.event(&screen.fonts, key(Key::Alt));
    panel.event(&screen.fonts, down(310, 160));
    panel.event(&screen.fonts, up(310, 160));
    panel.event(&screen.fonts, key(Key::Tab));
    assert_eq!(panel.focused(), Some(list));
    // 開いたまま Alt を押すと、全部閉じる
    panel.event(&screen.fonts, key(Key::F(10)));
    panel.event(&screen.fonts, key(Key::Down));
    panel.event(&screen.fonts, key(Key::Alt));
    assert!(!panel.menu_open());
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((list, Message::Open)));
}

#[test]
fn context_menu_opens_where_asked() {
    let Some(mut screen) = Screen::new(100) else { return };
    let (mut panel, _, list, _) = menus(&mut screen);
    let items =
        || vec![Item::new(OPEN, "開く"), Item::separator(), Item::new(COPY, "コピー"), Item::new(PASTE, "貼り付け")];
    let Some((_, Message::Menu(point))) = panel.event(&screen.fonts, Event::Down(at(60, 181), Mouse::Right, NONE))
    else {
        panic!()
    };
    panel.popup(&screen.fonts, list, items(), point);
    assert_eq!(panel.event(&screen.fonts, Event::Up(point, Mouse::Right)), None);
    screen.paint(&mut panel, false);
    assert!(panel.menu_open());
    // 何も選ばれていない所から ↓ で最初の項目
    panel.event(&screen.fonts, key(Key::Down));
    panel.event(&screen.fonts, key(Key::Down));
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((list, Message::Command(COPY))));
    // 右下の端では、画面からはみ出さない所に出る
    panel.popup(&screen.fonts, list, items(), at(395, 295));
    screen.paint(&mut panel, false);
    assert_eq!(screen.pixel(399, 250), skin::MENU_LINE);
    assert_eq!(screen.pixel(230, 250), skin::MENU_LINE);
    assert_eq!(screen.pixel(229, 250), skin::FACE);
    assert_eq!(screen.pixel(300, 217), skin::FACE);
    panel.event(&screen.fonts, Event::Move(at(300, 299 - 4 - 11)));
    assert_eq!(panel.event(&screen.fonts, up(300, 299 - 4 - 11)), Some((list, Message::Command(PASTE))));
    // Esc で閉じる。何も届かない
    panel.popup(&screen.fonts, list, items(), at(100, 100));
    assert_eq!(panel.event(&screen.fonts, key(Key::Escape)), None);
    assert!(!panel.menu_open());
}

#[test]
fn closed_menu_leaves_nothing_behind() {
    let Some(mut screen) = Screen::new(100) else { return };
    let (mut panel, _, _, _) = menus(&mut screen);
    let before = screen.pixels.clone();
    panel.event(&screen.fonts, key(Key::Alt));
    panel.event(&screen.fonts, key(Key::Down));
    let painted = screen.paint(&mut panel, false);
    assert_ne!(screen.pixels, before);
    assert!(painted.h > 100 && painted.w >= 170);
    // 選ばれている項目は青い
    assert_eq!(screen.pixel(6, file_item(0).y), skin::SELECT);
    assert_eq!(screen.pixel(6, file_item(1).y), skin::MENU);
    // 何度描き直しても、同じ絵になる
    let open = screen.pixels.clone();
    for key_ in [Key::Down, Key::Up, Key::End, Key::Home] {
        panel.event(&screen.fonts, key(key_));
        screen.paint(&mut panel, false);
    }
    screen.paint(&mut panel, true);
    assert!(screen.pixels == open);
    panel.event(&screen.fonts, key(Key::Escape));
    panel.event(&screen.fonts, key(Key::Escape));
    panel.event(&screen.fonts, key(Key::Tab));
    panel.event(&screen.fonts, key(Key::Tab));
    panel.event(&screen.fonts, down(390, 290));
    screen.paint(&mut panel, false);
    screen.paint(&mut panel, true);
    let mut fresh = Screen::new(100).unwrap();
    let (mut same, _, _, _) = menus(&mut fresh);
    same.event(&fresh.fonts, key(Key::Tab));
    same.event(&fresh.fonts, key(Key::Tab));
    same.event(&fresh.fonts, down(390, 290));
    fresh.paint(&mut same, true);
    assert!(screen.pixels == fresh.pixels);
}

// 1行の入力欄（字は x = 17 から、幅 106）、複数行の入力欄（字は x = 17・y = 44 から、1行 16px で 3 行、幅 121）、既定のボタン。
// かなと漢字は 1 字 12px
fn fields(screen: &Screen) -> (Panel, Id, Id, Id) {
    let mut panel = Panel::new(screen.look, skin::FACE);
    let field = panel.add(Rect::new(10, 10, 120, 22), TextField::new(""));
    let area = panel.add(Rect::new(10, 40, 150, 60), TextArea::new(""));
    let ok = panel.add(Rect::new(200, 10, 72, 22), Button::new("OK"));
    panel.set_default(ok);
    panel.event(&screen.fonts, Event::Tick(0));
    (panel, field, area, ok)
}

fn typed(panel: &mut Panel, screen: &Screen, text: &str) {
    for c in text.chars() {
        panel.event(&screen.fonts, key(Key::Char(c)));
    }
}

fn ctrl(c: char) -> Event {
    Event::Key(Key::Char(c), CTRL)
}

fn line(panel: &Panel, id: Id) -> &str {
    panel.get::<TextField>(id).unwrap().text()
}

fn body(panel: &Panel, id: Id) -> &str {
    panel.get::<TextArea>(id).unwrap().text()
}

#[test]
fn field_types_and_edits() {
    let Some(screen) = Screen::new(100) else { return };
    let (mut panel, field, _, ok) = fields(&screen);
    panel.focus(&screen.fonts, field);
    assert_eq!(panel.event(&screen.fonts, key(Key::Char('a'))), Some((field, Message::Change)));
    typed(&mut panel, &screen, "bc");
    panel.event(&screen.fonts, key(Key::Left));
    typed(&mut panel, &screen, "X");
    assert_eq!(line(&panel, field), "abXc");
    panel.event(&screen.fonts, key(Key::Backspace));
    panel.event(&screen.fonts, key(Key::Home));
    panel.event(&screen.fonts, key(Key::Delete));
    assert_eq!(line(&panel, field), "bc");
    // 選んで打つと、置き換わる。選んでいるときの → は、選択の右端へ行くだけ
    panel.event(&screen.fonts, Event::Key(Key::End, SHIFT));
    typed(&mut panel, &screen, "z");
    assert_eq!(line(&panel, field), "z");
    panel.event(&screen.fonts, Event::Key(Key::Left, SHIFT));
    panel.event(&screen.fonts, key(Key::Right));
    // Space はボタンを押さずに、字として入る
    assert_eq!(panel.event(&screen.fonts, key(Key::Char(' '))), Some((field, Message::Change)));
    assert_eq!(line(&panel, field), "z ");
    panel.event(&screen.fonts, ctrl('a'));
    assert_eq!(panel.event(&screen.fonts, key(Key::Backspace)), Some((field, Message::Change)));
    assert_eq!(panel.event(&screen.fonts, key(Key::Backspace)), None);
    assert_eq!(line(&panel, field), "");
    // Enter は既定のボタンへ。submit なら入力欄が受ける
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((ok, Message::Click)));
    panel.get_mut::<TextField>(field).unwrap().submit = true;
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((field, Message::Submit)));
    // Ctrl+←→ は語ごと。かな・カタカナ・漢字は別の語
    panel.get_mut::<TextField>(field).unwrap().set_text("foo bar_baz 日本語のテキスト");
    for _ in 0..4 {
        panel.event(&screen.fonts, Event::Key(Key::Left, CTRL));
    }
    typed(&mut panel, &screen, "|");
    assert_eq!(line(&panel, field), "foo |bar_baz 日本語のテキスト");
    panel.event(&screen.fonts, Event::Key(Key::Delete, CTRL));
    assert_eq!(line(&panel, field), "foo |日本語のテキスト");
    panel.event(&screen.fonts, Event::Key(Key::Backspace, CTRL));
    panel.event(&screen.fonts, Event::Key(Key::Right, CTRL));
    panel.event(&screen.fonts, Event::Key(Key::Right, Mods { shift: true, ctrl: true, alt: false }));
    panel.event(&screen.fonts, key(Key::Delete));
    assert_eq!(line(&panel, field), "foo 日本語テキスト");
    // 読むだけの欄は、動かせるが変わらない
    panel.get_mut::<TextField>(field).unwrap().read_only = true;
    typed(&mut panel, &screen, "x");
    panel.event(&screen.fonts, key(Key::Backspace));
    assert_eq!(panel.edit(&screen.fonts, Edit::Insert("x")), None);
    assert_eq!(line(&panel, field), "foo 日本語テキスト");
}

#[test]
fn field_selects_with_the_mouse() {
    let Some(screen) = Screen::new(100) else { return };
    let (mut panel, field, _, _) = fields(&screen);
    panel.get_mut::<TextField>(field).unwrap().set_text("あいうカキク");
    // 押した所にカーソルが来て、引きずると選ぶ
    panel.event(&screen.fonts, down(17 + 24 + 1, 21));
    assert_eq!(panel.focused(), Some(field));
    panel.event(&screen.fonts, Event::Move(at(17 + 48 + 2, 60)));
    panel.event(&screen.fonts, up(17 + 48 + 2, 60));
    panel.edit(&screen.fonts, Edit::Copy);
    assert_eq!(panel.clipboard, "うカ");
    // Shift を押しながら押すと、起点からそこまで
    panel.event(&screen.fonts, Event::Down(at(17 + 12, 21), Mouse::Left, SHIFT));
    panel.event(&screen.fonts, up(17 + 12, 21));
    panel.edit(&screen.fonts, Edit::Copy);
    assert_eq!(panel.clipboard, "い");
    // ダブルクリックは語
    panel.event(&screen.fonts, Event::Tick(1000));
    panel.event(&screen.fonts, down(17 + 36 + 18, 21));
    panel.event(&screen.fonts, up(17 + 36 + 18, 21));
    panel.event(&screen.fonts, Event::Tick(1100));
    panel.event(&screen.fonts, down(17 + 36 + 18, 21));
    panel.event(&screen.fonts, up(17 + 36 + 18, 21));
    panel.edit(&screen.fonts, Edit::Copy);
    assert_eq!(panel.clipboard, "カキク");
    // 右クリック：選んである所なら選択はそのまま、ほかならカーソルを移す
    let menu = Event::Down(at(17 + 36 + 18, 21), Mouse::Right, NONE);
    assert_eq!(panel.event(&screen.fonts, menu), Some((field, Message::Menu(at(17 + 36 + 18, 21)))));
    assert_eq!(panel.edit(&screen.fonts, Edit::Cut), Some((field, Message::Change)));
    assert_eq!(line(&panel, field), "あいう");
    panel.event(&screen.fonts, Event::Down(at(17 + 1, 21), Mouse::Right, NONE));
    panel.edit(&screen.fonts, Edit::Paste);
    assert_eq!(line(&panel, field), "カキクあいう");
    // Tab で入ると、全部選んである
    panel.event(&screen.fonts, Event::Key(Key::Tab, SHIFT));
    panel.event(&screen.fonts, key(Key::Tab));
    assert_eq!(panel.focused(), Some(field));
    typed(&mut panel, &screen, "a");
    assert_eq!(line(&panel, field), "a");
}

#[test]
fn field_copies_pastes_and_undoes() {
    let Some(screen) = Screen::new(100) else { return };
    let (mut panel, field, _, _) = fields(&screen);
    panel.focus(&screen.fonts, field);
    typed(&mut panel, &screen, "abc");
    panel.event(&screen.fonts, ctrl('a'));
    assert_eq!(panel.event(&screen.fonts, ctrl('x')), Some((field, Message::Change)));
    assert_eq!((line(&panel, field), panel.clipboard.as_str()), ("", "abc"));
    panel.event(&screen.fonts, ctrl('v'));
    panel.event(&screen.fonts, ctrl('V'));
    assert_eq!(line(&panel, field), "abcabc");
    // 何も選んでいなければ、コピーしても変わらない。1行の欄では、改行は空白になる
    panel.event(&screen.fonts, ctrl('c'));
    assert_eq!(panel.clipboard, "abc");
    panel.clipboard = "1\r\n2\n".into();
    panel.event(&screen.fonts, ctrl('a'));
    panel.event(&screen.fonts, ctrl('v'));
    assert_eq!(line(&panel, field), "1 2 ");
    // 続けて打った字は、まとめて取り消す。離れた所に打った字は別
    panel.get_mut::<TextField>(field).unwrap().set_text("");
    typed(&mut panel, &screen, "abc");
    panel.event(&screen.fonts, key(Key::Left));
    typed(&mut panel, &screen, "X");
    panel.event(&screen.fonts, ctrl('z'));
    assert_eq!(line(&panel, field), "abc");
    panel.event(&screen.fonts, ctrl('z'));
    assert_eq!(line(&panel, field), "");
    assert_eq!(panel.event(&screen.fonts, ctrl('z')), None);
    panel.event(&screen.fonts, ctrl('y'));
    panel.event(&screen.fonts, Event::Key(Key::Char('z'), Mods { shift: true, ctrl: true, alt: false }));
    assert_eq!(line(&panel, field), "abXc");
    // 取り消すと、カーソルと選択も戻る。取り消したあとで打つと、やり直しは消える
    panel.event(&screen.fonts, ctrl('a'));
    typed(&mut panel, &screen, "n");
    panel.event(&screen.fonts, ctrl('z'));
    panel.event(&screen.fonts, ctrl('c'));
    assert_eq!((line(&panel, field), panel.clipboard.as_str()), ("abXc", "abXc"));
    panel.event(&screen.fonts, key(Key::End));
    typed(&mut panel, &screen, "q");
    panel.event(&screen.fonts, ctrl('y'));
    assert_eq!(line(&panel, field), "abXcq");
    // ボタンにフォーカスがあるときは、何もしない
    panel.event(&screen.fonts, key(Key::Tab));
    panel.event(&screen.fonts, key(Key::Tab));
    assert_eq!(panel.composing(), None);
    assert_eq!(panel.event(&screen.fonts, ctrl('v')), None);
}

#[test]
fn field_shows_unsettled_text() {
    let Some(mut screen) = Screen::new(100) else { return };
    let (mut panel, field, area, ok) = fields(&screen);
    panel.focus(&screen.fonts, field);
    typed(&mut panel, &screen, "かんじ");
    screen.paint(&mut panel, true);
    assert_eq!(screen.pixel(30, 28), skin::CONTENT);
    panel.event(&screen.fonts, ctrl('a'));
    panel.event(&screen.fonts, key(Key::Backspace));
    typed(&mut panel, &screen, "ab");
    assert_eq!(panel.composing(), Some(false));
    // 未確定の文字列には下線。変換している文節は太い
    panel.event(&screen.fonts, key(Key::Home));
    assert_eq!(panel.edit(&screen.fonts, Edit::Compose("かんじ", Some(0..3))), Some((field, Message::Change)));
    assert_eq!((line(&panel, field), panel.composing()), ("かんじab", Some(true)));
    screen.paint(&mut panel, false);
    assert_eq!(screen.pixel(40, 28), skin::INK);
    assert_eq!((screen.pixel(20, 27), screen.pixel(40, 27)), (skin::INK, skin::CONTENT));
    assert_eq!(screen.pixel(54, 28), skin::CONTENT);
    // 確定：未確定を消して、決まった字を入れる
    panel.edit(&screen.fonts, Edit::Compose("漢字", None));
    panel.edit(&screen.fonts, Edit::Compose("", None));
    assert_eq!((line(&panel, field), panel.composing()), ("ab", Some(false)));
    panel.edit(&screen.fonts, Edit::Insert("漢字"));
    assert_eq!(line(&panel, field), "漢字ab");
    panel.event(&screen.fonts, ctrl('z'));
    assert_eq!(line(&panel, field), "ab");
    // 選んでいた字は、打ち始めたときに消える。取り消すと戻る
    panel.event(&screen.fonts, ctrl('a'));
    panel.edit(&screen.fonts, Edit::Compose("あ", None));
    assert_eq!(line(&panel, field), "あ");
    panel.edit(&screen.fonts, Edit::Compose("", None));
    panel.event(&screen.fonts, ctrl('z'));
    assert_eq!(line(&panel, field), "ab");
    // 途中でフォーカスが外れたら、そのまま確定する
    panel.edit(&screen.fonts, Edit::Compose("い", None));
    panel.event(&screen.fonts, key(Key::Tab));
    assert_eq!((line(&panel, field), panel.focused(), panel.composing()), ("い", Some(area), Some(false)));
    panel.focus(&screen.fonts, ok);
    assert_eq!(panel.edit(&screen.fonts, Edit::Compose("う", None)), None);
}

#[test]
fn field_scrolls_to_the_cursor_and_blinks() {
    let Some(mut screen) = Screen::new(100) else { return };
    let (mut panel, field, _, _) = fields(&screen);
    panel.get_mut::<TextField>(field).unwrap().set_text(&"あ".repeat(20));
    panel.focus(&screen.fonts, field);
    // 入ったときは全部選んであって、青い
    screen.paint(&mut panel, true);
    assert_eq!(screen.pixel(17, 13), skin::SELECT);
    // 末尾へ行くと、カーソルが右端に見える所まで送る。枠の外には描かない
    panel.event(&screen.fonts, key(Key::End));
    screen.paint(&mut panel, false);
    assert_eq!(screen.pixel(122, 21), skin::INK);
    assert_eq!(
        (screen.pixel(129, 21), screen.pixel(131, 21), screen.pixel(10, 21)),
        (skin::LINE, skin::FACE, skin::LINE)
    );
    assert_eq!(screen.pixel(13, 21), skin::CONTENT);
    // 0.5 秒ごとに点いたり消えたりする。キーを押すと点け直す
    panel.event(&screen.fonts, Event::Tick(400));
    assert_eq!(screen.paint(&mut panel, false).w, 0);
    panel.event(&screen.fonts, Event::Tick(500));
    screen.paint(&mut panel, false);
    assert_ne!(screen.pixel(122, 21), skin::INK);
    panel.event(&screen.fonts, Event::Tick(1000));
    screen.paint(&mut panel, false);
    assert_eq!(screen.pixel(122, 21), skin::INK);
    panel.event(&screen.fonts, Event::Tick(1400));
    panel.event(&screen.fonts, key(Key::Home));
    panel.event(&screen.fonts, Event::Tick(1600));
    screen.paint(&mut panel, false);
    assert_eq!(screen.pixel(17, 21), skin::INK);
    // 消すと、空いた分だけ戻る
    panel.event(&screen.fonts, key(Key::End));
    for _ in 0..15 {
        panel.event(&screen.fonts, key(Key::Backspace));
    }
    screen.paint(&mut panel, false);
    assert_eq!(screen.pixel(17 + 60, 21), skin::INK);
    // フォーカスがなければ、カーソルも選択も出さない
    panel.event(&screen.fonts, ctrl('a'));
    panel.event(&screen.fonts, key(Key::Tab));
    screen.paint(&mut panel, false);
    assert_eq!(screen.pixel(17, 13), skin::CONTENT);
}

#[test]
fn area_wraps_and_moves_by_rows() {
    let Some(mut screen) = Screen::new(100) else { return };
    let (mut panel, _, area, ok) = fields(&screen);
    let a = |count: usize| "あ".repeat(count);
    let set = |panel: &mut Panel, text: &str| panel.get_mut::<TextArea>(area).unwrap().set_text(text);
    // 25 字は 10・10・5 字の 3 行になる。↑↓ は横の位置を保つ
    set(&mut panel, &a(25));
    panel.event(&screen.fonts, down(17 + 36 + 1, 44 + 8));
    panel.event(&screen.fonts, up(17 + 36 + 1, 44 + 8));
    panel.event(&screen.fonts, key(Key::Down));
    panel.event(&screen.fonts, key(Key::Down));
    panel.event(&screen.fonts, key(Key::Up));
    typed(&mut panel, &screen, "X");
    assert_eq!(body(&panel, area), a(13) + "X" + &a(12));
    // 短い行を通っても、横の位置は元のまま。最後の行から ↓ で末尾へ
    set(&mut panel, &(a(8) + "\n\n" + &a(8)));
    panel.event(&screen.fonts, down(17 + 72 + 1, 44 + 8));
    panel.event(&screen.fonts, up(17 + 72 + 1, 44 + 8));
    panel.event(&screen.fonts, key(Key::Down));
    panel.event(&screen.fonts, key(Key::Down));
    typed(&mut panel, &screen, "X");
    panel.event(&screen.fonts, key(Key::Down));
    typed(&mut panel, &screen, "Y");
    assert_eq!(body(&panel, area), a(8) + "\n\n" + &a(6) + "X" + &a(2) + "Y");
    // End は折り返した行の末尾（次の行の先頭と同じ位置）で、カーソルはその行の右端に出る
    set(&mut panel, &a(25));
    panel.event(&screen.fonts, key(Key::End));
    screen.paint(&mut panel, true);
    assert_eq!((screen.pixel(137, 52), screen.pixel(17, 68)), (skin::INK, skin::CONTENT));
    panel.event(&screen.fonts, key(Key::Down));
    panel.event(&screen.fonts, key(Key::Home));
    screen.paint(&mut panel, false);
    assert_eq!((screen.pixel(137, 52), screen.pixel(17, 68)), (skin::CONTENT, skin::INK));
    panel.event(&screen.fonts, Event::Key(Key::End, SHIFT));
    typed(&mut panel, &screen, "Z");
    assert_eq!(body(&panel, area), a(10) + "Z" + &a(5));
    // Enter は改行で、既定のボタンは押さない。Tab は次の部品へ
    set(&mut panel, "");
    typed(&mut panel, &screen, "a");
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((area, Message::Change)));
    typed(&mut panel, &screen, "b");
    assert_eq!(body(&panel, area), "a\nb");
    panel.event(&screen.fonts, ctrl('z'));
    panel.event(&screen.fonts, ctrl('z'));
    assert_eq!(body(&panel, area), "a");
    panel.event(&screen.fonts, key(Key::Tab));
    assert_eq!(panel.focused(), Some(ok));
    // 英語は語の切れ目で折り返す
    set(&mut panel, "aaaa bbbb cccc dddd eeee ffff gggg hhhh");
    panel.event(&screen.fonts, key(Key::Tab));
    panel.event(&screen.fonts, key(Key::Tab));
    panel.event(&screen.fonts, key(Key::Down));
    panel.event(&screen.fonts, key(Key::Home));
    typed(&mut panel, &screen, "|");
    let text = body(&panel, area);
    assert!(text[..text.find('|').unwrap()].ends_with(' ') && text.find('|').unwrap() > 9, "{text}");
}

#[test]
fn area_scrolls() {
    let Some(screen) = Screen::new(100) else { return };
    let (mut panel, _, area, _) = fields(&screen);
    let top = |panel: &Panel| panel.get::<TextArea>(area).unwrap().top();
    let numbers: Vec<String> = (1..=10).map(|n| n.to_string()).collect();
    panel.get_mut::<TextArea>(area).unwrap().set_text(&numbers.join("\n"));
    panel.focus(&screen.fonts, area);
    // カーソルが見える所まで送る
    panel.event(&screen.fonts, Event::Key(Key::End, CTRL));
    assert_eq!(top(&panel), 7);
    panel.event(&screen.fonts, Event::Key(Key::Home, CTRL));
    assert_eq!(top(&panel), 0);
    panel.event(&screen.fonts, key(Key::PageDown));
    panel.event(&screen.fonts, key(Key::PageDown));
    assert_eq!(top(&panel), 2);
    // ホイールやスクロールバーで送っても、カーソルは動かない。打つと、カーソルの所へ戻る
    panel.event(&screen.fonts, Event::Wheel(at(50, 60), 1));
    assert_eq!(top(&panel), 5);
    panel.event(&screen.fonts, down(152, 95));
    panel.event(&screen.fonts, up(152, 95));
    assert_eq!(top(&panel), 6);
    typed(&mut panel, &screen, "x");
    assert_eq!((top(&panel), body(&panel, area).lines().nth(4)), (4, Some("x5")));
    // 行をまたいで選べる
    panel.event(&screen.fonts, Event::Key(Key::Home, CTRL));
    panel.event(&screen.fonts, Event::Key(Key::Down, SHIFT));
    panel.event(&screen.fonts, Event::Key(Key::Down, SHIFT));
    panel.event(&screen.fonts, ctrl('c'));
    assert_eq!(panel.clipboard, "1\n2\n");
    // 押したまま下の外へ出ている間は、時間がたつごとに1行ずつ送りながら選ぶ
    panel.event(&screen.fonts, down(17, 44 + 8));
    panel.event(&screen.fonts, Event::Move(at(17, 130)));
    assert_eq!(top(&panel), 1);
    panel.event(&screen.fonts, Event::Tick(50));
    panel.event(&screen.fonts, Event::Tick(100));
    assert_eq!(top(&panel), 3);
    panel.event(&screen.fonts, up(17, 130));
    panel.event(&screen.fonts, Event::Tick(150));
    assert_eq!(top(&panel), 3);
    panel.event(&screen.fonts, ctrl('c'));
    assert_eq!(panel.clipboard, "1\n2\n3\n4\nx5\n");
    // 貼り付けた改行は、そのまま入る
    panel.clipboard = "a\r\nb".into();
    panel.event(&screen.fonts, ctrl('a'));
    panel.event(&screen.fonts, ctrl('v'));
    assert_eq!(body(&panel, area), "a\nb");
}

const ALT: Mods = Mods { shift: false, ctrl: false, alt: true };

#[test]
fn select_opens_and_picks() {
    let Some(mut screen) = Screen::new(100) else { return };
    let mut panel = Panel::new(screen.look, skin::FACE);
    let select = panel.add(Rect::new(10, 10, 120, 22), Select::new(&["日本語", "English", "中文"], 0));
    let ok = panel.add(Rect::new(200, 10, 72, 22), Button::new("OK"));
    panel.set_default(ok);
    let chosen = |panel: &Panel| panel.get::<Select>(select).unwrap().selected();
    // 押すと下に開く。幅は欄と同じで、欄の下の線に重なる
    panel.event(&screen.fonts, down(100, 20));
    panel.event(&screen.fonts, up(100, 20));
    assert!(panel.menu_open());
    assert_eq!(panel.focused(), Some(select));
    screen.paint(&mut panel, true);
    assert_eq!(
        (screen.pixel(10, 60), screen.pixel(129, 60), screen.pixel(130, 60)),
        (skin::MENU_LINE, skin::MENU_LINE, skin::FACE)
    );
    assert_eq!(screen.pixel(60, 31), skin::MENU_LINE);
    // 今の選択肢が選ばれている
    assert_eq!((screen.pixel(16, 31 + 4 + 11), screen.pixel(16, 31 + 4 + 22 + 11)), (skin::SELECT, skin::MENU));
    let second = at(40, 31 + 4 + 22 + 11);
    panel.event(&screen.fonts, Event::Move(second));
    panel.event(&screen.fonts, Event::Down(second, Mouse::Left, NONE));
    assert_eq!(panel.event(&screen.fonts, Event::Up(second, Mouse::Left)), Some((select, Message::Change)));
    assert_eq!((chosen(&panel), panel.get::<Select>(select).unwrap().text(), panel.menu_open()), (1, "English", false));
    // 同じものを選んでも、何も届かない。開いている欄を押すと閉じる
    panel.event(&screen.fonts, key(Key::Char(' ')));
    assert!(panel.menu_open());
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), None);
    assert!(!panel.menu_open());
    panel.event(&screen.fonts, down(100, 20));
    panel.event(&screen.fonts, up(100, 20));
    panel.event(&screen.fonts, down(100, 20));
    panel.event(&screen.fonts, up(100, 20));
    assert!(!panel.menu_open());
    // キー：開かずに ↑↓ で変える（端で止まる）。F4・Alt+↓ で開き、Esc は変えずに閉じる
    assert_eq!(panel.event(&screen.fonts, key(Key::Down)), Some((select, Message::Change)));
    assert_eq!(panel.event(&screen.fonts, key(Key::Down)), None);
    assert_eq!(chosen(&panel), 2);
    panel.event(&screen.fonts, key(Key::Home));
    panel.event(&screen.fonts, key(Key::F(4)));
    panel.event(&screen.fonts, key(Key::Down));
    panel.event(&screen.fonts, key(Key::Escape));
    assert_eq!((chosen(&panel), panel.menu_open()), (0, false));
    panel.event(&screen.fonts, Event::Key(Key::Down, ALT));
    panel.event(&screen.fonts, key(Key::End));
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((select, Message::Change)));
    assert_eq!(chosen(&panel), 2);
    // 閉じているときの Enter は、既定のボタンへ
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((ok, Message::Click)));
    // 無効なら開かない
    panel.get_mut::<Select>(select).unwrap().disabled = true;
    panel.event(&screen.fonts, down(100, 20));
    assert!(!panel.menu_open());
}

#[test]
fn select_stays_open_when_the_opening_click_is_released_over_the_menu() {
    let Some(mut screen) = Screen::new(100) else { return };
    let options: Vec<String> = (0..10).map(|i| format!("項目 {i}")).collect();
    let options: Vec<&str> = options.iter().map(String::as_str).collect();
    let mut panel = Panel::new(screen.look, skin::FACE);
    let select = panel.add(Rect::new(10, 200, 120, 22), Select::new(&options, 0));
    let chosen = |panel: &Panel| panel.get::<Select>(select).unwrap().selected();
    screen.paint(&mut panel, true);
    // 下に収まらず、選択肢が欄に重なって開く。その場で離しても、手が少しずれても、選ばない
    panel.event(&screen.fonts, down(50, 211));
    panel.event(&screen.fonts, Event::Move(at(52, 212)));
    assert_eq!(panel.event(&screen.fonts, up(52, 212)), None);
    assert_eq!((chosen(&panel), panel.menu_open()), (0, true));
    // 同じ場所をもう一度押して離すと選ぶ
    panel.event(&screen.fonts, down(52, 212));
    assert_eq!(panel.event(&screen.fonts, up(52, 212)), Some((select, Message::Change)));
    assert_eq!((chosen(&panel), panel.menu_open()), (6, false));
    // 押したまま動かせば、離した所の項目を選ぶ（元の場所に戻ってもよい）
    panel.event(&screen.fonts, down(50, 211));
    panel.event(&screen.fonts, Event::Move(at(50, 255)));
    assert_eq!(panel.event(&screen.fonts, up(50, 255)), Some((select, Message::Change)));
    assert_eq!((chosen(&panel), panel.menu_open()), (8, false));
    panel.event(&screen.fonts, down(50, 211));
    panel.event(&screen.fonts, Event::Move(at(50, 255)));
    panel.event(&screen.fonts, Event::Move(at(50, 211)));
    assert_eq!(panel.event(&screen.fonts, up(50, 211)), Some((select, Message::Change)));
    assert_eq!((chosen(&panel), panel.menu_open()), (6, false));
}

// タブ（全般・表示）。全般のページにチェック、表示のページに同じ場所のボタンと入力欄。枠の外に OK。
// タブは x = 10〜56 と 55〜101、ページの枠は y = 64 から、中身は (23, 77) から
fn tabbed(screen: &Screen) -> (Panel, Id, [Id; 4]) {
    let mut panel = Panel::new(screen.look, skin::FACE);
    let rect = Rect::new(10, 40, 300, 200);
    let tabs = panel.add(rect, Tabs::new(&["全般", "表示"]));
    let page = Tabs::page(screen.look, rect);
    let check = panel.add(Rect::new(page.x, page.y, 100, 20), Checkbox::new("起動音", false));
    let button = panel.add(Rect::new(page.x, page.y, 72, 22), Button::new("変更"));
    let field = panel.add(Rect::new(page.x, page.y + 30, 120, 22), TextField::new(""));
    let ok = panel.add(Rect::new(10, 250, 72, 22), Button::new("OK"));
    panel.pages(tabs, &[&[check], &[button, field]]);
    (panel, tabs, [check, button, field, ok])
}

#[test]
fn tabs_show_only_the_chosen_page() {
    let Some(screen) = Screen::new(100) else { return };
    let (mut panel, tabs, [check, button, field, ok]) = tabbed(&screen);
    let page = |panel: &Panel| panel.get::<Tabs>(tabs).unwrap().selected();
    // 選んでいないページの部品は、押せないし Tab でも止まらない
    assert_eq!(panel.event(&screen.fonts, down(30, 85)), None);
    assert_eq!(panel.event(&screen.fonts, up(30, 85)), Some((check, Message::Change)));
    for stop in [ok, tabs, check, ok] {
        panel.event(&screen.fonts, key(Key::Tab));
        assert_eq!(panel.focused(), Some(stop));
    }
    // タブは押したときに切り替わる
    assert_eq!(panel.event(&screen.fonts, down(70, 50)), Some((tabs, Message::Change)));
    panel.event(&screen.fonts, up(70, 50));
    assert_eq!((page(&panel), panel.focused()), (1, Some(tabs)));
    panel.event(&screen.fonts, down(30, 85));
    assert_eq!(panel.event(&screen.fonts, up(30, 85)), Some((button, Message::Click)));
    for stop in [field, ok, tabs, button] {
        panel.event(&screen.fonts, key(Key::Tab));
        assert_eq!(panel.focused(), Some(stop));
    }
    // ←→ で切り替える（端で回る）。見えなくなった部品は、既定のボタンでも押されない
    panel.focus(&screen.fonts, tabs);
    panel.set_default(button);
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((button, Message::Click)));
    assert_eq!(panel.event(&screen.fonts, key(Key::Right)), Some((tabs, Message::Change)));
    assert_eq!(page(&panel), 0);
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), None);
    panel.event(&screen.fonts, key(Key::Left));
    assert_eq!(page(&panel), 1);
    // フォーカスのある部品が見えなくなったら、フォーカスは次へ移る
    panel.focus(&screen.fonts, field);
    panel.get_mut::<Tabs>(tabs).unwrap().select(0);
    panel.event(&screen.fonts, Event::Tick(0));
    assert_eq!(panel.focused(), Some(ok));
    // ページの何もない所を押しても、タブにフォーカスは行かない
    panel.event(&screen.fonts, down(200, 200));
    assert_eq!(panel.focused(), Some(ok));
}

#[test]
fn tabs_paint_the_page_under_their_widgets() {
    let Some(mut screen) = Screen::new(100) else { return };
    let (mut panel, _, _) = tabbed(&screen);
    screen.paint(&mut panel, true);
    // 選んだタブは、ページの枠の線を消してページとつながる
    assert_eq!(
        (screen.pixel(30, 64), screen.pixel(80, 64), screen.pixel(200, 64)),
        (skin::PAGE, skin::TAB_LINE, skin::TAB_LINE)
    );
    assert_eq!(
        (screen.pixel(10, 64), screen.pixel(10, 150), screen.pixel(309, 239)),
        (skin::TAB_LINE, skin::TAB_LINE, skin::TAB_LINE)
    );
    assert_eq!(
        (screen.pixel(80, 45), screen.pixel(80, 41), screen.pixel(200, 50)),
        (skin::TAB, skin::FACE, skin::FACE)
    );
    // 部品のまわりも、ページの色
    assert_eq!((screen.pixel(22, 80), screen.pixel(200, 200)), (skin::PAGE, skin::PAGE));
    // ページを替えて変わった所だけ描いても、最初からそのページを描いたのと同じ絵になる
    panel.event(&screen.fonts, Event::Move(at(70, 50)));
    screen.paint(&mut panel, false);
    assert_eq!(screen.pixel(80, 45), skin::TAB_HOT);
    panel.event(&screen.fonts, down(70, 50));
    panel.event(&screen.fonts, up(70, 50));
    panel.event(&screen.fonts, Event::Move(at(400, 400)));
    screen.paint(&mut panel, false);
    assert_eq!((screen.pixel(30, 64), screen.pixel(80, 64)), (skin::TAB_LINE, skin::PAGE));
    let mut fresh = Screen::new(100).unwrap();
    let (mut same, _, _) = tabbed(&fresh);
    same.event(&fresh.fonts, down(70, 50));
    same.event(&fresh.fonts, up(70, 50));
    same.event(&fresh.fonts, Event::Move(at(400, 400)));
    fresh.paint(&mut same, true);
    assert!(screen.pixels == fresh.pixels);
}

// USB（開いている）の下に 写真（閉じている。中に 2026）・書類・音楽（子はまだ並べていない）、その下に システム。
// 行は y = 11 から 20px ずつ。開閉の印は、深さ 0 が x = 19〜29、深さ 1 が x = 35〜45
fn tree(screen: &Screen, height: i32) -> (Panel, Id, Id) {
    let mut panel = Panel::new(screen.look, skin::FACE);
    let mut music = Node::new("音楽", 1);
    music.more = true;
    let nodes = vec![
        Node::new("USB", 0).expanded(true),
        Node::new("写真", 1),
        Node::new("2026", 2),
        Node::new("書類", 1),
        music,
        Node::new("システム", 0),
    ];
    let tree = panel.add(Rect::new(10, 10, 150, height), Tree::new(nodes));
    let ok = panel.add(Rect::new(200, 10, 72, 22), Button::new("OK"));
    panel.set_default(ok);
    panel.event(&screen.fonts, Event::Tick(0));
    (panel, tree, ok)
}

#[test]
fn tree_selects_and_opens_with_the_mouse() {
    let Some(mut screen) = Screen::new(100) else { return };
    let (mut panel, id, _) = tree(&screen, 124);
    let selected = |panel: &Panel| panel.get::<Tree>(id).unwrap().selected();
    let open = |panel: &Panel, index: usize| panel.get::<Tree>(id).unwrap().nodes[index].expanded;
    // 閉じた行の中は並ばない。3 行目は「書類」
    assert_eq!(panel.event(&screen.fonts, down(100, 61)), Some((id, Message::Select)));
    panel.event(&screen.fonts, up(100, 61));
    assert_eq!((selected(&panel), panel.focused()), (Some(3), Some(id)));
    // 印を押すと開閉する。選択は変わらない
    assert_eq!(panel.event(&screen.fonts, down(40, 41)), Some((id, Message::Change)));
    panel.event(&screen.fonts, up(40, 41));
    assert_eq!((open(&panel, 1), selected(&panel)), (true, Some(3)));
    assert_eq!(panel.event(&screen.fonts, down(100, 61)), Some((id, Message::Select)));
    assert_eq!(selected(&panel), Some(2));
    // 選んだ行が隠れたら、閉じた行を選ぶ
    assert_eq!(panel.event(&screen.fonts, down(24, 21)), Some((id, Message::Select)));
    assert_eq!((open(&panel, 0), selected(&panel)), (false, Some(0)));
    panel.event(&screen.fonts, up(24, 21));
    // 行のダブルクリックでも開閉する
    panel.event(&screen.fonts, Event::Tick(1000));
    panel.event(&screen.fonts, down(100, 21));
    panel.event(&screen.fonts, up(100, 21));
    panel.event(&screen.fonts, Event::Tick(1100));
    panel.event(&screen.fonts, down(100, 21));
    assert_eq!(panel.event(&screen.fonts, up(100, 21)), Some((id, Message::Change)));
    assert!(open(&panel, 0));
    // 子をまだ並べていない行にも印があり、開くと知らせが届く
    assert_eq!(panel.event(&screen.fonts, down(40, 11 + 20 * 4 + 10)), Some((id, Message::Change)));
    assert!(open(&panel, 4));
    // 右クリックは、その行を選んでメニューを出す場所を返す
    let menu = Event::Down(at(100, 11 + 20 * 5 + 10), Mouse::Right, NONE);
    assert_eq!(panel.event(&screen.fonts, menu), Some((id, Message::Menu(at(100, 121)))));
    assert_eq!(selected(&panel), Some(5));
    // 選んだ行は、フォーカスがあれば青、なければ灰色。ポインターの下の行は薄い青
    panel.event(&screen.fonts, Event::Move(at(100, 21)));
    screen.paint(&mut panel, true);
    assert_eq!(
        (screen.pixel(12, 121), screen.pixel(12, 21), screen.pixel(12, 41)),
        (skin::SELECT, skin::ROW_HOT, skin::CONTENT)
    );
    panel.event(&screen.fonts, key(Key::Tab));
    screen.paint(&mut panel, false);
    assert_eq!(screen.pixel(12, 121), skin::SELECT_OFF);
}

#[test]
fn tree_moves_with_keys() {
    let Some(screen) = Screen::new(100) else { return };
    let (mut panel, id, ok) = tree(&screen, 124);
    let selected = |panel: &Panel| panel.get::<Tree>(id).unwrap().selected();
    let open = |panel: &Panel, index: usize| panel.get::<Tree>(id).unwrap().nodes[index].expanded;
    panel.get_mut::<Tree>(id).unwrap().select(2);
    assert!(open(&panel, 1));
    panel.focus(&screen.fonts, id);
    // ← は親へ。開いた行の上なら閉じる
    assert_eq!(panel.event(&screen.fonts, key(Key::Left)), Some((id, Message::Select)));
    assert_eq!(selected(&panel), Some(1));
    assert_eq!(panel.event(&screen.fonts, key(Key::Left)), Some((id, Message::Change)));
    assert_eq!((open(&panel, 1), selected(&panel)), (false, Some(1)));
    panel.event(&screen.fonts, key(Key::Left));
    panel.event(&screen.fonts, key(Key::Left));
    assert_eq!((open(&panel, 0), selected(&panel)), (false, Some(0)));
    assert_eq!(panel.event(&screen.fonts, key(Key::Left)), None);
    // → は開く。開いていれば最初の子へ。子のない行では何もしない
    assert_eq!(panel.event(&screen.fonts, key(Key::Right)), Some((id, Message::Change)));
    assert_eq!(panel.event(&screen.fonts, key(Key::Right)), Some((id, Message::Select)));
    assert_eq!(selected(&panel), Some(1));
    // ↑↓ は見えている行を動く（閉じた「写真」の中は飛ばす）
    panel.event(&screen.fonts, key(Key::Down));
    assert_eq!(selected(&panel), Some(3));
    assert_eq!(panel.event(&screen.fonts, key(Key::Right)), None);
    panel.event(&screen.fonts, key(Key::End));
    assert_eq!(selected(&panel), Some(5));
    assert_eq!(panel.event(&screen.fonts, key(Key::Down)), None);
    panel.event(&screen.fonts, key(Key::Home));
    assert_eq!(selected(&panel), Some(0));
    // Enter は既定のボタンへ
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((ok, Message::Click)));
}

#[test]
fn tree_scrolls_when_rows_do_not_fit() {
    let Some(mut screen) = Screen::new(100) else { return };
    // 3 行ぶんの高さ。行は 5 つ
    let (mut panel, id, _) = tree(&screen, 62);
    let top = |panel: &Panel| panel.get::<Tree>(id).unwrap().top();
    screen.paint(&mut panel, true);
    assert_eq!(screen.pixel(152, 52), skin::TRACK);
    panel.focus(&screen.fonts, id);
    panel.event(&screen.fonts, key(Key::End));
    assert_eq!(top(&panel), 2);
    panel.event(&screen.fonts, Event::Wheel(at(50, 30), -1));
    assert_eq!(top(&panel), 0);
    // スクロールバーの下の矢印
    panel.event(&screen.fonts, down(152, 67));
    panel.event(&screen.fonts, up(152, 67));
    assert_eq!(top(&panel), 1);
    // 呼ぶ側から選ぶと、そこまで開いて、見える所へ送る
    panel.event(&screen.fonts, key(Key::Home));
    panel.get_mut::<Tree>(id).unwrap().select(5);
    screen.paint(&mut panel, false);
    assert_eq!(screen.pixel(12, 11 + 50), skin::SELECT);
    panel.event(&screen.fonts, Event::Tick(1));
    assert_eq!(top(&panel), 2);
    // 閉じて行が収まれば、スクロールバーは消える
    panel.event(&screen.fonts, key(Key::Home));
    panel.event(&screen.fonts, key(Key::Left));
    screen.paint(&mut panel, false);
    assert_eq!((top(&panel), screen.pixel(152, 52)), (0, skin::CONTENT));
}

fn dot() -> Icon {
    Icon { width: 16, height: 16, pixels: vec![0xff00_0000 | skin::ACCENT; 256] }
}

#[test]
fn tool_button_clicks_without_taking_focus() {
    let Some(mut screen) = Screen::new(100) else { return };
    let mut panel = Panel::new(screen.look, skin::FACE);
    let tool = panel.add(Rect::new(10, 10, 24, 22), ToolButton::new(dot()));
    let mut off = ToolButton::new(dot());
    off.disabled = true;
    let off = panel.add(Rect::new(36, 10, 24, 22), off);
    let field = panel.add(Rect::new(10, 40, 100, 22), TextField::new(""));
    panel.focus(&screen.fonts, field);
    assert_eq!(panel.event(&screen.fonts, down(20, 20)), None);
    screen.paint(&mut panel, true);
    assert_eq!(
        (screen.pixel(22, 10), screen.pixel(12, 20), screen.pixel(22, 13)),
        (skin::LINE, skin::BUTTON_DOWN, skin::BUTTON_DOWN)
    );
    assert_eq!(panel.event(&screen.fonts, up(20, 20)), Some((tool, Message::Click)));
    assert_eq!(panel.focused(), Some(field));
    panel.event(&screen.fonts, key(Key::Tab));
    assert_eq!(panel.focused(), Some(field));
    // 枠と面は、ポインターが乗っている間だけ
    screen.paint(&mut panel, false);
    assert_eq!(
        (screen.pixel(22, 10), screen.pixel(12, 20), screen.pixel(22, 13)),
        (skin::LINE, skin::BUTTON, skin::ACCENT)
    );
    panel.event(&screen.fonts, Event::Move(at(300, 200)));
    screen.paint(&mut panel, false);
    assert_eq!((screen.pixel(22, 10), screen.pixel(12, 20)), (skin::FACE, skin::FACE));
    // 無効なら押せない
    panel.event(&screen.fonts, down(46, 20));
    assert_eq!(panel.event(&screen.fonts, up(46, 20)), None);
    let _ = off;
}

#[test]
fn progress_and_status_bar_only_show() {
    let Some(mut screen) = Screen::new(100) else { return };
    let mut panel = Panel::new(screen.look, skin::FACE);
    let progress = panel.add(Rect::new(10, 10, 150, 16), Progress::new(3, 10));
    panel.add(Rect::new(0, 277, 400, 23), StatusBar::new(&["5 個の項目", "1 個を選択"]));
    panel.event(&screen.fonts, key(Key::Tab));
    panel.event(&screen.fonts, down(50, 18));
    assert_eq!(panel.focused(), None);
    screen.paint(&mut panel, true);
    // 枠の内側 148px の 3 割
    assert_eq!(
        (screen.pixel(30, 18), screen.pixel(54, 18), screen.pixel(55, 18)),
        (skin::ACCENT, skin::ACCENT, skin::CONTENT)
    );
    assert_eq!((screen.pixel(30, 11), screen.pixel(100, 11)), (skin::PROGRESS_TOP, skin::FIELD_TOP));
    panel.get_mut::<Progress>(progress).unwrap().value = 20;
    screen.paint(&mut panel, false);
    assert_eq!(
        (screen.pixel(150, 18), screen.pixel(158, 18), screen.pixel(159, 18)),
        (skin::ACCENT, skin::ACCENT, skin::LINE)
    );
    // ステータスバー：上に線。右の欄は字の幅で右に寄る
    assert_eq!((screen.pixel(200, 277), screen.pixel(200, 278)), (skin::BAR_LINE, skin::FACE));
    let ink = |from: i32, to: i32| (278..300).any(|y| (from..to).any(|x| screen.pixel(x, y) != skin::FACE));
    assert_eq!((ink(10, 100), ink(150, 300), ink(330, 390), ink(390, 400)), (true, false, true, false));
}

#[test]
fn tip_shows_after_resting_and_leaves_nothing_behind() {
    let Some(mut screen) = Screen::new(100) else { return };
    let mut panel = Panel::new(screen.look, skin::FACE);
    let tool = panel.add(Rect::new(10, 10, 24, 22), ToolButton::new(dot()));
    let below = panel.add(Rect::new(10, 40, 72, 22), Button::new("OK"));
    let corner = panel.add(Rect::new(370, 270, 24, 22), ToolButton::new(dot()));
    panel.set_tip(tool, "戻る");
    panel.set_tip(corner, "新しいフォルダー");
    let shown = |screen: &Screen| screen.pixel(10, 36) == skin::MENU_LINE;
    panel.event(&screen.fonts, Event::Tick(0));
    screen.paint(&mut panel, true);
    // 乗ってから 0.5 秒で、部品のすぐ下に出る
    panel.event(&screen.fonts, Event::Move(at(20, 20)));
    panel.event(&screen.fonts, Event::Tick(499));
    screen.paint(&mut panel, false);
    let before = screen.pixels.clone();
    assert!(!shown(&screen));
    panel.event(&screen.fonts, Event::Tick(500));
    screen.paint(&mut panel, false);
    assert_eq!(
        (screen.pixel(10, 36), screen.pixel(11, 37), screen.pixel(10, 57), screen.pixel(10, 35)),
        (skin::MENU_LINE, skin::CONTENT, skin::MENU_LINE, skin::FACE)
    );
    // 同じ部品の上で動いても消えない。下の部品を描き直しても、上に残る
    panel.event(&screen.fonts, Event::Move(at(22, 22)));
    panel.get_mut::<Button>(below).unwrap();
    screen.paint(&mut panel, false);
    assert_eq!((shown(&screen), screen.pixel(11, 45)), (true, skin::CONTENT));
    // 押すと消えて、跡は残らない。乗り直すまで出ない
    panel.event(&screen.fonts, down(22, 22));
    panel.event(&screen.fonts, up(22, 22));
    panel.event(&screen.fonts, Event::Tick(2000));
    screen.paint(&mut panel, false);
    assert!(screen.pixels == before);
    panel.event(&screen.fonts, Event::Move(at(300, 200)));
    panel.event(&screen.fonts, Event::Move(at(20, 20)));
    panel.event(&screen.fonts, Event::Tick(2499));
    screen.paint(&mut panel, false);
    assert!(!shown(&screen));
    panel.event(&screen.fonts, Event::Tick(2500));
    screen.paint(&mut panel, false);
    assert!(shown(&screen));
    // キーでも、別の部品へ移っても消える
    panel.event(&screen.fonts, key(Key::Tab));
    screen.paint(&mut panel, false);
    assert!(!shown(&screen));
    panel.event(&screen.fonts, Event::Move(at(300, 200)));
    panel.event(&screen.fonts, Event::Move(at(20, 20)));
    panel.event(&screen.fonts, Event::Tick(3100));
    panel.event(&screen.fonts, Event::Move(at(380, 280)));
    screen.paint(&mut panel, false);
    assert!(!shown(&screen));
    // 画面の端では、中に収まるように上・左へずれる
    panel.event(&screen.fonts, Event::Tick(3600));
    screen.paint(&mut panel, false);
    assert_eq!(
        (screen.pixel(399, 244), screen.pixel(399, 265), screen.pixel(399, 266)),
        (skin::MENU_LINE, skin::MENU_LINE, skin::FACE)
    );
}

// 入力欄・「削除」ボタン・画面の中央の進み具合の棒。「削除」が出すダイアログは「削除」(1) と「キャンセル」(2、既定)
struct Asking {
    panel: Panel,
    field: Id,
    delete: Id,
    progress: Id,
    window: Rect, // ダイアログの枠
    yes: Point,   // 「削除」の中央
    close: Rect,  // 閉じるボタン
}

fn ask(screen: &Screen, panel: &mut Panel, owner: Id) -> Rect {
    let choices = [Choice::new("削除", 1), Choice::new("キャンセル", 2).default().cancel()];
    let dialog = Dialog::new(&screen.fonts, screen.look, "削除", None, "「写真」を削除しますか？", &choices);
    let size = dialog.size();
    panel.dialog(&screen.fonts, owner, dialog);
    Rect::new((WIDTH as i32 - size.w) / 2, (HEIGHT as i32 - size.h) / 2, size.w, size.h)
}

fn asking(screen: &mut Screen) -> Asking {
    let mut panel = Panel::new(screen.look, skin::FACE);
    let field = panel.add(Rect::new(10, 10, 120, 22), TextField::new("abc"));
    let delete = panel.add(Rect::new(10, 40, 72, 22), Button::new("削除"));
    let progress = panel.add(Rect::new(180, 140, 40, 16), Progress::new(1, 10));
    // フォーカスは入力欄、キーボードで操作中
    panel.event(&screen.fonts, key(Key::Tab));
    screen.paint(&mut panel, true);
    let window = ask(screen, &mut panel, delete);
    let cancel = Button::new("キャンセル").size(&screen.fonts, screen.look).w;
    let yes = at(window.right() - 1 - 12 - cancel - 8 - 36, window.bottom() - 1 - 12 - 11);
    let close = Rect::new(window.right() - 1 - 3 - 20, window.y + 1 + 3, 20, 18);
    Asking { panel, field, delete, progress, window, yes, close }
}

#[test]
fn dialog_blocks_the_panel_until_answered() {
    let Some(mut screen) = Screen::new(100) else { return };
    let before = {
        let Asking { mut panel, .. } = asking(&mut screen);
        panel.event(&screen.fonts, key(Key::Escape));
        screen.paint(&mut panel, false);
        screen.pixels.clone()
    };
    let Asking { mut panel, field, delete, progress, window, .. } = asking(&mut screen);
    assert!(panel.dialog_open());
    screen.paint(&mut panel, false);
    // 枠・明るい線・タイトルバー・面。画面の中央に出る
    let (x, y) = (window.x, window.y);
    assert_eq!(
        (
            screen.pixel(x + 20, y),
            screen.pixel(x + 20, y + 1),
            screen.pixel(x + 4, y + 12),
            screen.pixel(x + 4, y + 40)
        ),
        (skin::WINDOW_LINE, skin::WINDOW_RING, skin::TITLE, skin::FACE)
    );
    assert_eq!(
        (screen.pixel(x + 20, window.bottom() - 1), screen.pixel(x + 20, window.bottom())),
        (skin::WINDOW_LINE, skin::FACE)
    );
    let shown = screen.pixels.clone();
    // 下の部品には、マウスもキーも届かない
    panel.event(&screen.fonts, down(20, 50));
    assert_eq!(panel.event(&screen.fonts, up(20, 50)), None);
    panel.event(&screen.fonts, down(60, 20));
    panel.event(&screen.fonts, up(60, 20));
    panel.event(&screen.fonts, key(Key::Char('x')));
    assert_eq!(
        (panel.get::<TextField>(field).unwrap().text(), panel.focused(), panel.dialog_open()),
        ("abc", Some(field), true)
    );
    // 下の部品を描き直しても、ダイアログは上に同じ絵で残る
    panel.get_mut::<Progress>(progress).unwrap().value = 9;
    screen.paint(&mut panel, false);
    assert!(screen.pixels == shown);
    // 既定のボタン（キャンセル）にフォーカスがあり、Enter で押される。答えは出した部品へ届く
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((delete, Message::Answer(2))));
    assert_eq!((panel.dialog_open(), panel.focused()), (false, Some(field)));
    // 閉じた跡は残らない（Esc で閉じたときと同じ絵）
    panel.get_mut::<Progress>(progress).unwrap().value = 1;
    screen.paint(&mut panel, false);
    assert!(screen.pixels == before);
    // 閉じれば、下の部品はまた使える
    panel.event(&screen.fonts, key(Key::Char('x')));
    assert_eq!(panel.get::<TextField>(field).unwrap().text(), "x");
}

#[test]
fn dialog_answers_with_mouse_and_keys() {
    let Some(mut screen) = Screen::new(100) else { return };
    let Asking { mut panel, delete, yes, close, window, .. } = asking(&mut screen);
    // ボタンを押す
    panel.event(&screen.fonts, Event::Down(yes, Mouse::Left, NONE));
    assert_eq!(panel.event(&screen.fonts, Event::Up(yes, Mouse::Left)), Some((delete, Message::Answer(1))));
    // 閉じるボタンと Esc は、キャンセルと同じ
    assert_eq!(ask(&screen, &mut panel, delete), window);
    screen.paint(&mut panel, false);
    let inside = at(close.x + 2, close.y + 9);
    assert_eq!(screen.pixel(inside.x, inside.y), skin::CLOSE);
    panel.event(&screen.fonts, Event::Move(inside));
    screen.paint(&mut panel, false);
    assert_eq!(screen.pixel(inside.x, inside.y), skin::CLOSE_HOT);
    panel.event(&screen.fonts, Event::Down(inside, Mouse::Left, NONE));
    screen.paint(&mut panel, false);
    assert_eq!(screen.pixel(inside.x, inside.y), skin::CLOSE_DOWN);
    assert_eq!(panel.event(&screen.fonts, Event::Up(inside, Mouse::Left)), Some((delete, Message::Answer(2))));
    ask(&screen, &mut panel, delete);
    assert_eq!(panel.event(&screen.fonts, key(Key::Escape)), Some((delete, Message::Answer(2))));
    // ← と Tab でボタンを移る。フォーカスのあるボタンが Enter と Space で押される
    ask(&screen, &mut panel, delete);
    panel.event(&screen.fonts, key(Key::Left));
    assert_eq!(panel.event(&screen.fonts, key(Key::Enter)), Some((delete, Message::Answer(1))));
    ask(&screen, &mut panel, delete);
    panel.event(&screen.fonts, key(Key::Tab));
    panel.event(&screen.fonts, key(Key::Tab));
    panel.event(&screen.fonts, key(Key::Tab));
    panel.event(&screen.fonts, key(Key::Char(' ')));
    assert_eq!(panel.event(&screen.fonts, Event::KeyUp(Key::Char(' '))), Some((delete, Message::Answer(1))));
    // ウィンドウが前面でなくなると、タイトルバーは灰色
    ask(&screen, &mut panel, delete);
    panel.event(&screen.fonts, Event::Blur);
    screen.paint(&mut panel, false);
    assert_eq!(
        (screen.pixel(window.x + 4, window.y + 12), screen.pixel(inside.x, inside.y)),
        (skin::TITLE_OFF, skin::CLOSE_OFF)
    );
}

#[test]
fn glass_hover_fades_without_changing_the_hit_area() {
    let Some(mut screen) = Screen::new(100) else { return };
    let mut panel = Panel::new(screen.look, skin::FACE);
    panel.add(Rect::new(10, 10, 75, 22), Button::new("OK"));
    let stroke = |screen: &Screen| screen.pixel(45, 10);
    panel.event(&screen.fonts, Event::Tick(0));
    panel.event(&screen.fonts, Event::Move(at(40, 20)));
    for time in [50, 100, 175, 250] {
        panel.event(&screen.fonts, Event::Tick(time));
        screen.paint(&mut panel, false);
        match time {
            100 => {
                assert_eq!(stroke(&screen), skin::ACCENT);
                panel.event(&screen.fonts, Event::Move(at(85, 20)));
            }
            250 => assert_eq!(stroke(&screen), skin::LINE),
            _ => {
                assert_ne!(stroke(&screen), skin::LINE);
                assert_ne!(stroke(&screen), skin::ACCENT);
            }
        }
    }
}

#[test]
fn changing_appearance_repaints_controls_in_place() {
    let Some(mut screen) = Screen::new(100) else { return };
    let mut panel = Panel::new(screen.look, skin::FACE);
    panel.add(Rect::new(10, 10, 75, 22), Button::new("OK"));
    panel.add(Rect::new(10, 40, 90, 20), Checkbox::new("Glass", true));
    screen.paint(&mut panel, true);
    let bevel = screen.pixel(19, 13);
    let mark = screen.pixel(16, 43);
    panel.set_appearance(0x50);
    screen.paint(&mut panel, false);
    assert_ne!(mark, screen.pixel(16, 43));
    assert_ne!(bevel, screen.pixel(19, 13));
    panel.set_appearance(0);
    screen.paint(&mut panel, false);
    assert_eq!((mark, bevel), (screen.pixel(16, 43), screen.pixel(19, 13)));
}
