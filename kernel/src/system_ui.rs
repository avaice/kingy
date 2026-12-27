use crate::{exception::{self, Fault}, font, graphics, kbmp, language, process, user};

static KINGY_BMP: &[u8] = include_bytes!("../../assets/kingy.kbmp");

// カーネルが描く画面：起動画面、アプリが落ちたときの画面、権限の確認、更新の書き込み。
// バーやメニューはシェル（デスクトップのアプリ）が描く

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
    Stalled,     // デスクトップが出ないまま時間がたった。点を止めて、ログを出す
    Fading(u64), // 始めたときの TSC
    Finished,
}

const FADE: u64 = 400; // ミリ秒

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

mod ripple;

pub fn draw_boot() {
    graphics::clear(graphics::color::BLACK);
}

pub fn boot_status(text: &'static [u8]) {
    crate::log::text(text);
}

// デスクトップが最初の画面を用意したら、点を集めてから表示する。点を止めた後なら、すぐに表示する。
pub fn ready_to_show() -> bool {
    matches!(unsafe { BOOT_SCREEN }, BootScreen::Stalled | BootScreen::Finished) || ripple::ready()
}

pub fn draw_confirmation(app: &[u8], question: &[u8]) {
    graphics::compose(|| {
        paint_confirmation(app, question);
        graphics::Rect::new(0, 0, graphics::width(), graphics::height()).pixels()
    });
}

fn confirmation_layout() -> (graphics::Rect, [graphics::Rect; 2]) {
    let width = graphics::width();
    let panel = width.min(600);
    let top = graphics::height().saturating_sub(144) / 2;
    let panel = graphics::Rect::new((width - panel) / 2, top, panel, 144);
    let button_width = panel.w.saturating_sub(50).min(260) / 2;
    let left = panel.right().saturating_sub(20 + 2 * button_width + 10);
    let y = panel.bottom() - 42;
    let deny = graphics::Rect::new(left, y, button_width, 28);
    let allow = graphics::Rect::new(deny.right() + 10, y, button_width, 28);
    (panel, [deny, allow])
}

// 確認文の 1 行に使える幅
pub fn question_width() -> usize {
    confirmation_layout().0.w.saturating_sub(40)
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
        graphics::Rect::new(0, 0, graphics::width(), graphics::height()).pixels()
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

    graphics::rect_rgb(0, 0, graphics::width(), graphics::height(), crate::desktop::BACKGROUND);
    let (panel, _) = confirmation_layout();
    graphics::rect(panel.x, panel.y, panel.w, panel.h, WHITE);
    graphics::rect(panel.x, panel.y, panel.w, 44, BLUE);

    let (len, _) = font::fit(app, app.len(), panel.w.saturating_sub(40), false);
    font::draw_text(panel.x + 20, panel.y + 8, &app[..len], WHITE);
    // 2 行目があれば、小さい文字で下に並べる
    match text.iter().position(|&b| b == b'\n') {
        Some(end) => {
            font::draw_text(panel.x + 20, panel.y + 52, &text[..end], BLACK);
            font::draw_small_text(panel.x + 20, panel.y + 80, &text[end + 1..], BLACK);
        }
        None => font::draw_text(panel.x + 20, panel.y + 60, text, BLACK),
    }
}

pub fn draw_home() {
    graphics::compose(|| {
        paint_home();
        graphics::Rect::new(0, 0, graphics::pixel_width(), graphics::pixel_height())
    });
}

// 起動画面を終える。ここからマウスを受け付ける
pub fn finish_boot() {
    graphics::end_fade();
    unsafe { BOOT_SCREEN = BootScreen::Finished };
}

// 起動画面から、show が合成する画面へフェードを始める。フェードできなければすぐに出す
pub fn fade_out(show: impl FnOnce()) {
    if booting() && graphics::begin_fade() {
        unsafe { BOOT_SCREEN = BootScreen::Fading(crate::entropy::rdtsc()) };
        show();
    } else {
        let boot = booting();
        finish_boot();
        show();
        if boot {
            ready();
        }
    }
}

// 起動画面が消えて、デスクトップが出た（./dev.sh check はこの行を待つ）
fn ready() {
    crate::js_driver::profiles::ready();
    crate::log::text(b"home: ready");
}

// フェードを進める。終わったら true。ホームのタスクから呼ぶ
pub fn fade_step() -> bool {
    let BootScreen::Fading(start) = (unsafe { BOOT_SCREEN }) else { return true };
    // 混ぜる間は割り込みを止めていてタイマーが進まないので、TSC で測る
    let elapsed = crate::entropy::rdtsc().wrapping_sub(start) / (crate::timer::tsc_hz() / 1000).max(1);
    if elapsed < FADE && graphics::fade((elapsed * 256 / FADE) as u32) {
        return false;
    }
    finish_boot();
    ready();
    true
}

fn paint_home() {
    finish_boot();
    if let Notice::Crushed(code, fault) = unsafe { NOTICE } {
        let bottom = graphics::height();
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
    crate::launcher::draw();
    if process::shell_failed() {
        let text = language::text(b"The desktop could not be started", "デスクトップを起動できませんでした".as_bytes());
        let (len, width) = font::fit(text, text.len(), graphics::width(), false);
        font::draw_text((graphics::width() - width) / 2, graphics::height() * 3 / 4, &text[..len], graphics::color::WHITE);
    }
}

// デスクトップのアプリが描くまでの背景。ロゴを画面の中央に小さく置く
pub fn paint_background() {
    graphics::rect_rgb(0, 0, graphics::width(), graphics::height(), crate::desktop::BACKGROUND);
    const SCALE: usize = 2;
    let kbmp = kbmp::read_kbmp(KINGY_BMP);
    let (w, h) = (kbmp.width as usize * SCALE, kbmp.height as usize * SCALE);
    kbmp::draw_kbmp(kbmp, (graphics::width() - w) / 2, graphics::height().saturating_sub(h) / 2, SCALE, true);
}

// デスクトップが出ないまま時間がたったら、点を止めて画面の上にログを出す（実機で原因を調べられるように）
pub fn show_stalled_boot() {
    unsafe {
        if BOOT_SCREEN == BootScreen::Splash {
            BOOT_SCREEN = BootScreen::Stalled;
        }
        if BOOT_SCREEN == BootScreen::Stalled {
            graphics::on_screen(crate::launcher::draw_log);
        }
    }
}

// タイマー割り込みから 1ms ごとに呼ばれる
pub fn tick(ticks: u64) {
    if unsafe { BOOT_SCREEN == BootScreen::Splash } {
        ripple::tick(ticks);
    }
}
