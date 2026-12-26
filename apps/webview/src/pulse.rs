// スクリプトが長く動いている間のスクロールと、動画の再生。エンジンが一定の仕事の量ごとに beat を呼ぶ（jsparse::pulse）。
// スクリプトから見えるもの（スクロール位置や文書）は変えず、最後に描いた並びをずらして出すだけにする。
// 入力は捨てずに modal に残し、スクリプトが終わってから、いつもの道でページに渡す
use crate::api::Static;
use crate::frame::{Frame, union};
use crate::kit::Kit;
use crate::live::{self, MEDIA_MS, now_ms};
use crate::modal;
use crate::styled::Screen;
use crate::view::intersect;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::{RefCell, UnsafeCell};
use engine::NodeId;
use kingy::{PointerKind, Scroll, ScrollPhase, Surface};
use ui::Point;
use web::Page;

const FRAME_MS: f64 = 12.0;  // 描いてから、次に描くまで
const STACK: usize = 256 << 10; // スクリプトがスタックをこれより使っていたら、描かない（アプリのスタックは 1MB）

// ページのなめらかなスクロールの途中（glide.rs）
#[derive(Clone, Copy)]
pub struct Gliding {
    pub from: (i32, i32),
    pub to: (i32, i32),
    pub start: f64,
    pub ms: f64,
}

impl Gliding {
    pub fn at(&self, now: f64) -> (i32, i32) {
        let t = ((now - self.start) / self.ms).clamp(0.0, 1.0);
        let rest = (1.0 - t) * (1.0 - t) * (1.0 - t);
        let step = |from: i32, to: i32| to - (f64::from(to - from) * rest) as i32;
        (step(self.from.0, self.to.0), step(self.from.1, self.to.1))
    }

    // 画面では lead まで進んでいるとき、戻らずに続ける
    pub fn lead(self, lead: (i32, i32), now: f64) -> Gliding {
        let at = self.at(now);
        let from = further(lead, at, self.to);
        if from == at { self } else { Gliding { from, to: self.to, start: now, ms: crate::glide::USER_MS } }
    }
}

// at から to へ動くときに、lead まで進んだ位置。行き過ぎず、戻らない
pub fn further(lead: (i32, i32), at: (i32, i32), to: (i32, i32)) -> (i32, i32) {
    let axis = |lead: i32, at: i32, to: i32| lead.clamp(at.min(to), at.max(to));
    (axis(lead.0, at.0, to.0), axis(lead.1, at.1, to.1))
}

// スクリプトを動かす前のページの様子
pub struct Ground {
    pub screen: Rc<RefCell<Screen>>,
    pub page: *mut Page,
    pub area: [i32; 4], // 文書を出す四角
    pub scale: u32,
    pub at: (i32, i32),
    pub fine: (f64, f64),
    pub min: (i32, i32),
    pub max: (i32, i32),
    pub locked: (bool, bool),
    pub glide: Option<Gliding>,
    pub over: Vec<[i32; 4]>, // 文書の上に部品を描いた所
    pub bar: Option<[i32; 4]>,
}

// ページに渡すポインタのイベント
#[derive(Clone, Copy)]
pub struct Turn {
    pub at: Point,       // 画素
    pub by: (i32, i32),  // トラックパッドのスクロール（論理座標）
    pub notches: i32,    // ホイールの目盛り
    pub phase: ScrollPhase,
}

impl Turn {
    // at（画素）での、トラックパッドのスクロール
    pub fn fine(at: Point, scroll: &Scroll) -> Turn {
        Turn { at, by: (scroll.dx, scroll.dy), notches: 0, phase: scroll.phase }
    }

    fn way(&self) -> (i32, i32) {
        (self.by.0.signum(), (self.by.1 + self.notches).signum())
    }

    // 続けて届いたトラックパッドのスクロールを、1 つにまとめて渡すか
    pub fn joins(&self, next: &Turn) -> bool {
        let turned = |a: i32, b: i32| a.signum() * b.signum() < 0;
        // 動かし始めと慣性は、前の動きと分ける
        let same = next.phase == self.phase && next.phase != ScrollPhase::Start || (self.phase, next.phase) == (ScrollPhase::Start, ScrollPhase::Move);
        same && self.at == next.at && !turned(self.by.0, next.by.0) && !turned(self.by.1, next.by.1)
    }

    pub fn join(&mut self, next: &Turn) {
        self.by = (self.by.0.saturating_add(next.by.0), self.by.1.saturating_add(next.by.1));
    }
}

// 動画のあるページ。画面に出せないとき（ground がないとき）も、音は進める
struct Playing {
    page: *mut Page,
    screen: Rc<RefCell<Screen>>,
    pcm: Rc<RefCell<Vec<i16>>>, // まだ音の機器に渡せていない音
}

struct Stage {
    surface: *mut Surface, // ページのループが持つ面。null なら動かさない
    base: usize,           // start を呼んだときのスタックの位置
    playing: Vec<Playing>,
    play_at: f64, // 次に動画を進める時刻
    ground: Option<Ground>,
    giving: Option<Turn>, // ページに渡している途中のイベント
    spent: bool, // 次に指を動かし始めるまで、トラックパッドのスクロールを使わない
    busy: bool,
    drawn: f64,        // 最後に描いた時刻
    shown: (i32, i32), // 画面に出ている位置
    glide: Option<Gliding>, // 画面でのなめらかなスクロール。渡していない目盛りの分も進める
    notches: i32,      // glide の行き先に足してある、渡していないホイールの目盛り
    moved: bool,       // lend の後で描いた
    seen: Option<(i32, i32)>, // 先に描いた、画面に出ている位置
    lead: Option<(i32, i32)>, // glide を、ページの位置より先に描いた量
    bar: Option<(u32, Kit)>,
}

static STAGE: Static<Stage> = Static(UnsafeCell::new(Stage {
    surface: core::ptr::null_mut(),
    base: 0,
    playing: Vec::new(),
    play_at: 0.0,
    ground: None,
    giving: None,
    spent: false,
    busy: false,
    drawn: 0.0,
    shown: (0, 0),
    glide: None,
    notches: 0,
    moved: false,
    seen: None,
    lead: None,
    bar: None,
}));

fn stack() -> usize {
    let marker = 0u8;
    &raw const marker as usize
}

// 子のタスクで、ページを動かし始める。surface は、ページのループが描く面
pub fn start(surface: *mut Surface) {
    let stage = STAGE.get();
    (stage.surface, stage.base) = (surface, stack());
    i3engine_js::pulse::set(Some(beat));
}

pub fn running() -> bool {
    !STAGE.get().surface.is_null()
}

// page を捨てる
pub fn forget(page: *mut Page) {
    play(page, None);
    let stage = STAGE.get();
    if stage.ground.as_ref().is_some_and(|ground| ground.page == page) {
        stage.ground = None;
    }
}

// page の動画を、スクリプトの間も進める。None なら進めない
pub fn play(page: *mut Page, with: Option<(Rc<RefCell<Screen>>, Rc<RefCell<Vec<i16>>>)>) {
    let stage = STAGE.get();
    match with {
        Some(_) if !running() => {}
        Some((screen, pcm)) => {
            stage.play_at = now_ms() + MEDIA_MS;
            if !stage.playing.iter().any(|playing| playing.page == page) {
                stage.playing.push(Playing { page, screen, pcm });
            }
        }
        None => stage.playing.retain(|playing| playing.page != page),
    }
}

// reclaim まで、ground のページを、スクリプトの間も動かす
pub fn lend(ground: Ground) {
    let stage = STAGE.get();
    if stage.lead.is_none() {
        stage.shown = ground.at;
    }
    stage.glide = ground.glide.map(|glide| stage.lead.map_or(glide, |(x, y)| glide.lead((ground.at.0.saturating_add(x), ground.at.1.saturating_add(y)), now_ms())));
    (stage.ground, stage.notches) = (Some(ground), 0);
}

// ページに渡すところのイベント。渡し終えたら None
pub fn giving(turn: Option<Turn>) {
    STAGE.get().giving = turn;
}

// 戻る・進むに使った動きの残りか
pub fn spend(spent: bool) {
    STAGE.get().spent = spent;
}

// lend で貸したものを返す。その間に描いたか
pub fn reclaim() -> bool {
    let stage = STAGE.get();
    stage.ground = None;
    core::mem::take(&mut stage.moved)
}

// なめらかなスクロールを、ページの位置より先に描いた量
pub fn take_lead() -> Option<(i32, i32)> {
    STAGE.get().lead.take()
}

// ページのループより先に描いていれば、画面に出ている位置
pub fn take_seen() -> Option<(i32, i32)> {
    STAGE.get().seen.take()
}

// take_lead のうち、まだページに移していない分を戻す
pub fn keep_lead(lead: Option<(i32, i32)>) {
    STAGE.get().lead = lead;
}

// ページのループが描いた
pub fn drawn() {
    STAGE.get().drawn = now_ms();
}

// ホイール 1 目盛りで動く量（画素）
fn notch(scale: u32) -> i32 {
    (crate::frame::WHEEL * i64::from(scale) / 100) as i32
}

// (dx, dy) へ動かすと、ページが動くか
fn moves_page(ground: &Ground, node: NodeId, screen: &Screen, (dx, dy): (i32, i32)) -> bool {
    let Some(doc) = screen.doc() else { return false };
    // iframe と、中でスクロールする欄は、ページのループに任せる
    let own = [engine::names::IFRAME, engine::names::TEXTAREA, engine::names::INPUT, engine::names::SELECT];
    if own.iter().any(|&name| doc.is_html(node, name)) || screen.scroller_from(node, dx, dy).is_some() {
        return false;
    }
    // SAFETY: Page は Live がある間は動かず、Live を捨てるときに forget を呼ぶ
    let page = unsafe { ground.page.as_ref() };
    page.is_none_or(|page| !web::events::may_hold_wheel(page, node))
}

// from から、トラックパッドのまとまりを順に渡した後の位置
fn travel(ground: &Ground, fine: &[(i32, i32)], from: (i32, i32), clamp: impl Fn((i32, i32)) -> (i32, i32)) -> (i32, i32) {
    let device = |v: i32| f64::from(v) * f64::from(ground.scale) / 100.0;
    let (mut at, mut rest) = (from, ground.fine);
    for by in fine {
        let (x, y) = (rest.0 + device(by.0), rest.1 + device(by.1));
        rest = (x - f64::from(x as i32), y - f64::from(y as i32));
        at = clamp((at.0.saturating_add(x as i32), at.1.saturating_add(y as i32)));
    }
    at
}

fn beat() {
    if !kingy::thread::is_first() {
        return;
    }
    let stage = STAGE.get();
    if stage.busy || stage.ground.is_none() && stage.playing.is_empty() || stage.base.saturating_sub(stack()) > STACK {
        return;
    }
    let start = now_ms();
    stage.busy = true;
    let played = !stage.playing.is_empty() && start >= stage.play_at;
    if played {
        for playing in &stage.playing {
            // SAFETY: Page は Live がある間は動かず、Live を捨てるときに forget を呼ぶ
            if let Some(page) = unsafe { playing.page.as_mut() } {
                live::play_on(page, &playing.screen, &playing.pcm, start);
            }
        }
    }
    let now = now_ms();
    let drew = now - stage.drawn >= FRAME_MS && show(stage, now);
    // 復号や描画が遅くても、スクリプトに同じだけの時間を残す
    let end = now_ms();
    if played {
        stage.play_at = end + MEDIA_MS.max(end - start);
    }
    if drew {
        stage.drawn = end + (end - start - FRAME_MS).max(0.0);
    }
    stage.busy = false;
}

// 待っているイベントを、ページに渡るのと同じ形にする。スクロールでなければ None
fn turn(event: u64, scale: u32) -> Option<Turn> {
    let px = |v: i64| (v * i64::from(scale) / 100) as i32;
    if let Some(scroll) = kingy::scroll_event(event) {
        return Some(Turn::fine(Point { x: px(scroll.x), y: px(scroll.y) }, &scroll));
    }
    let pointer = kingy::pointer_event(event)?;
    let PointerKind::Wheel(notches) = pointer.kind else { return None };
    Some(Turn { at: Point { x: px(pointer.x), y: px(pointer.y) }, by: (0, 0), notches: notches.into(), phase: ScrollPhase::Inertia })
}

// スクロールした位置と、動画の新しいフレームを画面に出す
fn show(stage: &mut Stage, now: f64) -> bool {
    let Some(ground) = stage.ground.as_mut() else { return false };
    // 並べている途中なら、次に回す
    let Ok(mut screen) = ground.screen.try_borrow_mut() else { return false };
    // SAFETY: ページのループの面。スクリプトの間、ループは使わない
    let Some(surface) = (unsafe { stage.surface.as_mut() }) else { return false };
    modal::gather_pointers();
    let clamp = |(x, y): (i32, i32)| {
        let x = if ground.locked.0 { ground.at.0 } else { x.clamp(ground.min.0, ground.max.0) };
        (x, if ground.locked.1 { ground.at.1 } else { y.clamp(ground.min.1, ground.max.1) })
    };
    // どこに届くかは、渡すときと同じまとまりごとに、そのときのページの位置で調べる
    let mut notches = 0;
    let mut fine: Vec<(i32, i32)> = Vec::new(); // トラックパッドのまとまり
    let mut open: Option<Turn> = None;          // 続きを足せるまとまり
    let mut spent = stage.spent;
    let mut last = None;                        // ページが動くと分かった場所と向きと位置
    let waiting = modal::waiting_pointers().map(|event| (Some(event), turn(event, ground.scale)));
    for (event, next) in stage.giving.map(|turn| (None, Some(turn))).into_iter().chain(waiting) {
        let Some(next) = next else {
            if event.and_then(kingy::pointer_event).is_some_and(|pointer| matches!(pointer.kind, PointerKind::Move | PointerKind::Leave)) {
                open = None;
                continue;
            }
            break;
        };
        if next.notches == 0 {
            spent &= next.phase != ScrollPhase::Start;
            if spent {
                continue;
            }
        }
        if modal::keyboard().shift_pressed() || modal::keyboard().ctrl_pressed() {
            break;
        }
        // まとめた後の向きで調べる
        let mut next = next;
        if next.notches == 0
            && let Some(mut turn) = open.take_if(|turn| turn.joins(&next))
        {
            fine.pop();
            turn.join(&next);
            next = turn;
        }
        // なめらかなスクロールに重なると、渡すときの位置は前もって分からない
        if !fine.is_empty() && (ground.glide.is_some() || notches != 0) {
            break;
        }
        let at = travel(ground, &fine, ground.at, clamp);
        let key = (next.at, next.way(), at);
        if last != Some(key) {
            let (x, y) = (next.at.x - ground.area[0] + at.0, next.at.y - ground.area[1] + at.1);
            if !crate::frame::inside(ground.area, next.at) || !screen.element_at(x, y).is_some_and(|node| moves_page(ground, node, &screen, next.way())) {
                break;
            }
            last = Some(key);
        }
        if next.notches == 0 {
            fine.push(next.by);
        }
        // 渡している途中のものには、もう足せない
        open = (event.is_some() && next.notches == 0).then_some(next);
        notches += next.notches;
    }
    let led = stage.lead.map(|lead| (ground.at.0.saturating_add(lead.0), ground.at.1.saturating_add(lead.1)));
    if notches != stage.notches {
        let rest = ground.glide.map_or(ground.at, |glide| glide.to);
        let to = clamp((rest.0, rest.1.saturating_add(notch(ground.scale) * notches)));
        let at = stage.glide.map_or(ground.at, |glide| glide.at(now));
        let from = further(led.unwrap_or(at), at, to);
        stage.glide = Some(Gliding { from, to, start: now, ms: crate::glide::USER_MS });
        stage.notches = notches;
    }
    let base = stage.glide.map_or(ground.at, |glide| glide.at(now));
    let to = travel(ground, &fine, base, clamp);
    let still = to == stage.shown;
    if still && !screen.has_fresh_video() {
        return false;
    }
    let (width, height, stride) = (surface.width, surface.height, surface.stride);
    let [x, y, w, h] = ground.area;
    if surface.scale as u32 != ground.scale || x < 0 || y < 0 || (x + w) as usize > width || (y + h) as usize > height {
        return false; // 大きさが変わった。並べ直してから出す
    }
    let over = if still { Vec::new() } else { core::mem::take(&mut ground.over) };
    let mut changed = screen.draw_moved(surface.pixels(), stride, ground.area, to, &over);
    drop(screen);
    if !still {
        (stage.shown, stage.seen, stage.lead) = (to, Some(to), Some((base.0 - ground.at.0, base.1 - ground.at.1)));
    }
    // 上に重ねた部品を消したら、ページのループに描き直してもらう
    stage.moved |= !still || changed.is_some_and(|rect| ground.over.iter().any(|&over| intersect(over, rect).is_some()));
    if let Some(bar) = ground.bar.filter(|_| !still) {
        if stage.bar.as_ref().is_none_or(|(scale, _)| *scale != ground.scale) {
            stage.bar = Kit::new(ground.scale as i32).map(|kit| (ground.scale, kit));
        }
        if let Some((_, kit)) = stage.bar.as_mut() {
            Frame::set_bar(kit, bar, ground.scale, (ground.max.1 + h) as u32, to.1 as u32);
            kit.touch(bar); // ページのループも同じ所に描く
            changed = union(changed, kit.paint(surface.pixels(), width, height, stride, false, |_, _| {}));
        }
    }
    let Some([x, y, w, h]) = changed else { return true };
    let (x0, y0) = (x.max(0) as usize, y.max(0) as usize);
    let (x1, y1) = (((x + w).max(0) as usize).min(width), ((y + h).max(0) as usize).min(height));
    x1 <= x0 || y1 <= y0 || surface.present(x0, y0, x1 - x0, y1 - y0)
}
