use crate::{acpi::Power, audio::Volume, desktop, timer, exception::{self, Fault}, font, graphics, kbmp, language, launcher, memory, process, rtc, timezone, user};
use graphics::Rect;
use crate::net::tcp::{self, Light};

static KINGY_BMP: &[u8] = include_bytes!("../../assets/kingy.kbmp");

// 画面の下のバー。
// アプリの画面のバッファは、上のこの行数を使わない（バーが上にあった頃の名残）
pub const BAR_HEIGHT: usize = 28;
const BAR: u32 = 0x2460B9;
const BAR_LINE: u32 = 0x14161A;
const BAR_LIGHT: u32 = 0x4F84D6;
const BAR_DARK: u32 = 0x1B4C96;
const TEXT_Y: usize = 6; // バーの上端から、小さい字の上端まで

// 左端の Kingy ボタン。面・上端の線
const START: &[u8] = b"Kingy";
const START_PADDING: usize = 12;
const START_LINE: u32 = 0x863842;
const START_FACE: [u32; 2] = [0xED5E47, 0xF58A76];
const START_HOT: [u32; 2] = [0xF47059, 0xF58A76];
const START_DOWN: [u32; 2] = [0xC9483A, START_LINE];

// 動いているアプリのボタン。面・枠・上端の線
const TASK_WIDTH: usize = 176; // 全角 8 文字の名前が入る幅
const TASK_HEIGHT: usize = 22;
const TASK_GAP: usize = 4;
const TASK_ICON_ONLY: usize = 58; // これより狭いと、名前を出さない
const TASK_FACE: [u32; 3] = [0x3A76CF, 0x143A75, 0x6A9BE3];
const TASK_HOT: [u32; 3] = [0x4F8AE0, 0x143A75, 0x6A9BE3];
const TASK_DOWN: [u32; 3] = [BAR_DARK, 0x0F2D5C, 0x143A75];
const PIN_WIDTH: usize = 24; // 固定したアプリのボタン（アイコンだけ）

// 前にいたアプリが終わったときに、ホームに出すもの
#[derive(Clone, Copy, PartialEq)]
enum Notice {
    None,
    Crushed(u64, Option<Fault>),
}

static mut NOTICE: Notice = Notice::None;
#[derive(Clone, Copy, PartialEq)]
enum BootScreen {
    Splash,
    Blank,
    Finished,
}

static mut BOOT_SCREEN: BootScreen = BootScreen::Splash;

pub fn booting() -> bool {
    unsafe { BOOT_SCREEN != BootScreen::Finished }
}

// パニックしたアプリが残した、場所とメッセージ
pub const PANIC_TEXT: usize = 512;
static mut PANIC: [u8; PANIC_TEXT] = [0; PANIC_TEXT];
static mut PANIC_LEN: usize = 0;

pub fn set_panic(text: &[u8]) {
    let len = text.len().min(PANIC_TEXT);
    unsafe {
        (&mut *(&raw mut PANIC))[..len].copy_from_slice(&text[..len]);
        PANIC_LEN = len;
    }
}

fn panic_text() -> &'static [u8] {
    unsafe { &(&*(&raw const PANIC))[..PANIC_LEN] }
}

pub fn finished(code: u64, fault: Option<Fault>) {
    let notice = if code == user::KILLED || code == user::PANIC { Notice::Crushed(code, fault) } else { Notice::None };
    if code != user::PANIC {
        unsafe { PANIC_LEN = 0 };
    }
    unsafe { NOTICE = notice };
}

pub fn is_crushed() -> bool {
    matches!(unsafe { NOTICE }, Notice::Crushed(..))
}

// 落ちた画面を閉じる
pub fn dismiss() {
    if is_crushed() {
        unsafe { NOTICE = Notice::None };
        draw_home();
    }
}

static mut BOOT_TEXT: &[u8] = b"";
const BOOT_LOGO_SCALE: usize = 6;
const BOOT_LOGO_ROWS: usize = KINGY_BMP[2] as usize;
const BOOT_REVEAL_MS: u64 = 45;
const BOOT_ROWS_PER_FRAME: usize = 6;
const BOOT_DOTS: usize = 8;
const BOOT_DOT_STEP: usize = 14;
const BOOT_DOT_SIZE: usize = 6;
const BOOT_DOT_MS: u64 = 75;

fn boot_logo_top() -> usize {
    (graphics::height().saturating_sub(BOOT_LOGO_ROWS * BOOT_LOGO_SCALE) / 2).saturating_sub(20)
}

fn boot_text_y() -> usize {
    boot_logo_top() + BOOT_LOGO_ROWS * BOOT_LOGO_SCALE + 20
}

fn boot_visible_rows(ticks: u64) -> usize {
    ((ticks / BOOT_REVEAL_MS + 1) as usize * BOOT_ROWS_PER_FRAME).min(BOOT_LOGO_ROWS)
}

fn draw_boot_logo(first: usize, end: usize) {
    let logo = kbmp::read_kbmp(KINGY_BMP);
    let stride = (logo.width as usize).div_ceil(2);
    let x = graphics::width().saturating_sub(logo.width as usize * BOOT_LOGO_SCALE) / 2;
    let y = boot_logo_top() + first * BOOT_LOGO_SCALE;
    let rows = kbmp::Kbmp {
        width: logo.width,
        height: (end - first) as u16,
        pixels: &logo.pixels[first * stride..end * stride],
    };
    kbmp::draw_kbmp_with_black_color(rows, x, y, BOOT_LOGO_SCALE, true, graphics::color::LIGHT_GRAY);
}

fn draw_boot_dots(ticks: u64) {
    use graphics::color::{BLUE, LIGHT_CYAN, WHITE};
    let head = (ticks / BOOT_DOT_MS % BOOT_DOTS as u64) as usize;
    let width = (BOOT_DOTS - 1) * BOOT_DOT_STEP + BOOT_DOT_SIZE;
    let left = graphics::width().saturating_sub(width) / 2;
    let y = boot_text_y() + font::LINE + 12;
    for dot in 0..BOOT_DOTS {
        let color = match (head + BOOT_DOTS - dot) % BOOT_DOTS {
            0 => WHITE,
            1 => LIGHT_CYAN,
            _ => BLUE,
        };
        graphics::rect(left + dot * BOOT_DOT_STEP, y, BOOT_DOT_SIZE, BOOT_DOT_SIZE, color);
    }
}

pub fn draw_boot() {
    let ticks = timer::ticks();
    graphics::clear(graphics::color::BLACK);
    draw_boot_logo(0, boot_visible_rows(ticks));
    draw_boot_text(unsafe { BOOT_TEXT });
    draw_boot_dots(ticks);
}

// 起動アニメーションを止めてから、画面設定を適用するために黒くする
pub fn blank_boot() {
    unsafe { BOOT_SCREEN = BootScreen::Blank };
    graphics::clear(graphics::color::BLACK);
}

// ロゴの下に、いま読み込んでいるものを出す。ロゴを消した後は、黒いままにする
pub fn boot_status(text: &'static [u8]) {
    crate::log::text(text);
    if unsafe { BOOT_SCREEN == BootScreen::Blank } {
        return;
    }
    unsafe { BOOT_TEXT = text };
    let y = boot_text_y();
    graphics::rect(0, y, graphics::width(), font::LINE, graphics::color::BLACK);
    draw_boot_text(text);
}

fn draw_boot_text(text: &[u8]) {
    let (len, width) = font::fit(text, text.len(), graphics::width(), false);
    font::draw_text((graphics::width() - width) / 2, boot_text_y(), &text[..len], graphics::color::WHITE);
}

pub fn draw_confirmation(app: &[u8], question: &[u8]) {
    graphics::compose(|| {
        paint_confirmation(app, question);
        graphics::Rect::new(0, 0, graphics::width(), bar_top()).pixels()
    });
}

fn confirmation_layout() -> (graphics::Rect, [graphics::Rect; 2]) {
    let width = graphics::width();
    let panel = width.min(600);
    let top = bar_top().saturating_sub(144) / 2;
    let panel = graphics::Rect::new((width - panel) / 2, top, panel, 144);
    let button_width = panel.w.saturating_sub(50).min(260) / 2;
    let left = panel.right().saturating_sub(20 + 2 * button_width + 10);
    let y = panel.bottom() - 42;
    let deny = graphics::Rect::new(left, y, button_width, 28);
    let allow = graphics::Rect::new(deny.right() + 10, y, button_width, 28);
    (panel, [deny, allow])
}

pub fn confirmation_at(x: usize, y: usize) -> Option<bool> {
    let (_, actions) = confirmation_layout();
    actions.into_iter().position(|area| area.contains(x, y)).map(|index| index == 1)
}

// 更新の書き込みの画面。バーの伸びは update_progress が描く
pub fn draw_update(app: &[u8]) {
    graphics::compose(|| {
        paint_panel(app, language::text(b"Writing...", "書き込み中…".as_bytes()));
        let bar = progress_bar();
        graphics::rect(bar.x, bar.y, bar.w, bar.h, graphics::color::LIGHT_GRAY);
        unsafe { PROGRESS = Some(0) };
        graphics::Rect::new(0, 0, graphics::width(), bar_top()).pixels()
    });
}

static mut PROGRESS: Option<usize> = None; // 塗った長さ。None = 書き込みの画面を出していない

fn progress_bar() -> graphics::Rect {
    let (panel, _) = confirmation_layout();
    graphics::Rect::new(panel.x + 20, panel.bottom() - 36, panel.w.saturating_sub(40), 16)
}

// タイマー割り込みから呼ばれる
pub fn update_progress() {
    let Some(before) = (unsafe { PROGRESS }) else { return };
    let bar = progress_bar();
    let filled = crate::update::progress::filled(bar.w);
    if filled > before {
        unsafe { PROGRESS = Some(filled) };
        graphics::compose(|| {
            graphics::rect(bar.x, bar.y, filled, bar.h, graphics::color::BLUE);
            bar.pixels()
        });
    }
}

fn paint_confirmation(app: &[u8], question: &[u8]) {
    use graphics::color::BLACK;

    let (_, actions) = confirmation_layout();
    unsafe { PROGRESS = None };
    paint_panel(app, question);
    let labels = [
        language::text(b"N / Esc Deny", "N / Esc 拒否".as_bytes()),
        language::text(b"Y Allow", "Y 許可".as_bytes()),
    ];
    for (area, label) in actions.into_iter().zip(labels) {
        graphics::rect(area.x, area.y, area.w, area.h, graphics::color::LIGHT_GRAY);
        let (len, text_width) = font::fit(label, label.len(), area.w, true);
        font::draw_small_text(area.x + (area.w - text_width) / 2, area.y + 6, &label[..len], BLACK);
    }
}

fn paint_panel(app: &[u8], text: &[u8]) {
    use graphics::color::{BLACK, BLUE, WHITE};

    graphics::rect_rgb(0, 0, graphics::width(), bar_top(), crate::desktop::BACKGROUND);
    let (panel, _) = confirmation_layout();
    graphics::rect(panel.x, panel.y, panel.w, panel.h, WHITE);
    graphics::rect(panel.x, panel.y, panel.w, 44, BLUE);

    let (len, _) = font::fit(app, app.len(), panel.w.saturating_sub(40), false);
    font::draw_text(panel.x + 20, panel.y + 8, &app[..len], WHITE);
    font::draw_text(panel.x + 20, panel.y + 60, text, BLACK);
}

pub fn draw_home() {
    graphics::compose(|| {
        paint_home();
        graphics::Rect::new(0, 0, graphics::pixel_width(), graphics::pixel_height())
    });
}

// 起動画面を終える。ここからマウスを受け付けて、時計を動かす
pub fn finish_boot() {
    unsafe { BOOT_SCREEN = BootScreen::Finished };
    start_clock();
}

fn paint_home() {
    finish_boot();
    if crate::log_view::is_open() {
        return crate::log_view::draw();
    }
    if let Notice::Crushed(code, fault) = unsafe { NOTICE } {
        draw_status_bar();
        let bottom = bar_top();
        graphics::rect(0, 0, graphics::width(), bottom, graphics::color::RED);
        font::draw_number(10, 10, code, graphics::color::WHITE);
        if let Some(fault) = fault {
            exception::draw_details(10, 10 + font::LINE, fault);
        }
        // 画面の幅で折り返す
        let (mut text, mut y) = (panic_text(), 10 + font::LINE);
        while !text.is_empty() && y + 2 * font::LINE < bottom - 40 - font::LINE {
            let (len, _) = font::fit(text, text.len(), graphics::width() - 20, false);
            let len = len.max(1);
            font::draw_text(10, y, &text[..len], graphics::color::WHITE);
            (text, y) = (&text[len..], y + font::LINE);
        }
        let crushed = language::text(b"Application Crushed", "アプリが異常終了しました".as_bytes());
        let hint = language::text(b"Press Esc key to continue", "Esc キーで戻ります".as_bytes());
        font::draw_text(10, bottom - 40 - font::LINE, crushed, graphics::color::WHITE);
        font::draw_text(10, bottom - 40, hint, graphics::color::WHITE);
        return;
    }

    paint_background();
    draw_status_bar();
    launcher::draw();
}

// デスクトップのアプリがないときの背景。ロゴを画面の中央に小さく置く
pub fn paint_background() {
    graphics::rect_rgb(0, 0, graphics::width(), bar_top(), crate::desktop::BACKGROUND);
    const SCALE: usize = 2;
    let kbmp = kbmp::read_kbmp(KINGY_BMP);
    let (w, h) = (kbmp.width as usize * SCALE, kbmp.height as usize * SCALE);
    kbmp::draw_kbmp(kbmp, (graphics::width() - w) / 2, bar_top().saturating_sub(h) / 2, SCALE, true);
}

// 全画面のアプリがいる間、バーは画面の下に隠れる
pub fn bar_top() -> usize {
    graphics::height() - if crate::desktop::fullscreen() { 0 } else { BAR_HEIGHT }
}

// 小さい字で書いたときの幅
fn small_width(text: &[u8]) -> usize {
    font::fit(text, text.len(), usize::MAX, true).1
}

// 右端に、通信のランプ・メモリの棒・電源・時計が並ぶ。それぞれ自分の場所を背景ごと描く
// （バーを塗り直す途中で、中身だけ消えた状態が見えないように）
const TRAY_MARGIN: usize = 6; // 画面の右端と時計の間、仕切りの線の左右
const TRAY_GAP: usize = 8;
const CLOCK: &[u8] = b"00:00";
const MEM_WIDTH: usize = 56;
const MEM_HEIGHT: usize = 12;
const MEM_BAR: usize = MEM_WIDTH - 2; // 枠の中の棒
const NET_COLUMNS: usize = tcp::LIGHTS / 2;
const NET_SIZE: usize = 4;
const NET_GAP: usize = 1;
const NET_WIDTH: usize = NET_COLUMNS * (NET_SIZE + NET_GAP) - NET_GAP;

fn clock_left() -> usize {
    graphics::width() - TRAY_MARGIN - small_width(CLOCK)
}

// 電源はバッテリーのある機械でだけ出す
fn power_left() -> usize {
    clock_left() - if crate::acpi::power().is_some() { TRAY_GAP + power_width() } else { 0 }
}

fn mem_left() -> usize {
    power_left() - TRAY_GAP - MEM_WIDTH
}

fn net_left() -> usize {
    mem_left() - TRAY_GAP - NET_WIDTH
}

// 仕切りの線の左端
fn tray_left() -> usize {
    net_left() - TRAY_MARGIN - 2
}

// バーの中の left から right までを、地の色で塗る（上の 2 本の線は残す）
fn clear_bar(left: usize, right: usize) {
    graphics::rect_rgb(left, bar_top() + 2, right - left, BAR_HEIGHT - 2, BAR);
}

static mut NET_LIGHTS: Option<[Light; tcp::LIGHTS]> = None; // 最後に描いた状態

// TCP の接続の四角（上の段が 0〜3 番、下の段が 4〜7 番）。
// 使っていなければ暗い青、つながっていれば緑、送ったり受け取ったりしている間は明るい緑
fn draw_network(lights: &[Light; tcp::LIGHTS]) {
    let (left, half) = (net_left(), TRAY_GAP / 2);
    clear_bar(left - half, mem_left() - half);
    let top = bar_top() + 1 + (BAR_HEIGHT - 1 - (2 * NET_SIZE + NET_GAP)) / 2;
    for (id, light) in lights.iter().enumerate() {
        let rgb = match light {
            Light::Free => BAR_DARK,
            Light::Open => 0x58B86A,
            Light::Busy => 0xB4F5AE,
        };
        let (column, row) = (id % NET_COLUMNS, id / NET_COLUMNS);
        graphics::rect_rgb(left + column * (NET_SIZE + NET_GAP), top + row * (NET_SIZE + NET_GAP), NET_SIZE, NET_SIZE, rgb);
    }
}

// 通信の状態を確かめて、ランプに反映する（force なら変わっていなくても描く）。
// 状態を読んでから描き終えるまでの間に別の呼び出しが割り込むと、古い色が残るので、割り込みを止めておく
fn sync_network(force: bool) {
    unsafe {
        let flags = crate::io::save_and_disable_interrupts();
        let lights = tcp::lights();
        if force || NET_LIGHTS != Some(lights) {
            NET_LIGHTS = Some(lights);
            if force {
                draw_network(&lights);
            } else {
                graphics::on_screen(|| draw_network(&lights));
            }
        }
        if flags & (1 << 9) != 0 {
            core::arch::asm!("sti");
        }
    }
}

// 通信が始まったときと、タイマー割り込みから呼ばれる。変わったときだけ描き直す
pub fn update_network() {
    sync_network(false);
}

static mut MEM_FILLED: usize = usize::MAX;

// メモリの使用量の棒
fn draw_memory(filled: usize) {
    let (left, half) = (mem_left(), TRAY_GAP / 2);
    clear_bar(left - half, power_left() - half);
    let area = Rect::new(left, bar_top() + 1 + (BAR_HEIGHT - 1 - MEM_HEIGHT) / 2, MEM_WIDTH, MEM_HEIGHT);
    desktop::round(area, 2, TASK_FACE[1], true, true);
    graphics::rect_rgb(area.x + 1, area.y + 1, filled, MEM_HEIGHT - 2, 0xE8EEF8);
    graphics::rect_rgb(area.x + 1 + filled, area.y + 1, MEM_BAR - filled, MEM_HEIGHT - 2, BAR_DARK);
}

// sync_network と同じく、割り込みを止めて描く
fn sync_memory(force: bool) {
    unsafe {
        let flags = crate::io::save_and_disable_interrupts();
        let (used, total) = memory::usage();
        let filled = if total == 0 { 0 } else { (used * MEM_BAR).div_ceil(total).min(MEM_BAR) };
        if force || filled != MEM_FILLED {
            MEM_FILLED = filled;
            if force {
                draw_memory(filled);
            } else {
                graphics::on_screen(|| draw_memory(filled));
            }
        }
        if flags & (1 << 9) != 0 {
            core::arch::asm!("sti");
        }
    }
}

// タイマー割り込みから呼ばれる。変わったときだけ描き直す
pub fn update_memory() {
    sync_memory(false);
}

// 電源。AC アダプターがつながっていれば稲妻、電池の形に残りの量、その右に %
const BOLT: [u8; 9] = [0b00011, 0b00110, 0b01100, 0b11110, 0b01111, 0b00110, 0b01100, 0b11000, 0b10000];
const BOLT_WIDTH: usize = 5;
const CELL_WIDTH: usize = 20; // 電池の形（出っ張りを除く）
const CELL_HEIGHT: usize = 11;
const POWER_GAP: usize = 3;
const POWER_LOW: u8 = 15;
static mut POWER_SHOWN: Option<Power> = None;

fn power_width() -> usize {
    BOLT_WIDTH + POWER_GAP + CELL_WIDTH + 2 + POWER_GAP + small_width(b"100%")
}

fn draw_power(power: Power) {
    let (left, half) = (power_left(), TRAY_GAP / 2);
    clear_bar(left - half, clock_left() - half);
    let middle = bar_top() + 1 + (BAR_HEIGHT - 1) / 2;
    if power.ac {
        let top = middle - BOLT.len() / 2;
        for (row, bits) in BOLT.iter().enumerate() {
            for column in (0..BOLT_WIDTH).filter(|c| bits >> (BOLT_WIDTH - 1 - c) & 1 != 0) {
                graphics::rect_rgb(left + column, top + row, 1, 1, 0xFFD84A);
            }
        }
    }
    let x = left + BOLT_WIDTH + POWER_GAP;
    let area = Rect::new(x, middle - CELL_HEIGHT / 2, CELL_WIDTH, CELL_HEIGHT);
    desktop::round(area, 2, TASK_FACE[1], true, true);
    graphics::rect_rgb(area.right(), area.y + 3, 2, CELL_HEIGHT - 6, TASK_FACE[1]);
    let inner = CELL_WIDTH - 2;
    let filled = power.percent.map_or(0, |p| (p as usize * inner).div_ceil(100).min(inner));
    let low = power.percent.is_some_and(|p| p <= POWER_LOW) && !power.ac;
    graphics::rect_rgb(area.x + 1, area.y + 1, filled, CELL_HEIGHT - 2, if low { START_FACE[0] } else { 0xE8EEF8 });
    graphics::rect_rgb(area.x + 1 + filled, area.y + 1, inner - filled, CELL_HEIGHT - 2, BAR_DARK);
    if let Some(percent) = power.percent {
        let mut text = [0u8; 4];
        let mut len = 0;
        for digit in [percent / 100, percent / 10 % 10, percent % 10].into_iter().skip_while(|&d| d == 0).chain((percent == 0).then_some(0)) {
            text[len] = b'0' + digit;
            len += 1;
        }
        text[len] = b'%';
        font::draw_small_text(area.right() + 2 + POWER_GAP, bar_top() + TEXT_Y, &text[..len + 1], graphics::color::WHITE);
    }
}

// sync_network と同じく、割り込みを止めて描く
fn sync_power(force: bool) {
    unsafe {
        let flags = crate::io::save_and_disable_interrupts();
        let power = crate::acpi::power();
        if force || power != POWER_SHOWN {
            POWER_SHOWN = power;
            if let Some(power) = power {
                if force {
                    draw_power(power);
                } else {
                    graphics::on_screen(|| draw_power(power));
                }
            }
        }
        if flags & (1 << 9) != 0 {
            core::arch::asm!("sti");
        }
    }
}

// 電源の状態が変わったとき。出す・出さないが変わったら、並びが変わるのでバーを描き直す
pub fn update_power(relayout: bool) {
    if booting() {
        return;
    }
    if relayout {
        redraw_bar();
    } else {
        sync_power(false);
    }
}

// 時計。RTC は起動のときに 1 回だけ読み、あとはタイマーで進める
// （割り込みの中から RTC を読むと、アプリが読んでいる途中のレジスタの番号を書き換えてしまう）
static mut CLOCK_START: Option<(u64, u64)> = None; // RTC の秒と、そのときの timer::ticks
static mut CLOCK_MINUTE: u64 = u64::MAX;           // 最後に描いた分
static mut CLOCK_UTC_MINUTE: u64 = u64::MAX;       // タイムゾーンのオフセットを求めた UTC の分
static mut CLOCK_OFFSET: i64 = 0;                  // そのときのオフセット（秒）

fn start_clock() {
    unsafe {
        let start = CLOCK_START;
        if start.is_none() {
            CLOCK_START = Some((rtc::now(), timer::ticks()));
        }
    }
}

fn draw_clock(minute: u64) {
    let left = clock_left();
    clear_bar(left - TRAY_GAP / 2, graphics::width());
    let (hour, minute) = (minute / 60 % 24, minute % 60);
    let mut text = *b"00:00";
    for (at, number) in [(0, hour), (3, minute)] {
        text[at] += (number / 10) as u8;
        text[at + 1] += (number % 10) as u8;
    }
    font::draw_small_text(left, bar_top() + TEXT_Y, &text, graphics::color::WHITE);
}

fn sync_clock(force: bool) {
    unsafe {
        let flags = crate::io::save_and_disable_interrupts();
        if let Some((seconds, ticks)) = CLOCK_START {
            let utc = seconds + (timer::ticks() - ticks) / 1000;
            if utc / 60 != CLOCK_UTC_MINUTE {
                CLOCK_UTC_MINUTE = utc / 60;
                CLOCK_OFFSET = timezone::offset(utc);
            }
            let minute = (utc as i64 + CLOCK_OFFSET).div_euclid(60) as u64;
            if force || minute != CLOCK_MINUTE {
                CLOCK_MINUTE = minute;
                if force {
                    draw_clock(minute);
                } else {
                    graphics::on_screen(|| draw_clock(minute));
                }
            }
        }
        if flags & (1 << 9) != 0 {
            core::arch::asm!("sti");
        }
    }
}

// タイムゾーンを変えたあと、すぐ描き直す
pub fn refresh_clock() {
    unsafe {
        CLOCK_UTC_MINUTE = u64::MAX;
        CLOCK_MINUTE = u64::MAX;
    }
    sync_clock(false);
}

// タイマー割り込みから呼ばれる。分が変わったときだけ描き直す
pub fn update_clock() {
    sync_clock(false);
}

// バーのボタン
#[derive(Clone, Copy, PartialEq)]
enum Item {
    Start,
    Pin(usize), // アプリ
    Task(usize),
    Memory,
}

static mut BAR_HOT: Option<Item> = None;  // ポインターが乗っているボタン
static mut BAR_DOWN: Option<Item> = None; // 押し始めたボタン。同じボタンの上で離したら実行する

pub fn start_width() -> usize {
    2 * START_PADDING + small_width(START) + 1
}

struct Task {
    task: usize,
    app: usize,
    front: bool,
    area: Rect,
}

fn button_top() -> usize {
    bar_top() + 1 + (BAR_HEIGHT - 1 - TASK_HEIGHT) / 2
}

// Kingy ボタンの右に、スタートメニューと同じ固定したアプリを並べる
fn pins() -> impl Iterator<Item = (usize, Rect)> {
    let (left, top) = (start_width() + TASK_GAP, button_top());
    crate::start_menu::pinned().iter().enumerate().map(move |(i, &app)| (app, Rect::new(left + i * (PIN_WIDTH + TASK_GAP), top, PIN_WIDTH, TASK_HEIGHT)))
}

// 固定したアプリと動いているアプリの間の仕切り。固定したアプリがなければ None
fn pin_divider() -> Option<usize> {
    let count = crate::start_menu::pinned().len();
    (count > 0).then(|| start_width() + TASK_GAP + count * (PIN_WIDTH + TASK_GAP))
}

// 幅は TASK_WIDTH。並びきらないときは、等分した幅に縮める
fn tasks() -> impl Iterator<Item = Task> {
    let count = process::apps().count().max(1);
    let left = pin_divider().map_or(start_width(), |x| x + 2) + TASK_GAP;
    let room = (tray_left() - TRAY_MARGIN).saturating_sub(left);
    let width = ((room + TASK_GAP) / count).saturating_sub(TASK_GAP).min(TASK_WIDTH);
    let top = button_top();
    process::apps().enumerate().map(move |(i, (task, app, front))| Task {
        task,
        app,
        front,
        area: Rect::new(left + i * (width + TASK_GAP), top, width, TASK_HEIGHT),
    })
}

fn draw_start() {
    let (hot, down) = unsafe { (BAR_HOT == Some(Item::Start), BAR_DOWN == Some(Item::Start)) };
    let pressed = hot && down;
    let [face, top] = match (pressed || crate::start_menu::is_open(), hot) {
        (true, _) => START_DOWN,
        (false, true) => START_HOT,
        (false, false) => START_FACE,
    };
    let (y, width) = (bar_top() + 1, start_width());
    graphics::rect_rgb(0, y, width - 1, 1, top);
    graphics::rect_rgb(0, y + 1, width - 1, BAR_HEIGHT - 2, face);
    graphics::rect_rgb(width - 1, y, 1, BAR_HEIGHT - 1, START_LINE);
    font::draw_small_text(START_PADDING, bar_top() + TEXT_Y + pressed as usize, START, graphics::color::WHITE);
}

// ボタンの面を描く。押して見えるなら true
fn draw_button(item: Item, area: Rect, front: bool) -> bool {
    let (hot, down) = unsafe { (BAR_HOT == Some(item), BAR_DOWN == Some(item)) };
    let pressed = hot && down;
    let [face, line, top] = match (pressed || front, hot) {
        (true, _) => TASK_DOWN,
        (false, true) => TASK_HOT,
        (false, false) => TASK_FACE,
    };
    let inner = desktop::inset(area, 1);
    desktop::round(area, 3, line, true, true);
    desktop::round(inner, 2, top, true, true);
    desktop::round(Rect::new(inner.x, inner.y + 1, inner.w, inner.h - 1), 2, face, false, true);
    pressed
}

// ふだんはアイコンだけ。ポインターが乗っている間と押している間は、ボタンの面を出す
fn draw_pin(app: usize, area: Rect) {
    let item = Item::Pin(app);
    let pressed = unsafe { BAR_HOT == Some(item) } && draw_button(item, area, false);
    if let Some(icon) = launcher::small_icon(app) {
        kbmp::draw_kbmp(icon, area.x + (area.w - 16) / 2, area.y + (TASK_HEIGHT - 16) / 2 + pressed as usize, 1, true);
    }
}

// 仕切りの線
fn draw_divider(x: usize) {
    let height = 18;
    let y = bar_top() + 1 + (BAR_HEIGHT - 1 - height) / 2;
    graphics::rect_rgb(x, y, 1, height, BAR_DARK);
    graphics::rect_rgb(x + 1, y, 1, height, BAR_LIGHT);
}

fn draw_task(tab: &Task) {
    let area = tab.area;
    if area.w < 16 + 4 {
        return;
    }
    let pressed = draw_button(Item::Task(tab.task), area, tab.front);

    let y = area.y + (TASK_HEIGHT - 16) / 2 + pressed as usize;
    let icon = launcher::small_icon(tab.app);
    let name = area.w >= TASK_ICON_ONLY || icon.is_none();
    let mut x = area.x + if name { 7 } else { (area.w - 16) / 2 };
    if let Some(icon) = icon {
        kbmp::draw_kbmp(icon, x, y, 1, true);
        x += 16 + 5;
    }
    if name {
        let title = launcher::title(tab.app);
        let (len, _) = font::fit(title, title.len(), (area.right() - 9).saturating_sub(x), true);
        font::draw_small_text(x, y, &title[..len], graphics::color::WHITE);
    }
}

pub fn draw_status_bar() {
    let (top, width) = (bar_top(), graphics::width());
    graphics::rect_rgb(0, top, width, 1, BAR_LINE);
    graphics::rect_rgb(0, top + 1, width, 1, BAR_LIGHT);
    clear_bar(0, width);
    draw_start();
    for (app, area) in pins() {
        draw_pin(app, area);
    }
    if let Some(x) = pin_divider() {
        draw_divider(x);
    }
    for tab in tasks() {
        draw_task(&tab);
    }
    draw_divider(tray_left());
    sync_network(true);
    sync_memory(true);
    sync_power(true);
    sync_clock(true);
}

pub fn redraw_bar() {
    graphics::compose(|| {
        draw_status_bar();
        Rect::new(0, bar_top(), graphics::width(), BAR_HEIGHT).pixels()
    });
}

// バーの上下いっぱいを、ボタンの当たりにする
fn item_at(x: usize, y: usize) -> Option<Item> {
    if y < bar_top() {
        None
    } else if x < start_width() {
        Some(Item::Start)
    } else if (mem_left() - TRAY_GAP / 2..power_left() - TRAY_GAP / 2).contains(&x) {
        Some(Item::Memory)
    } else if let Some((app, _)) = pins().find(|(_, area)| (area.x..area.right()).contains(&x)) {
        Some(Item::Pin(app))
    } else {
        tasks().find(|tab| (tab.area.x..tab.area.right()).contains(&x)).map(|tab| Item::Task(tab.task))
    }
}

fn fire(item: Item) {
    match item {
        Item::Start => crate::start_menu::toggle(),
        Item::Pin(app) => launcher::launch(app, b""),
        Item::Task(task) if process::foreground() == task => process::minimize(task),
        Item::Task(task) => process::focus(task),
        Item::Memory => open_task_manager(),
    }
}

// 開いていれば前に出す
fn open_task_manager() {
    let Some(app) = crate::launcher::index(b"taskmgr") else { return };
    match process::apps().find(|&(_, other, _)| other == app) {
        Some((task, _, _)) => process::focus(task),
        None => crate::launcher::launch(app, b""),
    }
}

// ポインターが乗っているボタンを覚え、押したのと同じボタンの上で離したら実行する。
// busy はウィンドウを動かしている間など、バーが反応しないとき。menu は右のボタンを押したとき。バーが入力を使ったら true
pub fn bar_pointer(x: usize, y: usize, pressed: bool, held: bool, busy: bool, menu: bool) -> bool {
    if menu && !busy && y >= bar_top() {
        let app = match item_at(x, y) {
            Some(Item::Pin(app)) => Some(app),
            Some(Item::Task(task)) => process::apps().find(|&(other, _, _)| other == task).map(|(_, app, _)| app),
            _ => None,
        };
        if let Some(app) = app {
            crate::app_menu::open(app, x, bar_top(), Rect::new(0, 0, graphics::width(), bar_top() + 1), false);
        }
        return true;
    }
    let (before, down) = unsafe { (BAR_HOT, BAR_DOWN) };
    let over = if busy { None } else { item_at(x, y) };
    // 押している間は、押したボタンの上にいるかだけを見る
    let mut hot = over.filter(|&item| down.is_none_or(|down| down == item));
    let mut released = None;
    if pressed && !busy && y >= bar_top() {
        unsafe { BAR_DOWN = over };
        hot = over;
    } else if !held && down.is_some() {
        unsafe { BAR_DOWN = None };
        released = down.filter(|&item| hot == Some(item));
    }
    unsafe { BAR_HOT = hot };
    if hot != before || unsafe { BAR_DOWN } != down {
        redraw_bar();
    }
    if let Some(item) = released {
        fire(item);
    }
    down.is_some() || (pressed && !busy && y >= bar_top())
}

// 音量の表示。画面の下の中央に、少しの間だけ重ねる
const VOLUME_MS: u64 = 2000;
const VOLUME_PADDING: (usize, usize) = (16, 8);
const VOLUME_BOTTOM: usize = 60; // 画面の下端からの距離
static mut VOLUME_UNTIL: u64 = 0; // 消す時刻（起動からの ms）。0 = 出していない

pub fn show_volume(volume: Volume) {
    if booting() || crate::start_menu::is_open() || crate::app_menu::is_open() {
        return;
    }
    let mut text = *b"VOL: 00/00";
    for (at, number) in [(5, volume.level), (8, volume.max)] {
        text[at] += (number / 10 % 10) as u8;
        text[at + 1] += (number % 10) as u8;
    }
    let text: &[u8] = if volume.muted { b"VOL: MUTE" } else { &text };

    let (pad_x, pad_y) = VOLUME_PADDING;
    let (w, h) = (font::text_width(b"VOL: 00/00") + 2 * pad_x, font::LINE + 2 * pad_y);
    let (x, y) = (graphics::width().saturating_sub(w) / 2, graphics::height().saturating_sub(h + VOLUME_BOTTOM));
    graphics::show_overlay(x, y, w, h, || {
        graphics::rect(x, y, w, h, graphics::color::WHITE);
        font::draw_text(x + pad_x, y + pad_y, text, graphics::color::BLACK);
    });
    unsafe { VOLUME_UNTIL = timer::ticks() + VOLUME_MS };
}

// タイマー割り込みから 1ms ごとに呼ばれる
pub fn tick(ticks: u64) {
    if unsafe { BOOT_SCREEN == BootScreen::Splash } {
        if ticks % BOOT_REVEAL_MS == 0 {
            let first = boot_visible_rows(ticks - 1);
            let end = boot_visible_rows(ticks);
            if first < end {
                draw_boot_logo(first, end);
            }
        }
        if ticks % BOOT_DOT_MS == 0 {
            draw_boot_dots(ticks);
        }
        return;
    }
    unsafe {
        if VOLUME_UNTIL != 0 && ticks >= VOLUME_UNTIL {
            VOLUME_UNTIL = 0;
            if !crate::start_menu::is_open() && !crate::app_menu::is_open() {
                graphics::hide_overlay(); // スタートメニューを開いたときに、音量の表示はもう消えている
            }
        }
    }
}
