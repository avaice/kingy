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
use i3engine_js::Vm;
use kingy::PointerKind;
use ui::Point;

const FRAME_MS: f64 = 12.0;  // 描いてから、次に描くまで
const LATCH_MS: f64 = 500.0; // 続けて動かしている間は、始めに決めた相手を動かす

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
}

// スクリプトを動かす前のページの様子
pub struct Ground {
    pub screen: Rc<RefCell<Screen>>,
    pub vm: *const Vm,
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

// 動画のあるページ。画面に出せないとき（ground がないとき）も、音は進める
struct Playing {
    vm: *const Vm,
    screen: Rc<RefCell<Screen>>,
    pcm: Rc<RefCell<Vec<i16>>>, // まだ音の機器に渡せていない音
}

struct Stage {
    running: bool,
    playing: Vec<Playing>,
    played: f64,         // 最後に動画を進めた時刻
    ground: Option<Ground>,
    busy: bool,
    drawn: f64,          // 最後に描いた時刻
    shown: (i32, i32),   // 画面に出ている位置
    by: (i32, i32),      // ページに渡している途中のスクロール（論理座標）
    notches: i32,        // glide に足した、残っているホイールの目盛り
    moved: bool,         // ここで描いた
    latch: Option<(Point, f64, bool)>, // 場所、最後に動かした時刻、ページが動くか
    bar: Option<(u32, Kit)>,
}

static STAGE: Static<Stage> = Static(UnsafeCell::new(Stage {
    running: false,
    playing: Vec::new(),
    played: 0.0,
    ground: None,
    busy: false,
    drawn: 0.0,
    shown: (0, 0),
    by: (0, 0),
    notches: 0,
    moved: false,
    latch: None,
    bar: None,
}));

// 子のタスクで、ページを動かし始める
pub fn start() {
    STAGE.get().running = true;
    i3engine_js::pulse::set(Some(beat));
}

pub fn running() -> bool {
    STAGE.get().running
}

// vm を捨てる
pub fn forget(vm: *const Vm) {
    play(vm, None);
    if STAGE.get().ground.as_ref().is_some_and(|ground| ground.vm == vm) {
        lend(None);
    }
}

// vm の動画を、スクリプトの間も進める。None なら進めない
pub fn play(vm: *const Vm, page: Option<(Rc<RefCell<Screen>>, Rc<RefCell<Vec<i16>>>)>) {
    let stage = STAGE.get();
    if !stage.running {
        return;
    }
    match page {
        Some((screen, pcm)) => {
            stage.played = now_ms();
            if !stage.playing.iter().any(|playing| playing.vm == vm) {
                stage.playing.push(Playing { vm, screen, pcm });
            }
        }
        None => stage.playing.retain(|playing| playing.vm != vm),
    }
}

// ground のページを、スクリプトの間も動かす。None なら動かさない
pub fn lend(ground: Option<Ground>) {
    let stage = STAGE.get();
    if let Some(ground) = &ground {
        stage.shown = ground.at;
    }
    (stage.ground, stage.by, stage.notches) = (ground, (0, 0), 0);
}

// by（論理座標）だけ、ページに渡すところ
pub fn giving(by: (i32, i32)) {
    STAGE.get().by = by;
}

// ここで描いていたら、進めた glide の今の位置と行き先を返す。行き先には、残っているホイールの分を含まない
pub fn take_moved() -> Option<Option<Gliding>> {
    let stage = STAGE.get();
    if !core::mem::take(&mut stage.moved) {
        return None;
    }
    let notches = core::mem::take(&mut stage.notches);
    let glide = stage.ground.as_mut().and_then(|ground| {
        let glide = ground.glide.as_mut()?;
        glide.to.1 -= notch(ground.scale) * notches;
        Some(*glide)
    });
    Some(glide)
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
    // SAFETY: Vm は Live の Box の中にあり、Live を捨てるときに forget を呼ぶ
    let vm = unsafe { ground.vm.as_ref() };
    vm.is_none_or(|vm| !web::events::may_hold_wheel(vm, node))
}

fn beat() {
    let stage = STAGE.get();
    if stage.busy || stage.ground.is_none() && stage.playing.is_empty() {
        return;
    }
    let now = now_ms();
    stage.busy = true;
    if !stage.playing.is_empty() && now - stage.played >= MEDIA_MS {
        stage.played = now;
        for playing in &stage.playing {
            // SAFETY: Vm は Live の Box の中にあり、Live を捨てるときに forget を呼ぶ
            if let Some(vm) = unsafe { playing.vm.as_ref() } {
                live::play_on(vm, &playing.screen, &playing.pcm, now);
            }
        }
    }
    if now - stage.drawn >= FRAME_MS && scroll(stage, now) {
        stage.drawn = now_ms();
    }
    stage.busy = false;
}

// スクロールした位置と、動画の新しいフレームを画面に出す
fn scroll(stage: &mut Stage, now: f64) -> bool {
    let Some(ground) = stage.ground.as_mut() else { return false };
    // 並べている途中なら、次に回す
    let Ok(mut screen) = ground.screen.try_borrow_mut() else { return false };
    modal::gather_pointers();
    let (mut by, mut notches) = (stage.by, 0);
    for event in modal::waiting_pointers() {
        let (at, (dx, dy), wheel) = match (kingy::scroll_event(event), kingy::pointer_event(event)) {
            (Some(scroll), _) => ((scroll.x, scroll.y), (scroll.dx, scroll.dy), 0),
            (_, Some(pointer)) => match pointer.kind {
                PointerKind::Wheel(notches) => ((pointer.x, pointer.y), (0, i32::from(notches)), i32::from(notches)),
                PointerKind::Move | PointerKind::Leave => continue,
                PointerKind::Down(_) | PointerKind::Up(_) => break,
            },
            _ => continue,
        };
        let px = |v: i64| (v * i64::from(ground.scale) / 100) as i32;
        let at = Point { x: px(at.0), y: px(at.1) };
        let known = stage.latch.filter(|(place, last, _)| *place == at && now - last < LATCH_MS).map(|latch| latch.2);
        let page = known.unwrap_or_else(|| {
            let (x, y) = (at.x - ground.area[0] + stage.shown.0, at.y - ground.area[1] + stage.shown.1);
            crate::frame::inside(ground.area, at) && screen.element_at(x, y).is_some_and(|node| moves_page(ground, node, &screen, (dx, dy)))
        });
        stage.latch = Some((at, now, page));
        if !page || modal::keyboard().shift_pressed() || modal::keyboard().ctrl_pressed() {
            break;
        }
        if wheel == 0 {
            by = (by.0.saturating_add(dx), by.1.saturating_add(dy));
        }
        notches += wheel;
    }
    let clamp = |(x, y): (i32, i32)| {
        let x = if ground.locked.0 { ground.at.0 } else { x.clamp(ground.min.0, ground.max.0) };
        (x, if ground.locked.1 { ground.at.1 } else { y.clamp(ground.min.1, ground.max.1) })
    };
    if notches != stage.notches {
        let add = notch(ground.scale) * (notches - stage.notches);
        let (from, to) = ground.glide.map_or((ground.at, ground.at), |glide| (glide.at(now), glide.to));
        ground.glide = Some(Gliding { from, to: clamp((to.0, to.1.saturating_add(add))), start: now, ms: crate::glide::USER_MS });
        stage.notches = notches;
    }
    let base = ground.glide.map_or(ground.at, |glide| glide.at(now));
    let device = |v: i32, fine: f64| (f64::from(v) * f64::from(ground.scale) / 100.0 + fine) as i32;
    let to = clamp((base.0.saturating_add(device(by.0, ground.fine.0)), base.1.saturating_add(device(by.1, ground.fine.1))));
    let still = to == stage.shown;
    if still && !screen.has_fresh_video() {
        return false;
    }
    let Some(mut surface) = modal::surface() else { return false };
    let (width, height, stride) = (surface.width, surface.height, surface.stride);
    let [x, y, w, h] = ground.area;
    if surface.scale as u32 != ground.scale || x < 0 || y < 0 || (x + w) as usize > width || (y + h) as usize > height {
        return false; // 大きさが変わった。並べ直してから出す
    }
    let over = if still { Vec::new() } else { core::mem::take(&mut ground.over) };
    let mut changed = screen.draw_moved(surface.pixels(), stride, ground.area, to, &over);
    drop(screen);
    stage.shown = to;
    // 上に重ねた部品を消したら、ページのループに描き直してもらう
    stage.moved |= !still || changed.is_some_and(|rect| ground.over.iter().any(|&over| intersect(over, rect).is_some()));
    if let Some(bar) = ground.bar.filter(|_| !still) {
        if stage.bar.as_ref().is_none_or(|(scale, _)| *scale != ground.scale) {
            stage.bar = Kit::new(ground.scale as i32).map(|kit| (ground.scale, kit));
        }
        if let Some((_, kit)) = stage.bar.as_mut() {
            Frame::set_bar(kit, bar, ground.scale, (ground.max.1 + h) as u32, to.1 as u32);
            changed = union(changed, kit.paint(surface.pixels(), width, height, stride, false, |_, _| {}));
        }
    }
    let Some([x, y, w, h]) = changed else { return true };
    let (x0, y0) = (x.max(0) as usize, y.max(0) as usize);
    let (x1, y1) = (((x + w).max(0) as usize).min(width), ((y + h).max(0) as usize).min(height));
    x1 <= x0 || y1 <= y0 || surface.present(x0, y0, x1 - x0, y1 - y0)
}
