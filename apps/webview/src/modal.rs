// ページの alert・confirm・prompt。答えが出るまで JS に戻れないので、ここで入力を受けて画面に描き続ける。
// 文書と部品は JS を呼んだ側が使っている最中なので、さわらない。出ている絵を写しておいて、その上に描く
use crate::api::{DialogRequest, Static};
use crate::kit::Kit;
use crate::live::now_ms;
use crate::page::{self, message};
use crate::script::Step;
use crate::test::Shot;
use crate::wire;
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use kingy::ui::{Key, Keyboard};
use kingy::{PointerKind, Received, Surface};
use ui::{Event, Mods, Mouse, Point};
use web::Abort;

const TICK_MS: f64 = 30.0;   // カーソルの点滅などのために、部品に時刻を伝える間隔
const SETTLE_MS: f64 = 100.0; // 手順を流しているとき、入力のあと次の手順までに待つ時間
const MAX_WIDTH: i32 = 400;  // 文の幅（論理）
pub const MAX_COVERS: usize = 8; // 子のタスクのページより手前に出せるもの（カーネルの embed::COVERS）
const MAX_UNANSWERED: u32 = 100; // 出せないまま続けて頼まれたら、答えを待ち続けるスクリプトとみて打ち切る

// 絵を出す所と、入力の来る所
pub enum Place {
    None,                         // 画面がない。出さずに、取り消したことにする
    Window,                       // アプリのウィンドウ
    Child,                        // 子のタスクが受け持つ、ページの場所
    Memory(*mut u32, usize, usize), // 画面に出さずに動かしている（kingy.preview と test.json）。入力は steps から
}

struct Stage {
    place: Place,
    size: (usize, usize), // Child の、ページの大きさ（画素）
    keyboard: Keyboard,
    late: VecDeque<u64>,     // 出す前に押していたボタンを離した。閉じた後でページに渡す
    mail: VecDeque<Vec<u8>>, // 出している間に届いた、親からの知らせ
    closing: bool,           // 出している間に、ウィンドウを閉じるように頼まれた
    quiet: bool,             // ページを離れるところ（beforeunload）なので、出さない
    leaving: bool,           // 利用者がほかのページへ移るところ。今のページには出させない
    shown: bool,             // 出した。画面を描き直す
    closed: u64,             // 最後に閉じた時刻
    steps: VecDeque<Step>,
    shots: Vec<Shot>,
    unanswered: u32,         // 出せずに、取り消したことにした回数
    children: Vec<(u64, Vec<[u32; 4]>)>, // 子のタスクと、その場所・手前に出すもの
    focus: u64,              // キーを渡している子（0 なら自分）
}

static STAGE: Static<Stage> = Static(UnsafeCell::new(Stage {
    place: Place::None,
    size: (0, 0),
    keyboard: Keyboard::new(),
    late: VecDeque::new(),
    mail: VecDeque::new(),
    closing: false,
    quiet: false,
    leaving: false,
    shown: false,
    closed: 0,
    steps: VecDeque::new(),
    shots: Vec::new(),
    unanswered: 0,
    children: Vec::new(),
    focus: 0,
}));

pub fn set_place(place: Place) {
    STAGE.get().place = place;
}

// 子のタスクの場所と、手前に出すものをカーネルに伝える
pub fn place_child(child: u64, rects: Vec<[u32; 4]>) {
    kingy::place_child(child, &rects);
    remove_child(child);
    STAGE.get().children.push((child, rects));
}

pub fn remove_child(child: u64) {
    STAGE.get().children.retain(|(other, _)| *other != child);
}

pub fn focus_child(child: u64) {
    STAGE.get().focus = child;
    kingy::focus_child(child);
}

// ダイアログを出している間、cover を子のタスクのページより手前に出す
fn cover_children(cover: &[[u32; 4]]) {
    for (child, rects) in &STAGE.get().children {
        if let Some((area, covers)) = rects.split_first() {
            let mut all = vec![*area];
            all.extend(cover.iter().chain(covers).take(MAX_COVERS));
            kingy::place_child(*child, &all);
        }
    }
}

pub fn set_size(size: (usize, usize)) {
    STAGE.get().size = size;
}

// 修飾キーの状態を、ダイアログを出している間も追う
pub fn keyboard() -> &'static mut Keyboard {
    &mut STAGE.get().keyboard
}

pub fn pointer_event() -> Option<u64> {
    STAGE.get().late.pop_front().or_else(kingy::poll_pointer_event)
}

pub fn late_pointer() -> Option<u64> {
    STAGE.get().late.pop_front()
}

// 親からの知らせを buf に受け取る
pub fn receive(buf: &mut [u8]) -> Option<usize> {
    if let Some(data) = STAGE.get().mail.pop_front() {
        buf[..data.len()].copy_from_slice(&data);
        return Some(data.len());
    }
    match kingy::receive(0, buf) {
        Some(Received::Message(n)) => Some(n.min(buf.len())),
        _ => None,
    }
}

pub fn close_requested() -> bool {
    STAGE.get().unanswered = 0;
    core::mem::take(&mut STAGE.get().closing) || kingy::poll_close_request()
}

pub fn closed() -> u64 {
    STAGE.get().closed
}

pub fn take_shown() -> bool {
    core::mem::take(&mut STAGE.get().shown)
}

// ページを動かすループの 1 周ごとに呼ぶ
pub fn set_leaving(leaving: bool) {
    STAGE.get().leaving = leaving;
    STAGE.get().unanswered = 0;
}

// f の間は、ダイアログを出さない
pub fn quietly<R>(f: impl FnOnce() -> R) -> R {
    STAGE.get().quiet = true;
    STAGE.get().unanswered = 0;
    let result = f();
    STAGE.get().quiet = false;
    result
}

pub fn set_steps(steps: impl IntoIterator<Item = Step>) {
    STAGE.get().steps = steps.into_iter().collect();
}

pub fn next_step() -> Option<Step> {
    STAGE.get().unanswered = 0;
    STAGE.get().steps.pop_front()
}

pub fn take_shots() -> Vec<Shot> {
    core::mem::take(&mut STAGE.get().shots)
}

// 別のページへ移るか、閉じるところか
fn leaving(stage: &Stage) -> bool {
    stage.leaving || stage.closing || stage.mail.iter().any(|data| data.first().is_some_and(|&kind| message::leaves(kind)))
}

// 出せないので、取り消したことにする。移る・閉じるときも、同じ文書に残ることがあるので、すぐには打ち切らない
fn unanswered() -> Result<Option<String>, Abort> {
    let stage = STAGE.get();
    stage.unanswered += 1;
    if stage.unanswered > MAX_UNANSWERED { Err(Abort) } else { Ok(None) }
}

struct Canvas {
    surface: Surface,
    screen: (u64, u64), // surface を借りたときの画面の大きさ（論理）
    width: usize,
    height: usize,
    below: Vec<u32>, // ダイアログの下の絵（width × height）
}

impl Canvas {
    fn open() -> Option<Canvas> {
        let stage = STAGE.get();
        let screen = kingy::screen_size();
        let surface = match stage.place {
            Place::None => return None,
            Place::Window | Place::Child => kingy::surface()?,
            Place::Memory(pixels, width, height) => Surface::memory(unsafe { core::slice::from_raw_parts_mut(pixels, width * height) }, width, height, 100),
        };
        let (width, height) = match stage.place {
            Place::Child => (stage.size.0.min(surface.width), stage.size.1.min(surface.height)),
            _ => (surface.width, surface.height),
        };
        if width == 0 || height == 0 {
            return None;
        }
        let mut canvas = Canvas { surface, screen, width, height, below: vec![0; width * height] };
        let stride = canvas.surface.stride;
        for (to, from) in canvas.below.chunks_mut(width).zip(canvas.surface.pixels().chunks(stride)) {
            to.copy_from_slice(&from[..width]);
        }
        Some(canvas)
    }

    // 下の絵を戻す
    fn restore(&mut self) {
        let stride = self.surface.stride;
        for (to, from) in self.surface.pixels().chunks_mut(stride).zip(self.below.chunks(self.width)) {
            to[..self.width].copy_from_slice(from);
        }
        self.surface.present(0, 0, self.width, self.height);
    }

    // 大きさが変わった。下の絵は、並べ直すまで左上に置いておく
    fn resize(self) -> Option<Canvas> {
        let mut fresh = Canvas::open()?;
        fresh.below.fill(0xFFFFFF);
        let width = fresh.width;
        for (to, from) in fresh.below.chunks_mut(width).zip(self.below.chunks(self.width)) {
            let n = width.min(self.width);
            to[..n].copy_from_slice(&from[..n]);
        }
        fresh.restore();
        Some(fresh)
    }

    // 変わった所を描く。画面の大きさが変わっていたら false
    fn draw(&mut self, kit: &mut Kit) -> bool {
        let (width, height, stride) = (self.width, self.height, self.surface.stride);
        let below = &self.below;
        let shown = kit.paint(self.surface.pixels(), width, height, stride, false, |pixels, [x, y, w, h]| {
            let (x0, x1) = (x.max(0) as usize, ((x + w).max(0) as usize).min(width));
            for row in y.max(0) as usize..((y + h).max(0) as usize).min(height) {
                if x0 < x1 {
                    pixels[row * stride + x0..row * stride + x1].copy_from_slice(&below[row * width + x0..row * width + x1]);
                }
            }
        });
        let Some([x, y, w, h]) = shown else { return true };
        let (x0, y0) = (x.max(0), y.max(0));
        let (x1, y1) = ((x + w).min(width as i32), (y + h).min(height as i32));
        x1 <= x0 || y1 <= y0 || self.surface.present(x0 as usize, y0 as usize, (x1 - x0) as usize, (y1 - y0) as usize)
    }
}

// 画面に出さずに動かしているときの、手順からの入力
#[derive(Default)]
struct Script {
    until: f64,
    keys: VecDeque<u8>,
    pointers: VecDeque<u64>,
}

impl Script {
    // 次の手順に進む。ダイアログに渡せる手順がなければ false
    fn advance(&mut self, canvas: &mut Canvas) -> bool {
        let now = now_ms();
        if now < self.until {
            return true;
        }
        let stage = STAGE.get();
        self.until = now + SETTLE_MS;
        match stage.steps.pop_front() {
            Some(Step::Wait(ms)) => self.until = now + ms as f64,
            Some(Step::Keys(codes)) => self.keys.extend(codes),
            Some(Step::Pointer(events)) => self.pointers.extend(events),
            Some(Step::Shot(name)) => stage.shots.push(Shot { name, width: canvas.width, height: canvas.height, pixels: canvas.surface.pixels().to_vec() }),
            // 要素を探す手順は、ダイアログを閉じてから流す
            Some(step @ Step::Press(..)) => {
                stage.steps.push_front(step);
                return false;
            }
            None => return false,
        }
        true
    }
}

// ダイアログを出して、答えを待つ。field は入力欄の初めの字。取り消したら None、スクリプトを打ち切るなら Err
pub fn ask(title: &str, text: &str, field: Option<&str>, cancel: bool) -> Result<Option<String>, Abort> {
    let stage = STAGE.get();
    if stage.quiet || leaving(stage) {
        return unanswered();
    }
    let Some(mut canvas) = Canvas::open() else { return unanswered() };
    let Some(mut kit) = Kit::new(canvas.surface.scale as i32) else { return unanswered() };
    let room = |canvas: &Canvas| (canvas.width as i32 * 100 / canvas.surface.scale as i32, canvas.height as i32 * 100 / canvas.surface.scale as i32);
    let (width, height) = room(&canvas);
    let width = (width - 48).clamp(80, MAX_WIDTH);
    let rows = (height - if field.is_some() { 130 } else { 96 }) / 18;
    let mut buttons = vec![String::from("OK")];
    if cancel {
        buttons.push(kingy::tr("Cancel", "キャンセル").into());
    }
    let title = kit.fit_end(title, width - 40);
    let text = kit.wrap(text, width, rows.max(1) as usize);
    kit.dialog(DialogRequest {
        title,
        text,
        warning: false,
        default: 0,
        cancel: buttons.len() - 1,
        buttons,
        field: field.map(String::from),
        callback: Box::new(|_, _, _| {}),
    });
    let window = matches!(stage.place, Place::Window);
    let answer = run(&mut kit, &mut canvas, cancel);
    canvas.restore();
    if window {
        kingy::set_overlays(&[], 0);
        cover_children(&[]);
        kingy::focus_child(stage.focus);
    }
    stage.shown = true;
    stage.closed = kingy::ticks();
    answer
}

fn run(kit: &mut Kit, canvas: &mut Canvas, cancel: bool) -> Result<Option<String>, Abort> {
    let doc = engine::parse(b"");
    let stage = STAGE.get();
    let headless = matches!(stage.place, Place::Memory(..));
    let mut script = Script { until: now_ms() + SETTLE_MS, ..Script::default() }; // 描いてから、手順を流す
    let mut buf = vec![0u8; if matches!(stage.place, Place::Child) { 64 << 10 } else { 0 }];
    let mut pressed = [false; 2]; // 出してから押したボタン
    let mut overlay = Vec::new();
    let mut last = f64::MIN;
    loop {
        let mut resized = false;
        match stage.place {
            Place::Child => {
                while let Some(Received::Message(n)) = kingy::receive(0, &mut buf) {
                    let data = &buf[..n.min(buf.len())];
                    if data.first() == Some(&message::SIZE)
                        && let Some((width, height, _)) = page::decode_size(&data[1..])
                    {
                        stage.size = (width, height);
                        resized = true;
                    }
                    // アプリのメニューの編集は、ダイアログの入力欄にする
                    if data.first() == Some(&message::EDIT) {
                        if let Some(key) = core::str::from_utf8(&data[1..]).ok().and_then(crate::clip::key) {
                            kit.key(Key::Character(key), false, false, true, &doc);
                        }
                        continue;
                    }
                    stage.mail.push_back(data.to_vec());
                }
            }
            Place::Window => {
                stage.closing |= kingy::poll_close_request();
                kingy::focus_child(0); // 子のタスクのページをクリックすると、キーの送り先がそこへ移る
                resized = kingy::screen_size() != canvas.screen;
            }
            Place::Memory(..) if !script.advance(canvas) => return unanswered(),
            _ => {}
        }
        if leaving(stage) {
            return unanswered();
        }
        // 答えた後のキーは、ページに残しておく
        while !kit.answered() && let Some(code) = if headless { script.keys.pop_front().map(u16::from) } else { kingy::get_key_code() } {
            let Some(key) = stage.keyboard.process(code) else { continue };
            let mods = (stage.keyboard.shift_pressed(), stage.keyboard.ctrl_pressed(), stage.keyboard.alt_pressed());
            let numpad = stage.keyboard.numpad();
            if matches!(stage.place, Place::Child) && page::reserved(key, mods) {
                page::send_key(key, mods, numpad);
            } else {
                kit.key(key, numpad, mods.0, mods.1, &doc);
            }
        }
        if headless {
            let _ = kingy::get_key_code(); // 時計を進めて、他のタスクに順番を譲る
        }
        while !kit.answered() && let Some(event) = if headless { script.pointers.pop_front() } else { kingy::poll_pointer_event() } {
            if kingy::scroll_event(event).is_some() {
                continue;
            }
            let Some(pointer) = kingy::pointer_event(event) else { continue };
            let px = |v: i64| (v * canvas.surface.scale as i64 / 100) as i32;
            let at = Point { x: px(pointer.x), y: px(pointer.y) };
            let which = |button| if button == kingy::MouseButton::Right { (Mouse::Right, 1) } else { (Mouse::Left, 0) };
            match pointer.kind {
                PointerKind::Move => drop(kit.event(Event::Move(at), &doc)),
                PointerKind::Leave => drop(kit.event(Event::Leave, &doc)),
                PointerKind::Wheel(_) => {}
                PointerKind::Down(button) => {
                    if matches!(stage.place, Place::Child) {
                        wire::tell(message::PRESSED, &[]);
                    }
                    let (mouse, index) = which(button);
                    pressed[index] = true;
                    if let Some(hit) = kit.candidate_at(at) {
                        if let (0, Some(key)) = (index, hit) {
                            kit.key(key, false, false, false, &doc);
                        }
                        continue;
                    }
                    let mods = Mods { shift: stage.keyboard.shift_pressed(), ctrl: stage.keyboard.ctrl_pressed(), alt: false };
                    kit.event(Event::Down(at, mouse, mods), &doc);
                }
                PointerKind::Up(button) => {
                    let (mouse, index) = which(button);
                    if core::mem::take(&mut pressed[index]) {
                        kit.event(Event::Up(at, mouse), &doc);
                    } else {
                        stage.late.push_back(event);
                    }
                }
            }
        }
        let now = now_ms();
        if now - last >= TICK_MS {
            last = now;
            kit.event(Event::Tick(now as u32), &doc);
        }
        kit.ime_idle();
        if let Some((_, button, text)) = kit.take_answers().pop() {
            if !script.keys.is_empty() {
                stage.steps.push_front(Step::Keys(script.keys.into()));
            }
            stage.unanswered = 0;
            return Ok((!cancel || button == 0).then_some(text));
        }
        if resized || !canvas.draw(kit) {
            let empty = Canvas { surface: Surface::memory(&mut [], 0, 0, 100), screen: (0, 0), width: 1, height: 0, below: Vec::new() };
            let Some(fresh) = core::mem::replace(canvas, empty).resize() else { return unanswered() };
            *canvas = fresh;
            kit.touch([0, 0, canvas.width as i32, canvas.height as i32]);
            canvas.draw(kit);
        }
        let front: Vec<[u32; 4]> = kit.dialog_rect().into_iter().chain(kit.candidate_rect()).map(|rect| rect.map(|v| v.max(0) as u32)).collect();
        if matches!(stage.place, Place::Window) && front != overlay {
            kingy::set_overlays(&front, 0); // デスクトップなら、ほかのウィンドウより手前に出す
            cover_children(&front);
            overlay = front;
        }
        if !headless {
            kingy::wait(TICK_MS as u64);
        }
    }
}

// ダイアログの題名。だれが出しているかを、ページが偽れないようにする
pub fn title(url: &str, app: Option<String>) -> String {
    if let Some(name) = app {
        return name;
    }
    let url = web::url::Url::parse(url, None).filter(|url| matches!(url.scheme.as_str(), "http" | "https"));
    match url.map(|url| url.origin()) {
        Some(origin) => {
            let host = origin.split_once("://").map_or(&*origin, |(_, host)| host);
            if kingy::language() == kingy::Language::Japanese { alloc::format!("{host} の内容") } else { alloc::format!("{host} says") }
        }
        None => kingy::tr("This page says", "このページの内容").into(),
    }
}
