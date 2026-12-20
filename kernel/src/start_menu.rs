// Kingy ボタンで開くスタートメニュー。
// 画面の上に重ねる表示（graphics::show_overlay）なので、下のウィンドウが描き直されても消えない。
// 開いている間は、キーをホームのタスク（カーネル）が受け取る。打った字は検索欄に入り、名前に合うアプリを左の列に出す
//
// 固定するアプリと、最近開いたアプリは USB メモリの system/config/start.ini に書く
//
//   pinned=browser,explorer,chat
//   recent=memo,player

use crate::{app_menu, config, desktop::{self, round}, dictionary, disk, font, graphics::{self, color, Rect}, ime::{self, Ime}, kbmp, keyboard::{self, Key}, language, launcher, log, process, system_ui, timer};

const CONFIG: &[u8] = b"system/config/start.ini";
const DEFAULT_PINNED: [&[u8]; 3] = [b"webtraveler", b"explorer", b"chat"];

// 寸法
const WIDTH: usize = 420; // 右の列に「タスクマネージャー」が入る幅
const HEIGHT: usize = 420;
const PADDING: usize = 6;
const LEFT: usize = 236;  // 左の列の幅
const ROW: usize = 36;    // アプリの行（32 のアイコン）
const SMALL_ROW: usize = 22; // すべてのアプリの行（16 のアイコン）
const SEP: usize = 8;     // 左の列の区切り
const PLACE: usize = 24;  // 右の列の行
const PLACE_SEP: usize = 10;
const PICTURE: usize = 48;
const BUTTON: usize = 22;
const MORE: usize = 18;   // 電源の右の三角
const FIELD: usize = 22; // 検索欄
const MAX_QUERY: usize = 96;

// 色
const OUTLINE: u32 = 0x14161A;
const FACE: u32 = 0x2460B9;
const LIGHT: u32 = 0x4F84D6;
const DARK: u32 = 0x1B4C96;
const PANEL_LINE: u32 = 0x143A75;
const WHITE: u32 = 0xFFFFFF;
const SELECTED: u32 = 0x2460B9;
const SELECTED_DOWN: u32 = 0x1B4C96;
const SEP_LINE: u32 = 0xB9BEC7;
const FIELD_LINE: u32 = 0x8A909B;
const FIELD_TOP: u32 = 0xD5D9DF;
// バーのタスクと同じ。面・枠・上端の線
const KEY_FACE: [u32; 3] = [0x3A76CF, 0x143A75, 0x6A9BE3];
const KEY_HOT: [u32; 3] = [0x4F8AE0, 0x143A75, 0x6A9BE3];
const KEY_DOWN: [u32; 3] = [0x1B4C96, 0x0F2D5C, 0x143A75];

// 右上の絵に、何も選んでいないときに出す金魚（16 × 12 を 2 倍で描く。0 は透明。地の色 KEY_FACE[0] と混ぜてある）
const KINGY: [[u32; 16]; 12] = [
    [0, 0, 0, 0, 0, 0, 0x4271C3, 0x4370C0, 0, 0, 0, 0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0x3E73C8, 0x6B527A, 0x964143, 0xA84C43, 0x5A609A, 0, 0, 0, 0, 0, 0, 0],
    [0, 0, 0x4170C2, 0x674E74, 0x934346, 0xAA514A, 0xAA4C47, 0x913E43, 0x7B4158, 0x3D73C8, 0, 0, 0, 0x5460A0, 0x645383, 0x4270C1],
    [0, 0, 0x78435A, 0xD27156, 0xF9895E, 0xF67F58, 0xF16C4F, 0xEC5E47, 0xBD4D45, 0x734660, 0x3D73CA, 0x4E65AC, 0x7E435A, 0xBE634C, 0xAE5045, 0x5461A0],
    [0, 0x575D96, 0xB44D46, 0xF18864, 0xC45648, 0xED5E47, 0xED5E47, 0xED5E47, 0xED5E47, 0xBB4D45, 0x774157, 0xA75049, 0xEB975F, 0xF89C5D, 0x93464E, 0x3E73C8],
    [0x446CBA, 0x7E3F50, 0xDE5946, 0xA1554F, 0x613740, 0xE05946, 0xD95546, 0xEA5D47, 0xED5E47, 0xEB5D47, 0x974043, 0xDA8558, 0xF3834B, 0xBA5845, 0x5C5A91, 0],
    [0x4F63A4, 0x9B4345, 0xF78A60, 0xE3644C, 0xCF5545, 0xEA5D47, 0xDF684D, 0xCB5548, 0xE45A47, 0xE85C47, 0x994143, 0xC65845, 0xF07844, 0xC15B45, 0x60578B, 0],
    [0, 0x63517E, 0xDE8E66, 0xFEA770, 0xF57F59, 0xEC6249, 0xD05246, 0xCE5347, 0xDE5746, 0xAB4744, 0x7E4155, 0xB24D46, 0xDC5D47, 0xE96D45, 0x974549, 0x4071C5],
    [0, 0x436FBE, 0x8C4A50, 0xE9976A, 0xFFAD73, 0xFFAC73, 0xFC9F6C, 0xEC644B, 0xB14944, 0x6B4C6F, 0, 0x595D98, 0x8F414D, 0xC05246, 0xB65445, 0x5461A1],
    [0, 0, 0x476BB4, 0x744660, 0xA0534D, 0xB36152, 0xA94D48, 0x8D3C43, 0x66517A, 0, 0, 0, 0x3E72C6, 0x5E578D, 0x71496D, 0x456DBC],
    [0, 0, 0, 0, 0x456DBB, 0x53619E, 0x8A434F, 0xB15045, 0x695784, 0, 0, 0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0, 0, 0x3D74CA, 0x4E68AD, 0x3F73C8, 0, 0, 0, 0, 0, 0, 0],
];

// 左の列の行
#[derive(Clone, Copy, PartialEq)]
enum Row {
    App(usize),
    Sep,
}

// 右の列の行。開くアプリと、渡す引数
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Open(usize, &'static [u8], &'static [u8]), // アプリ, 名前, 引数
    Sep,
}

// 押せるもの
#[derive(Clone, Copy, PartialEq)]
enum Item {
    Row(usize),   // ROWS の番号
    All,          // すべてのアプリ / 戻る
    Place(usize), // PLACES の番号
    Shutdown,
    More,
    Restart,
}

const MAX_ROWS: usize = 64;
const MAX_PINNED: usize = 8;
const MAX_RECENT: usize = 8;
const MAX_PLACES: usize = 8;

static mut OPEN: bool = false;
static mut REQUESTED: bool = false; // Super キーで開け閉めする（描くのは、ホームのタスク）
static mut ALL: bool = false;       // すべてのアプリを出している
static mut FIRST: usize = 0;        // すべてのアプリの、いちばん上に出している行
static mut POWER: bool = false;     // 電源の選択肢を出している
static mut HOT: Option<Item> = None;  // 選んでいるもの（ポインターかキー）
static mut DOWN: Option<Item> = None; // 押し始めたもの。同じものの上で離したら実行する
static mut ROWS: [Row; MAX_ROWS] = [Row::Sep; MAX_ROWS];
static mut ROW_COUNT: usize = 0;
static mut PLACES: [Place; MAX_PLACES] = [Place::Sep; MAX_PLACES];
static mut PLACE_COUNT: usize = 0;
static mut LOADED: bool = false;
static mut PINNED: [usize; MAX_PINNED] = [0; MAX_PINNED];
static mut PINNED_LEN: usize = 0;
static mut RECENT: [usize; MAX_RECENT] = [0; MAX_RECENT];
static mut RECENT_LEN: usize = 0;
static mut QUERY: [u8; MAX_QUERY] = [0; MAX_QUERY]; // 検索欄の字（日本語入力の未確定の字も含む）
static mut QUERY_LEN: usize = 0;
static mut IME: Ime = Ime::new(lookup, convert_sentence);
static mut CARET_SINCE: u64 = 0; // 入力する位置の棒が点き始めた時刻。0.5 秒ごとに点いたり消えたりする
static mut CARET_ON: bool = true;   // 画面に出ている棒が点いている

pub fn is_open() -> bool {
    unsafe { OPEN }
}

// キーボードの割り込みから呼ぶ
pub fn request() {
    unsafe { REQUESTED = true };
}

pub fn take_request() -> bool {
    unsafe { core::mem::replace(&mut *(&raw mut REQUESTED), false) }
}

pub fn toggle() {
    if is_open() { close() } else { open() }
}

fn open() {
    if is_open() || system_ui::booting() || system_ui::is_crushed() || process::confirming() || crate::log_view::is_open() {
        return;
    }
    app_menu::close();
    if desktop::end_fullscreen() {
        process::redraw();
    }
    launcher::refresh();
    load();
    unsafe {
        OPEN = true;
        ALL = false;
        FIRST = 0;
        POWER = false;
        HOT = None;
        DOWN = None;
        QUERY_LEN = 0;
        (*(&raw mut IME)).reset();
        CARET_SINCE = timer::ticks();
    }
    fill_rows();
    fill_places();
    keyboard::clear(); // ここからのキーは、ホームのタスクが読む
    show(draw_all);
    system_ui::redraw_bar();
}

pub fn close() {
    if !is_open() {
        return;
    }
    unsafe {
        OPEN = false;
        DOWN = None;
    }
    if app_menu::in_start() {
        app_menu::forget();
    }
    graphics::hide_overlay();
    keyboard::clear(); // 前にいるアプリに、今のキーの状態を渡す
    system_ui::redraw_bar();
}

// 画面の大きさが変わって、重ねた表示が捨てられたとき
pub fn discard() {
    unsafe { OPEN = false };
}

// 右クリックのメニューを出していれば、いちばん上に描く
pub fn show(draw: impl FnOnce()) {
    let f = frame();
    graphics::show_overlay(f.x, f.y, f.w, f.h, || {
        draw();
        if app_menu::in_start() {
            app_menu::draw();
        }
    });
}

pub fn redraw() {
    show(draw_all);
}

// ---------- 固定するアプリと最近開いたアプリ ----------

// 起動のときと、開くときに呼ぶ
pub fn load() {
    if unsafe { LOADED } || launcher::fs().is_none() {
        return;
    }
    unsafe { LOADED = true };
    let mut text = [0; 512];
    let text = launcher::fs().and_then(|fs| disk::locked(|| config::read(fs, CONFIG, &mut text))).unwrap_or_default();
    let pinned = unsafe { &mut *(&raw mut PINNED) };
    let len = match config::value(text, b"pinned") {
        Some(list) => parse(list, pinned),
        None => {
            let mut len = 0;
            for app in DEFAULT_PINNED.iter().filter_map(|name| launcher::index(name)) {
                pinned[len] = app;
                len += 1;
            }
            len
        }
    };
    unsafe { PINNED_LEN = len };
    let recent = unsafe { &mut *(&raw mut RECENT) };
    unsafe { RECENT_LEN = config::value(text, b"recent").map_or(0, |list| parse(list, recent)) };
}

// a,b,c をアプリの番号にする。ないアプリは飛ばす
fn parse(list: &[u8], out: &mut [usize]) -> usize {
    let mut len = 0;
    for name in list.split(|&b| b == b',') {
        if let Some(app) = launcher::index(name.trim_ascii()).filter(|app| !out[..len].contains(app)) {
            if len == out.len() {
                break;
            }
            out[len] = app;
            len += 1;
        }
    }
    len
}

pub fn pinned() -> &'static [usize] {
    unsafe { &(&*(&raw const PINNED))[..PINNED_LEN] }
}

pub fn pin_full() -> bool {
    pinned().len() == MAX_PINNED
}

// 固定していれば外し、していなければ末尾に固定する
pub fn toggle_pin(app: usize) {
    let pinned = unsafe { &mut *(&raw mut PINNED) };
    let len = unsafe { PINNED_LEN };
    match pinned[..len].iter().position(|&a| a == app) {
        Some(at) => {
            pinned.copy_within(at + 1..len, at);
            unsafe { PINNED_LEN = len - 1 };
        }
        None if len < MAX_PINNED => {
            pinned[len] = app;
            unsafe { PINNED_LEN = len + 1 };
        }
        None => return,
    }
    save();
    if is_open() {
        unsafe {
            HOT = None;
            DOWN = None;
        }
        fill_rows();
        redraw();
    }
    system_ui::redraw_bar();
}

fn recent() -> &'static [usize] {
    unsafe { &(&*(&raw const RECENT))[..RECENT_LEN] }
}

// 開いたアプリを、最近開いたアプリの先頭にする
fn remember(app: usize) {
    if pinned().contains(&app) || recent().first() == Some(&app) {
        return;
    }
    let recent = unsafe { &mut *(&raw mut RECENT) };
    let len = unsafe { RECENT_LEN };
    let at = recent[..len].iter().position(|&a| a == app).unwrap_or(len.min(MAX_RECENT - 1));
    recent.copy_within(0..at, 1);
    recent[0] = app;
    unsafe { RECENT_LEN = (len + (at == len) as usize).min(MAX_RECENT) };
    save();
}

fn save() {
    let mut text = [0; 512];
    let mut len = 0;
    let mut put = |part: &[u8]| {
        if let Some(dst) = text.get_mut(len..len + part.len()) {
            dst.copy_from_slice(part);
            len += part.len();
        }
    };
    for (key, apps) in [(&b"pinned="[..], pinned()), (b"recent=", recent())] {
        put(key);
        for (i, &app) in apps.iter().enumerate() {
            if i > 0 {
                put(b",");
            }
            put(launcher::name(app));
        }
        put(b"\n");
    }
    if launcher::fs().and_then(|fs| disk::locked(|| fs.write_file(CONFIG, &text[..len]))).is_none() {
        log::line(&[log::Part::Text(b"start: could not save "), log::Part::Text(CONFIG)]);
    }
}

// ---------- 中身 ----------

fn rows() -> &'static [Row] {
    unsafe { &(&*(&raw const ROWS))[..ROW_COUNT] }
}

fn places() -> &'static [Place] {
    unsafe { &(&*(&raw const PLACES))[..PLACE_COUNT] }
}

// 固定したアプリ、区切り、最近開いたアプリ（入るだけ）。すべてのアプリなら名前の順
fn fill_rows() {
    let rows = unsafe { &mut *(&raw mut ROWS) };
    let mut len = 0;
    if small() {
        let query = query();
        for app in (0..launcher::len()).filter(|&app| launcher::visible(app) && (matches(launcher::title(app), query) || matches(launcher::name(app), query))) {
            if len == MAX_ROWS {
                break;
            }
            let at = rows[..len].iter().position(|row| matches!(row, Row::App(other) if launcher::title(*other) > launcher::title(app))).unwrap_or(len);
            rows.copy_within(at..len, at + 1);
            rows[at] = Row::App(app);
            len += 1;
        }
    } else {
        let mut room = list_area().h;
        for &app in pinned() {
            rows[len] = Row::App(app);
            len += 1;
            room = room.saturating_sub(ROW);
        }
        let recent = recent().iter().filter(|&&app| !pinned().contains(&app) && app < launcher::len());
        let fits = room.saturating_sub(if len > 0 { SEP } else { 0 }) / ROW;
        for (i, &app) in recent.take(fits).enumerate() {
            if i == 0 && len > 0 {
                rows[len] = Row::Sep;
                len += 1;
            }
            rows[len] = Row::App(app);
            len += 1;
        }
    }
    unsafe { ROW_COUNT = len };
}

// USB メモリ・ダウンロード（エクスプローラーで開く）、区切り、設定・タスクマネージャー・OS アップデート
fn fill_places() {
    let places = unsafe { &mut *(&raw mut PLACES) };
    let mut len = 0;
    let mut add = |place: Place| {
        let after_sep = len == 0 || places[len - 1] == Place::Sep;
        if place != Place::Sep || !after_sep {
            places[len] = place;
            len += 1;
        }
    };
    if let Some(explorer) = launcher::index(b"explorer") {
        add(Place::Open(explorer, language::text(b"USB drive", "USB メモリ".as_bytes()), b""));
        add(Place::Open(explorer, language::text(b"Downloads", "ダウンロード".as_bytes()), b"downloads"));
    }
    add(Place::Sep);
    for name in [&b"settings"[..], b"taskmgr", b"sysinfo"] {
        if let Some(app) = launcher::index(name) {
            add(Place::Open(app, launcher::title(app), b""));
        }
    }
    if len > 0 && places[len - 1] == Place::Sep {
        len -= 1;
    }
    unsafe { PLACE_COUNT = len };
}

// ---------- 検索 ----------

fn query() -> &'static [u8] {
    unsafe { &(&*(&raw const QUERY))[..QUERY_LEN] }
}

fn searching() -> bool {
    !query().trim_ascii().is_empty()
}

// 左の列を、16 のアイコンの小さい行で出す（すべてのアプリか、検索の結果）
fn small() -> bool {
    (unsafe { ALL }) || searching()
}

// 大文字と小文字、ひらがなとカタカナを区別しない
fn fold(c: char) -> char {
    match c {
        'ぁ'..='ゖ' => char::from_u32(c as u32 + 0x60).unwrap_or(c),
        _ => c.to_ascii_lowercase(),
    }
}

// text が query を含むか
fn matches(text: &[u8], query: &[u8]) -> bool {
    let (Ok(text), Ok(query)) = (core::str::from_utf8(text), core::str::from_utf8(query.trim_ascii())) else { return false };
    text.char_indices().any(|(at, _)| {
        let mut rest = text[at..].chars();
        query.chars().all(|q| rest.next().is_some_and(|t| fold(t) == fold(q)))
    })
}

// 日本語入力が引く辞書
fn lookup(reading: &[u8], index: usize, word: &mut [u8]) -> Option<usize> {
    let found = dictionary::lookup(launcher::fs()?, reading, index)?;
    word.get_mut(..found.len())?.copy_from_slice(found);
    Some(found.len())
}

fn convert_sentence(reading: &[u8], request: u64, out: &mut [u8]) -> Option<usize> {
    dictionary::convert(launcher::fs()?, reading, request, out)
}

fn caret_on() -> bool {
    (timer::ticks() - unsafe { CARET_SINCE }) / 500 % 2 == 0
}

// 入力する位置の棒を切り替える時が来たら、描き直す
pub fn blink() {
    if is_open() && caret_on() != unsafe { CARET_ON } {
        show(draw_search);
    }
}

// ---------- 場所 ----------

fn frame() -> Rect {
    // 下の線は、バーの上の線に重ねる
    Rect::new(0, (system_ui::bar_top() + 1).saturating_sub(HEIGHT), WIDTH, HEIGHT)
}

fn content() -> Rect {
    desktop::inset(frame(), 1 + PADDING)
}

fn panel() -> Rect {
    let c = content();
    Rect::new(c.x, c.y, LEFT, c.h)
}

fn search() -> Rect {
    let p = desktop::inset(panel(), 4);
    Rect::new(p.x + 1, p.bottom() - 1 - FIELD, p.w - 2, FIELD)
}

fn all_row() -> Rect {
    let p = desktop::inset(panel(), 4);
    Rect::new(p.x, search().y - 4 - SMALL_ROW, p.w, SMALL_ROW)
}

// 区切りの線（2 本）の上の行
fn all_sep_y() -> usize {
    all_row().y - 3 - 2
}

fn list_area() -> Rect {
    let p = desktop::inset(panel(), 4);
    Rect::new(p.x, p.y, p.w, all_sep_y() - 3 - p.y)
}

fn right() -> Rect {
    let c = content();
    Rect::new(c.x + LEFT + PADDING, c.y, c.w - LEFT - PADDING, c.h)
}

fn picture() -> Rect {
    let r = right();
    Rect::new(r.x + (r.w - PICTURE) / 2, r.y + 2, PICTURE, PICTURE)
}

fn more() -> Rect {
    let r = right();
    Rect::new(r.right() - MORE, r.bottom() - BUTTON, MORE, BUTTON)
}

// 右の列の幅いっぱい（右の三角を除く）
fn shutdown() -> Rect {
    let (r, m) = (right(), more());
    Rect::new(r.x, m.y, m.x + 1 - r.x, BUTTON)
}

// 再起動のボタン。シャットダウンと三角を合わせたボタンの上に、同じ幅で積む
fn popup() -> Rect {
    let (s, m) = (shutdown(), more());
    Rect::new(s.x, s.y - 4 - BUTTON, m.right() - s.x, BUTTON)
}

fn restart() -> Rect {
    popup()
}

fn shutdown_label() -> &'static [u8] {
    language::text(b"Shut down", "シャットダウン".as_bytes())
}

fn row_height(row: Row) -> usize {
    match row {
        Row::Sep => SEP,
        Row::App(_) if small() => SMALL_ROW,
        Row::App(_) => ROW,
    }
}

// 画面に出ている左の列の行と、その場所
fn visible_rows() -> impl Iterator<Item = (usize, Rect)> {
    let area = list_area();
    let first = if small() { unsafe { FIRST } } else { 0 };
    let mut y = area.y;
    rows().iter().enumerate().skip(first).map_while(move |(i, &row)| {
        let h = row_height(row);
        if y + h > area.bottom() {
            return None;
        }
        let rect = Rect::new(area.x, y, area.w, h);
        y += h;
        Some((i, rect))
    })
}

// すべてのアプリで、一度に出せる行の数
fn page() -> usize {
    (list_area().h / SMALL_ROW).max(1)
}

fn visible_places() -> impl Iterator<Item = (usize, Rect)> {
    let r = right();
    let mut y = picture().bottom() + 8;
    places().iter().enumerate().map(move |(i, &place)| {
        let h = if place == Place::Sep { PLACE_SEP } else { PLACE };
        let rect = Rect::new(r.x, y, r.w, h);
        y += h;
        (i, rect)
    })
}

fn rect_of(item: Item) -> Option<Rect> {
    match item {
        Item::Row(i) => visible_rows().find(|&(row, _)| row == i).map(|(_, rect)| rect),
        Item::All => Some(all_row()),
        Item::Place(i) => visible_places().find(|&(place, _)| place == i).map(|(_, rect)| rect),
        Item::Shutdown => Some(shutdown()),
        Item::More => Some(more()),
        Item::Restart => unsafe { POWER }.then(restart),
    }
}

fn item_at(x: usize, y: usize) -> Option<Item> {
    if unsafe { POWER } && popup().contains(x, y) {
        return restart().contains(x, y).then_some(Item::Restart);
    }
    let rows = visible_rows().find(|&(i, rect)| rect.contains(x, y) && rows()[i] != Row::Sep).map(|(i, _)| Item::Row(i));
    let places = || visible_places().find(|&(i, rect)| rect.contains(x, y) && places()[i] != Place::Sep).map(|(i, _)| Item::Place(i));
    rows.or_else(|| all_row().contains(x, y).then_some(Item::All))
        .or_else(places)
        .or_else(|| shutdown().contains(x, y).then_some(Item::Shutdown))
        .or_else(|| more().contains(x, y).then_some(Item::More))
}

// ---------- 描く ----------

fn paint(area: Rect, rgb: u32) {
    graphics::rect_rgb(area.x, area.y, area.w, area.h, rgb);
}

// 面・枠・上端の線で描く押しボタン（バーのタスクと同じ）。left / right は丸める側
fn key_face(area: Rect, colors: [u32; 3], left: bool, right: bool) {
    let [face, line, top] = colors;
    rounded(area, 3, line, left, right);
    let inner = desktop::inset(area, 1);
    rounded(inner, 2, top, left, right);
    rounded(Rect::new(inner.x, inner.y + 1, inner.w, inner.h - 1), 2, face, left, right);
}

// round の左右の片側だけ丸める版
fn rounded(area: Rect, radius: usize, rgb: u32, left: bool, right: bool) {
    for row in 0..radius {
        let gap = desktop::corner(radius, row);
        let (l, r) = (if left { gap } else { 0 }, if right { gap } else { 0 });
        paint(Rect::new(area.x + l, area.y + row, area.w - l - r, 1), rgb);
        paint(Rect::new(area.x + l, area.bottom() - 1 - row, area.w - l - r, 1), rgb);
    }
    paint(Rect::new(area.x, area.y + radius, area.w, area.h - 2 * radius), rgb);
}

// 右向き（back なら左向き）の 4 × 8 の三角
fn triangle(x: usize, y: usize, back: bool, color: u32) {
    for row in 0..8 {
        let w = row.min(7 - row) + 1;
        paint(Rect::new(if back { x + 4 - w } else { x }, y + row, w, 1), color);
    }
}

// 字の縦の位置。16 の字の墨は 3〜15 段目にあるので、その真ん中を area の真ん中に合わせる
fn text_y(area: Rect) -> usize {
    (area.y + area.h / 2).saturating_sub(9)
}

fn draw_all() {
    let f = frame();
    // 外側はバーと同じ青。上の角だけ丸め、上端に明るい線
    round(f, 4, OUTLINE, true, false);
    let inner = desktop::inset(f, 1);
    round(inner, 3, LIGHT, true, false);
    round(Rect::new(inner.x, inner.y + 1, inner.w, inner.h - 1), 3, FACE, true, false);
    // 左の列は白い面
    let p = panel();
    round(p, 3, PANEL_LINE, true, true);
    round(desktop::inset(p, 1), 2, WHITE, true, true);
    draw_list();
    let a = all_row();
    paint(Rect::new(a.x + 2, all_sep_y(), a.w - 4, 1), SEP_LINE);
    draw_item(Item::All);
    draw_search();
    draw_picture();
    for (i, rect) in visible_places() {
        if places()[i] == Place::Sep {
            paint(Rect::new(rect.x + 4, rect.y + 4, rect.w - 8, 1), DARK);
            paint(Rect::new(rect.x + 4, rect.y + 5, rect.w - 8, 1), LIGHT);
        } else {
            draw_item(Item::Place(i));
        }
    }
    draw_item(Item::Shutdown);
    draw_item(Item::More);
    if unsafe { POWER } {
        draw_popup();
    }
}

// 左の列の一覧（下の区切りより上）を描き直す
fn draw_list() {
    let area = list_area();
    paint(area, WHITE);
    for (i, rect) in visible_rows() {
        match rows()[i] {
            Row::Sep => paint(Rect::new(rect.x + 2, rect.y + 3, rect.w - 4, 1), SEP_LINE),
            Row::App(_) => draw_item(Item::Row(i)),
        }
    }
}

fn draw_popup() {
    draw_item(Item::Restart);
}

// 検索欄。空なら薄い字で案内。日本語を打っている間は、右端に「あ」
fn draw_search() {
    let field = search();
    paint(Rect::new(field.x - 1, field.y - 1, field.w + 2, field.h + 2), WHITE);
    round(field, 3, FIELD_LINE, true, true);
    let inner = desktop::inset(field, 1);
    round(inner, 2, FIELD_TOP, true, true);
    round(Rect::new(inner.x, inner.y + 1, inner.w, inner.h - 1), 2, WHITE, false, true);
    let (x, y) = (field.x + 6, text_y(field));
    let mark = ime::on().then_some("あ".as_bytes());
    let mark_width = mark.map_or(0, |m| font::fit(m, m.len(), usize::MAX, true).1 + 4);
    let room = field.w - 12 - mark_width - 2;
    let query = query();
    if let Some(mark) = mark {
        font::draw_small_text(field.right() - 6 - mark_width + 4, y, mark, color::GRAY);
    }
    if query.is_empty() {
        let hint = language::text(b"Search apps", "アプリを検索".as_bytes());
        let (len, _) = font::fit(hint, hint.len(), room, true);
        font::draw_small_text(x, y, &hint[..len], color::LIGHT_GRAY);
    }
    // 入りきらなければ、末尾が見えるように前を削る
    let mut first = 0;
    while font::fit(&query[first..], query.len() - first, usize::MAX, true).1 > room {
        first += 1;
        while first < query.len() && query[first] & 0xC0 == 0x80 {
            first += 1;
        }
    }
    let shown = &query[first..];
    font::draw_small_text(x, y, shown, color::BLACK);
    let width = |end: usize| font::fit(&query[first..end.max(first)], end.max(first) - first, usize::MAX, true).1;
    // 未確定の字に下線。選んでいる文節は太く
    let ime = unsafe { &*(&raw const IME) };
    let composing = query.len() - ime.shown();
    let underline = |start: usize, end: usize, thickness: usize| {
        let (start, end) = (start.max(first), end);
        if start < end {
            paint(Rect::new(x + width(start), field.bottom() - 3 - thickness, width(end) - width(start), thickness), 0x1A1C20);
        }
    };
    underline(composing, query.len(), 1);
    let selected = ime.selected();
    if let Some(range) = selected.clone() {
        underline(composing + range.start, composing + range.end, 2);
    }
    let on = caret_on();
    unsafe { CARET_ON = on };
    if on && selected.is_none() {
        paint(Rect::new(x + width(query.len()), field.y + 4, 1, field.h - 8), 0x1A1C20);
    }
}

// 右上の絵: 選んでいるもののアイコン。何も選んでいなければ金魚
fn draw_picture() {
    let pic = picture();
    paint(pic, FACE);
    key_face(pic, KEY_FACE, true, true);
    let app = match unsafe { HOT } {
        Some(Item::Row(i)) => match rows().get(i) {
            Some(Row::App(app)) => Some(*app),
            _ => None,
        },
        Some(Item::Place(i)) => match places().get(i) {
            Some(Place::Open(app, _, _)) => Some(*app),
            _ => None,
        },
        _ => None,
    };
    let (x, y) = (pic.x + (PICTURE - 32) / 2, pic.y + (PICTURE - 32) / 2);
    if let Some(icon) = app.and_then(launcher::icon) {
        kbmp::draw_kbmp(icon, x, y, 1, true);
        return;
    }
    for (row, pixels) in KINGY.iter().enumerate() {
        for (column, &rgb) in pixels.iter().enumerate() {
            if rgb != 0 {
                paint(Rect::new(x + 2 * column, y + 4 + 2 * row, 2, 2), rgb);
            }
        }
    }
}

fn draw_item(item: Item) {
    let Some(area) = rect_of(item) else { return };
    let (hot, down) = unsafe { (HOT == Some(item), DOWN == Some(item)) };
    let pressed = hot && down;
    let dy = pressed as usize;
    match item {
        Item::Row(i) => {
            let Row::App(app) = rows()[i] else { return };
            paint(area, WHITE);
            if hot {
                round(area, 3, if pressed { SELECTED_DOWN } else { SELECTED }, true, true);
            }
            let small = small();
            let (icon, icon_x, text_x) = if small {
                (launcher::small_icon(app), area.x + 8, area.x + 8 + 16 + 6)
            } else {
                (launcher::icon(app), area.x + 2, area.x + 2 + 32 + 8)
            };
            if let Some(icon) = icon {
                let y = area.y + (area.h - icon.height as usize) / 2 + dy;
                kbmp::draw_kbmp(icon, icon_x, y, 1, true);
            }
            let title = launcher::title(app);
            let (len, _) = font::fit(title, title.len(), area.right().saturating_sub(6 + text_x), true);
            font::draw_small_text(text_x, text_y(area) + dy, &title[..len], if hot { color::WHITE } else { color::BLACK });
        }
        Item::All => {
            paint(area, WHITE);
            if hot {
                round(area, 3, if pressed { SELECTED_DOWN } else { SELECTED }, true, true);
            }
            let (ink, rgb) = if hot { (color::WHITE, WHITE) } else { (color::BLACK, 0x1A1C20) };
            let back = unsafe { ALL } && !searching();
            triangle(area.x + 8 + 6, area.y + 7 + dy, back, rgb);
            let label = if back { language::text(b"Back", "戻る".as_bytes()) } else { language::text(b"All apps", "すべてのアプリ".as_bytes()) };
            font::draw_small_text(area.x + 8 + 16 + 6, text_y(area) + dy, label, ink);
        }
        Item::Place(i) => {
            let Place::Open(_, label, _) = places()[i] else { return };
            paint(area, FACE);
            if hot {
                key_face(area, if pressed { KEY_DOWN } else { KEY_HOT }, true, true);
            }
            let (len, _) = font::fit(label, label.len(), area.w - 18, true);
            font::draw_small_text(area.x + 9, text_y(area) + dy, &label[..len], color::WHITE);
        }
        Item::Shutdown => {
            key_face(area, if pressed { KEY_DOWN } else if hot { KEY_HOT } else { KEY_FACE }, true, false);
            let label = shutdown_label();
            let width = font::fit(label, label.len(), usize::MAX, true).1;
            font::draw_small_text(area.x + area.w.saturating_sub(width) / 2, text_y(area) + dy, label, color::WHITE);
        }
        Item::More => {
            let on = unsafe { POWER } || pressed;
            key_face(area, if on { KEY_DOWN } else if hot { KEY_HOT } else { KEY_FACE }, false, true);
            triangle(area.x + (area.w - 4) / 2, area.y + 7 + dy, false, WHITE);
        }
        Item::Restart => {
            paint(area, FACE);
            key_face(area, if pressed { KEY_DOWN } else if hot { KEY_HOT } else { KEY_FACE }, true, true);
            // 字の真ん中は、下のシャットダウンの字に揃える
            let label = language::text(b"Restart", "再起動".as_bytes());
            let width = font::fit(label, label.len(), usize::MAX, true).1;
            font::draw_small_text(area.x + shutdown().w.saturating_sub(width) / 2, text_y(area) + dy, label, color::WHITE);
        }
    }
}

// 選んでいるもの・押しているものを変えて、変わったところだけ描き直す
fn set(hot: Option<Item>, down: Option<Item>) {
    let (old_hot, old_down) = unsafe { (HOT, DOWN) };
    if hot == old_hot && down == old_down {
        return;
    }
    unsafe {
        HOT = hot;
        DOWN = down;
    }
    show(|| {
        for item in [old_hot, hot, old_down, down].into_iter().flatten() {
            draw_item(item);
        }
        if hot != old_hot {
            draw_picture();
        }
    });
}

// ---------- 操作 ----------

fn fire(item: Item) {
    match item {
        Item::Row(i) => {
            if let Some(&Row::App(app)) = rows().get(i) {
                launch(app, b"");
            }
        }
        Item::All => {
            // 検索中なら、検索をやめてすべてのアプリを出す
            unsafe {
                ALL = !ALL || searching();
                FIRST = 0;
                QUERY_LEN = 0;
                (*(&raw mut IME)).reset();
            }
            fill_rows();
            show(|| {
                draw_list();
                draw_item(Item::All);
                draw_search();
                draw_picture();
            });
        }
        Item::Place(i) => {
            if let Some(&Place::Open(app, _, argument)) = places().get(i) {
                launch(app, argument);
            }
        }
        Item::Shutdown => power(false),
        Item::Restart => power(true),
        Item::More => {
            unsafe {
                POWER = !POWER;
                if !POWER && HOT == Some(Item::Restart) {
                    HOT = None;
                }
            }
            show(draw_all);
        }
    }
}

fn launch(app: usize, argument: &[u8]) {
    close();
    remember(app);
    launcher::launch(app, argument);
}

fn power(restart: bool) {
    close();
    disk::locked(disk::sync);
    if restart { crate::power::restart() } else { crate::power::shutdown() }
}

// すべてのアプリで、行 i が見えるようにずらす
fn reveal(i: usize) {
    if !small() {
        return;
    }
    let first = unsafe { FIRST };
    let first = if i < first { i } else if i >= first + page() { i + 1 - page() } else { return };
    scroll_to(first);
}

fn scroll_to(first: usize) {
    let first = first.min(rows().len().saturating_sub(page()));
    if first == unsafe { FIRST } {
        return;
    }
    unsafe { FIRST = first };
    show(draw_list);
}

// ポインター。menu は右のボタンを押したとき。メニューが使ったら true
pub fn pointer(x: usize, y: usize, pressed: bool, held: bool, wheel: i8, menu: bool) -> bool {
    if !is_open() {
        return false;
    }
    let inside = frame().contains(x, y);
    let down = unsafe { DOWN };
    if (pressed || menu) && !inside {
        // Kingy ボタンは、バーが閉じる。ほかの所を押したら閉じて、押したものにそのまま渡す
        if !(y >= system_ui::bar_top() && x < system_ui::start_width()) {
            close();
        }
        return false;
    }
    let over = if inside { item_at(x, y) } else { None };
    if menu {
        if let Some(Item::Row(i)) = over {
            if let Some(&Row::App(app)) = rows().get(i) {
                set(over, None);
                app_menu::open(app, x, y, frame(), true);
            }
        }
        return true;
    }
    if wheel != 0 && small() && list_area().contains(x, y) {
        scroll_to((unsafe { FIRST } as isize + wheel as isize * 3).max(0) as usize);
    }
    if pressed {
        set(over, over);
    } else if let Some(item) = down {
        let hot = over.filter(|&o| o == item);
        if held {
            set(hot, Some(item));
        } else {
            set(hot, None);
            if hot.is_some() {
                fire(item);
            }
        }
    } else {
        // 電源の選択肢は、ほかのものを選んだら閉じる。選択肢の外の隙間では、選んだままにする
        let power = unsafe { POWER };
        if power && over.is_some_and(|o| !matches!(o, Item::More | Item::Restart)) {
            fire(Item::More);
        }
        if over.is_some() || !power {
            set(over, None);
        }
    }
    inside || down.is_some()
}

// 上下で同じ列の中、左右で列を移る（検索中は左の列だけ）。Enter で実行、Esc で閉じる（検索中・すべてのアプリなら戻る）。
// 字は検索欄に入る
pub fn key(key: Key) {
    unsafe { CARET_SINCE = timer::ticks() }; // キーが来たら、点いた状態からやり直す
    if !unsafe { POWER } && type_key(key) {
        return;
    }
    let hot = unsafe { HOT };
    let (left, right) = (left_items(), right_items());
    match key {
        Key::Escape if unsafe { POWER } => fire(Item::More),
        Key::Escape if searching() => set_query(0),
        Key::Escape if unsafe { ALL } => fire(Item::All),
        Key::Escape => close(),
        Key::Enter => {
            if let Some(item) = hot {
                if item == Item::More && !unsafe { POWER } {
                    fire(item);
                    set(Some(Item::Restart), None);
                } else {
                    fire(item);
                }
            }
        }
        Key::Left | Key::Right if searching() => {}
        Key::Up | Key::Down | Key::Left | Key::Right => {
            let Some(hot) = hot else {
                return select(left.first());
            };
            // 再起動のボタンは、シャットダウンのボタンの上にある
            if hot == Item::Restart {
                if matches!(key, Key::Left | Key::Down) {
                    fire(Item::More);
                    select(Some(if key == Key::Left { Item::More } else { Item::Shutdown }));
                }
                return;
            }
            if unsafe { POWER } && key == Key::Up && matches!(hot, Item::Shutdown | Item::More) {
                return select(Some(Item::Restart));
            }
            let next = match key {
                Key::Left if hot == Item::More => Some(Item::Shutdown),
                Key::Left if left.contains(hot) => Some(hot),
                Key::Left => left.first(),
                Key::Right if left.contains(hot) => right.first(),
                Key::Right if hot == Item::Shutdown => Some(Item::More),
                Key::Right => Some(hot),
                Key::Up | Key::Down if hot == Item::More => Some(hot),
                _ => {
                    let column = if left.contains(hot) { &left } else { &right };
                    column.step(hot, key == Key::Down)
                }
            };
            select(next);
        }
        _ => {}
    }
}

// 検索欄に打つキーなら、検索欄を書き換えて true
fn type_key(key: Key) -> bool {
    let (mut len, mut end) = unsafe { (QUERY_LEN, QUERY_LEN) }; // 入力する位置は、いつも末尾
    let ime = unsafe { &mut *(&raw mut IME) };
    if ime.handle_key(key, unsafe { &mut *(&raw mut QUERY) }, &mut len, &mut end) {
        set_query(len);
        return true;
    }
    let query = unsafe { &mut *(&raw mut QUERY) };
    match key {
        Key::Character(c) if len < MAX_QUERY && (c != b' ' || len > 0) => {
            query[len] = c;
            set_query(len + 1);
        }
        Key::Backspace if len > 0 => {
            len -= 1;
            while len > 0 && query[len] & 0xC0 == 0x80 {
                len -= 1; // UTF-8 の1文字を、まとめて消す
            }
            set_query(len);
        }
        Key::Kana(_) => show(draw_search), // 「あ」の目印を描き直す
        _ => return false,
    }
    true
}

// 検索欄の長さを len にして、合うアプリを出す。いちばん上のアプリを選んでおく（Enter で開く）
fn set_query(len: usize) {
    unsafe {
        if len == 0 {
            (*(&raw mut IME)).reset();
        }
        QUERY_LEN = len;
        FIRST = 0;
        if len > 0 {
            ALL = false;
        }
        HOT = None;
        DOWN = None;
    }
    fill_rows();
    let first = rows().iter().position(|row| *row != Row::Sep).filter(|_| searching());
    unsafe { HOT = first.map(Item::Row) };
    show(|| {
        draw_list();
        draw_item(Item::All);
        draw_search();
        draw_picture();
        for item in [Item::Shutdown, Item::More] {
            draw_item(item);
        }
        for (i, place) in places().iter().enumerate() {
            if *place != Place::Sep {
                draw_item(Item::Place(i));
            }
        }
    });
}

fn select(item: Option<Item>) {
    if let Some(Item::Row(i)) = item {
        reveal(i);
    }
    set(item, None);
}

// 列に並ぶもの
struct Column {
    items: [Option<Item>; MAX_ROWS + 1],
    len: usize,
}

impl Column {
    fn new() -> Self {
        Self { items: [None; MAX_ROWS + 1], len: 0 }
    }

    fn push(&mut self, item: Item) {
        if self.len < self.items.len() {
            self.items[self.len] = Some(item);
            self.len += 1;
        }
    }

    fn first(&self) -> Option<Item> {
        self.items[0]
    }

    fn contains(&self, item: Item) -> bool {
        self.items[..self.len].contains(&Some(item))
    }

    // item の次（forward でなければ前）。端では反対の端へ
    fn step(&self, item: Item, forward: bool) -> Option<Item> {
        let at = self.items[..self.len].iter().position(|&i| i == Some(item))?;
        let next = if forward { (at + 1) % self.len } else { (at + self.len - 1) % self.len };
        self.items[next]
    }
}

// 左の列: アプリ（すべてのアプリなら全部）と、すべてのアプリ / 戻る
fn left_items() -> Column {
    let mut list = Column::new();
    for (i, row) in rows().iter().enumerate() {
        if *row != Row::Sep {
            list.push(Item::Row(i));
        }
    }
    list.push(Item::All);
    list
}

// 右の列: 場所と、シャットダウン
fn right_items() -> Column {
    let mut list = Column::new();
    for (i, place) in places().iter().enumerate() {
        if *place != Place::Sep {
            list.push(Item::Place(i));
        }
    }
    list.push(Item::Shutdown);
    list
}
