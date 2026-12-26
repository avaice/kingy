// トラックパッド。届いた指の位置を、crates/touchpad で操作に直して、マウスやキーと同じ道に渡す。
// 指の位置の届き方は機器によって違うので、ここでは扱わない（USB のものは usb_touchpad）
use crate::{graphics, io::without_interrupts, keyboard, mouse, process, system_ui, timer};
use ::touchpad::{Action, Direction, Frame, Gestures, MAX_SPEED, Settings, Size};

struct Pad {
    source: usize, // mouse::connect の番号
    gestures: Gestures,
    buttons: u8,
    foreground: usize,
}

static mut PAD: Option<Pad> = None;
static mut SETTINGS: Settings = Settings::DEFAULT;

// 割り込みを止めた状態で呼ぶ
fn pad() -> Option<&'static mut Pad> {
    unsafe { (*(&raw mut PAD)).as_mut() }
}

pub fn start(source: usize, size: Size) {
    without_interrupts(|| unsafe {
        PAD = Some(Pad { source, gestures: Gestures::new(size, graphics::pixel_width() as i32, SETTINGS), buttons: 0, foreground: 0 });
    });
}

pub fn stop() {
    without_interrupts(|| unsafe { PAD = None });
}

// 指の位置が届いた
pub fn frame(frame: &Frame) {
    without_interrupts(|| {
        let Some(pad) = pad() else { return };
        pad.gestures.settings = unsafe { SETTINGS };
        pad.gestures.width = graphics::pixel_width() as i32;
        let (source, buttons) = (pad.source, &mut pad.buttons);
        pad.gestures.frame(timer::ticks(), frame, &mut |action| act(source, buttons, action));
    });
}

fn act(source: usize, buttons: &mut u8, action: Action) {
    match action {
        Action::Move { dx, dy } => mouse::push(source, *buttons, dx, dy, 0),
        Action::Buttons(now) => {
            *buttons = now;
            mouse::push(source, now, 0, 0, 0);
        }
        Action::Scroll { dx, dy, phase } => mouse::scroll(source, *buttons, (dx, dy), phase),
        Action::Swipe { fingers, direction } => swipe(fingers, direction),
    }
}

// 今ある操作に割り当てる
fn swipe(fingers: usize, direction: Direction) {
    if cfg!(feature = "installer") || system_ui::booting() || process::confirming() || mouse::is_locked() {
        return;
    }
    match (fingers, direction) {
        (_, Direction::Up) => process::start_key(),
        (_, Direction::Down) => process::home(),
        (3, Direction::Right) => alt(0x4B), // Alt+←: 戻る
        (3, Direction::Left) => alt(0x4D),  // Alt+→: 進む
        (_, Direction::Left) => process::next(),
        (_, Direction::Right) => process::previous(),
    }
}

fn alt(arrow: u8) {
    for code in [0x38, 0xE0, arrow, 0xE0, arrow | 0x80, 0xB8] {
        keyboard::push(code);
    }
}

// キーを打った。しばらくは、触れたものを手のひらとみなす
pub fn typed() {
    without_interrupts(|| {
        if let Some(pad) = pad() {
            pad.gestures.typed(timer::ticks());
        }
    })
}

// ほかのマウスを使ったら、慣性を止める
pub fn mouse_used(source: usize) {
    if let Some(pad) = pad().filter(|pad| pad.source != source) {
        pad.gestures.halt();
    }
}

// タイマー割り込みから 1ms ごとに呼ぶ
pub fn tick() {
    let Some(pad) = pad() else { return };
    let foreground = process::foreground();
    if core::mem::replace(&mut pad.foreground, foreground) != foreground {
        pad.gestures.halt(); // 別のウィンドウまで動かさない
    }
    let (source, buttons) = (pad.source, &mut pad.buttons);
    pad.gestures.tick(timer::ticks(), &mut |action| act(source, buttons, action));
}

// 今の設定。トラックパッドがなければ None
pub fn settings() -> Option<Settings> {
    without_interrupts(|| pad().map(|_| unsafe { SETTINGS }))
}

pub fn set(speed: u64, tap: bool) {
    let speed = speed.clamp(1, MAX_SPEED as u64) as u8;
    without_interrupts(|| unsafe { SETTINGS = Settings { speed, tap } });
}
