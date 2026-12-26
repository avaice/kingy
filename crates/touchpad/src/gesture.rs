// 指の動きから、ポインターの動き・クリック・スクロール・ジェスチャを決める
use crate::{Finger, Frame, Size, MAX_FINGERS};

pub const MAX_SPEED: u8 = 9;
pub const DEFAULT_SPEED: u8 = 5;

// 触れている所の大きさ（Finger::size の単位）
const TOUCH_DOWN: i32 = 150; // これより大きければ触れた
const TOUCH_UP: i32 = 130;   // これより小さくなれば離れた
const PALM: i32 = 800;       // 手のひら

// 長さ（1/100 mm）
const SAME: i32 = 1200;         // 前の位置からこれより離れていたら、別の指
const SIDE: i32 = 600;          // 左右の端。ここで触れたものは、置いた手のことが多い
const TOP: i32 = 300;           // 奥の端
const BOTTOM: i32 = 1500;       // 手前の端。親指を置く所
const START: i32 = 50;          // 1本指を置いてから、これだけ動くまではポインターを動かさない
const PRESS_START: i32 = 100;   // 押した・離した直後は、これだけ動くまで
const TAP_MOVE: i32 = 150;      // タップの間に動いてよい長さ
const SCROLL_START: i32 = 100;  // 2本の指の平均がこれだけ動いたらスクロール
const STILL: i32 = 70;          // これだけしか動いていない指は、止まっている
const ONE_MOVES: i32 = 300;     // 片方が止まったまま、もう片方がこれだけ動いた
const SWIPE: i32 = 1200;        // 3・4本指でこれだけ動いたらスワイプ
const PAIR: (i32, i32) = (6000, 2500); // 2本指で押したとみなす、指の間の横と縦の長さ

// 時間（ミリ秒）
const TAP_TIME: u64 = 250;
const TYPING: u64 = 400;  // キーを打ってから、触れたものを手のひらとみなす
const LINGER: u64 = 200;  // スクロールのあと1本だけ残った指を、ポインターの操作とみなすまで
const SAMPLE_TIME: u64 = 60; // 離す前のこの間の速さで、慣性を決める
const PAUSE: u64 = 40;    // 最後の動きからこれだけたって離したら、慣性をつけない
const STEP: u64 = 8;      // 慣性で動かす間隔

// 慣性。速さは 1 秒あたりの論理画素の 256 倍
const FRICTION: i64 = 450; // 速さが 1/e になる時間（ミリ秒）
const FLING_MIN: i64 = 100 << 8;
const FLING_MAX: i64 = 8000 << 8;
const FLING_END: i64 = 25 << 8;

const SCROLL_GAIN: i64 = 6; // 指 1mm あたりの論理画素（ゆっくりのとき）

const SAMPLES: usize = 16;

pub const LEFT: u8 = 1;
pub const RIGHT: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

// スクロールが、指の動きのどこで起きたか
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Phase {
    #[default]
    Inertia, // 指が離れた後の慣性
    Start,   // 2本指で動かし始めた
    Move,    // 続けて動かしている
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Move { dx: i32, dy: i32 },   // ポインターを動かす（画素）
    Buttons(u8),                 // 押されているボタン（1 = 左、2 = 右）
    Scroll { dx: i32, dy: i32, phase: Phase }, // 論理画素。右・下の中身を見る向きが正（wheel イベントと同じ）
    Swipe { fingers: usize, direction: Direction },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub speed: u8, // ポインターの速さ。1〜MAX_SPEED
    pub tap: bool, // タップでクリック
}

impl Settings {
    pub const DEFAULT: Settings = Settings { speed: DEFAULT_SPEED, tap: true };
}

#[derive(Clone, Copy)]
struct Track {
    at: (i32, i32),
    delta: (i32, i32), // 前のフレームからの動き
    start: (i32, i32), // 触れた所
    from: (i32, i32),  // 操作を見分け始めた所
    moved: i32,        // 触れた所からいちばん離れた長さ
    size: i32,
    slack: i32,   // from からこれだけ動くまで、ポインターを動かさない。0 なら動かしている
    palm: bool,
    rest: bool,   // 置いているだけの親指
    edge: bool,   // 端で触れ始めた
    typing: bool, // キーを打っている間に触れた
}

impl Track {
    fn anchor(&mut self, slack: i32) {
        self.from = self.at;
        self.slack = slack;
    }

    fn since(&self) -> (i32, i32) {
        sub(self.at, self.from)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Axis {
    Free,
    X,
    Y,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Point,
    Decide, // 2本指。何をするかまだ分からない
    Scroll(Axis),
    Lifting(u64), // スクロールの指が1本離れた時刻
    Swipe { fingers: usize, done: bool },
    Ignore, // すべて離すまで何もしない
}

#[derive(Clone, Copy, Default)]
struct Sample {
    at: u64,
    span: u64, // 前のフレームからの時間
    scroll: (i64, i64),
}

pub struct Gestures {
    pub settings: Settings,
    pub width: i32, // 画面の幅（画素）。ポインターの速さの元にする
    size: Size, // パッドの大きさ
    tracks: [Option<Track>; MAX_FINGERS],
    mode: Mode,
    last: u64, // 前のフレームの時刻
    typed: Option<u64>,
    pressed: bool,
    touching: bool, // 数える指が触れている
    began: u64,
    tap: bool, // まだタップになりうる
    fingers: usize, // 触れてから離すまでに、同時に触れた指の数
    speed: i64,             // ポインターの指の速さ（mm/s）をならしたもの
    pointer_rest: (i64, i64), // 1 画素に満たない動き
    scroll_rest: (i64, i64),  // 同じく 1/256 画素
    scroll_phase: Phase,      // 次に指で動かしたときの Phase
    samples: [Sample; SAMPLES],
    sample: usize,
    fling: (i64, i64), // 慣性の速さ。(0, 0) なら止まっている
    fling_at: u64,
}

fn sub(a: (i32, i32), b: (i32, i32)) -> (i32, i32) {
    (a.0 - b.0, a.1 - b.1)
}

fn square((x, y): (i32, i32)) -> i64 {
    x as i64 * x as i64 + y as i64 * y as i64
}

fn length(v: (i32, i32)) -> i32 {
    square(v).isqrt() as i32
}

// value が from.0 のとき to.0、from.1 のとき to.1 になるように、間を直線でつなぐ
fn ramp(value: i64, from: (i64, i64), to: (i64, i64)) -> i64 {
    let value = value.clamp(from.0, from.1);
    to.0 + (to.1 - to.0) * (value - from.0) / (from.1 - from.0)
}

// 溜めた値から整数の分を取り出す
fn take(rest: &mut i64, unit: i64) -> i32 {
    let whole = *rest / unit;
    *rest -= whole * unit;
    whole as i32
}

impl Gestures {
    pub const fn new(size: Size, width: i32, settings: Settings) -> Gestures {
        Gestures {
            settings,
            width,
            size,
            tracks: [None; MAX_FINGERS],
            mode: Mode::Point,
            last: 0,
            typed: None,
            pressed: false,
            touching: false,
            began: 0,
            tap: false,
            fingers: 0,
            speed: 0,
            pointer_rest: (0, 0),
            scroll_rest: (0, 0),
            scroll_phase: Phase::Start,
            samples: [Sample { at: 0, span: 0, scroll: (0, 0) }; SAMPLES],
            sample: 0,
            fling: (0, 0),
            fling_at: 0,
        }
    }

    // キーを打った
    pub fn typed(&mut self, now: u64) {
        self.typed = Some(now);
    }

    // 慣性を止める
    pub fn halt(&mut self) {
        self.fling = (0, 0);
    }

    fn typing(&self, now: u64) -> bool {
        self.typed.is_some_and(|typed| now < typed + TYPING)
    }

    // 時間がたった。1 ミリ秒ごとに呼ぶ
    pub fn tick(&mut self, now: u64, out: &mut impl FnMut(Action)) {
        if self.fling == (0, 0) || now < self.fling_at + STEP {
            return;
        }
        let span = (now - self.fling_at).min(100) as i64;
        self.fling_at = now;
        let (x, y) = self.fling;
        self.scroll((x * span / 1000, y * span / 1000), Phase::Inertia, out);
        let slow = |v: i64| {
            let v = v - v * span / FRICTION;
            if v.abs() < FLING_END { 0 } else { v }
        };
        self.fling = (slow(x), slow(y));
    }

    // 1/256 画素の動きを溜めて、1 画素を超えた分を出す
    fn scroll(&mut self, by: (i64, i64), phase: Phase, out: &mut impl FnMut(Action)) {
        self.scroll_rest.0 += by.0;
        self.scroll_rest.1 += by.1;
        let (dx, dy) = (take(&mut self.scroll_rest.0, 256), take(&mut self.scroll_rest.1, 256));
        if (dx, dy) != (0, 0) {
            if phase == Phase::Start {
                self.scroll_phase = Phase::Move;
            }
            out(Action::Scroll { dx, dy, phase });
        }
    }

    // 機器からパッドの様子が届いた
    pub fn frame(&mut self, now: u64, frame: &Frame, out: &mut impl FnMut(Action)) {
        let span = now.saturating_sub(self.last).clamp(1, 50);
        self.last = now;
        let stopped = self.follow(now, frame.fingers());

        let mut valid = [0usize; MAX_FINGERS];
        let mut count = 0;
        let inner = self.tracks.iter().flatten().any(|t| self.counts(t, now) && !t.edge);
        for (index, track) in self.tracks.iter().enumerate() {
            // 端に触れたまま動かないものは、ほかに指があれば数えない
            if track.is_some_and(|t| self.counts(&t, now) && !(t.edge && t.moved < ONE_MOVES && inner)) {
                valid[count] = index;
                count += 1;
            }
        }
        let valid = &valid[..count];
        if count > 0 && !self.touching {
            (self.touching, self.began, self.mode, self.speed) = (true, now, Mode::Point, 0);
            self.fingers = 0;
            self.tap = !self.pressed;
            for &index in valid {
                self.track(index).anchor(START); // キーを打ち終わって、数えるようになった指
            }
        }
        self.tap &= !stopped; // 慣性を止めるために触れたのは、タップではない
        self.watch(valid);

        if frame.pressed != self.pressed {
            self.pressed = frame.pressed;
            self.tap = false;
            self.mode = Mode::Point;
            self.halt();
            let button = if self.pair(valid) { RIGHT } else { LEFT };
            for track in self.tracks.iter_mut().flatten() {
                track.anchor(PRESS_START);
            }
            out(Action::Buttons(if frame.pressed { button } else { 0 }));
        }
        if self.pressed {
            // 押している指と動かす指が別でもよいように、いちばん動いた指に従う
            if let Some(&index) = valid.iter().max_by_key(|&&i| self.tracks[i].map_or(0, |t| square(t.delta))) {
                self.point(index, span, out);
            }
        } else {
            self.touch(now, span, valid, out);
        }
        if count == 0 && self.touching {
            self.touching = false;
            self.release(now, out);
        }
    }

    fn track(&mut self, index: usize) -> &mut Track {
        self.tracks[index].as_mut().unwrap()
    }

    // 操作に使う指か
    fn counts(&self, track: &Track, now: u64) -> bool {
        !(track.palm || track.rest || track.typing && self.typing(now))
    }

    // 前のフレームの指と、近いものからつなぐ。慣性で動いている間に新しく触れたら、止めて true
    fn follow(&mut self, now: u64, fingers: &[Finger]) -> bool {
        let mut old = core::mem::replace(&mut self.tracks, [None; MAX_FINGERS]);
        let mut used = [false; MAX_FINGERS];
        loop {
            let mut best: Option<(i64, usize, usize)> = None;
            for (o, track) in old.iter().enumerate() {
                let Some(track) = track else { continue };
                for (f, finger) in fingers.iter().enumerate().filter(|&(f, _)| !used[f]) {
                    let far = square(sub((finger.x, finger.y), track.at));
                    if far <= square((SAME, 0)) && best.is_none_or(|(near, ..)| far < near) {
                        best = Some((far, o, f));
                    }
                }
            }
            let Some((_, o, f)) = best else { break };
            let mut track = old[o].take().unwrap();
            used[f] = true;
            let finger = fingers[f];
            if finger.size < TOUCH_UP {
                continue; // 離れた
            }
            let at = (finger.x, finger.y);
            track.delta = sub(at, track.at);
            track.at = at;
            track.size = finger.size;
            if finger.size >= PALM && !track.palm {
                (track.palm, self.tap) = (true, false);
            }
            track.moved = track.moved.max(length(sub(at, track.start)));
            self.tracks[o] = Some(track);
        }
        let mut stopped = false;
        for (_, finger) in fingers.iter().enumerate().filter(|&(f, finger)| !used[f] && finger.size >= TOUCH_DOWN) {
            let at = (finger.x, finger.y);
            let track = Track {
                at,
                delta: (0, 0),
                start: at,
                from: at,
                moved: 0,
                size: finger.size,
                slack: START,
                palm: finger.size >= PALM,
                rest: false,
                edge: at.0 < SIDE || at.0 > self.size.width - SIDE || at.1 < TOP,
                typing: self.typing(now),
            };
            if let Some(slot) = self.tracks.iter_mut().find(|slot| slot.is_none()) {
                *slot = Some(track);
            }
            stopped |= self.fling != (0, 0);
            self.halt();
        }
        stopped
    }

    // タップになりうるかを見直し、触れた指を数える
    fn watch(&mut self, valid: &[usize]) {
        for &index in valid {
            let track = self.tracks[index].unwrap();
            self.tap &= track.moved <= TAP_MOVE && !track.edge && !track.typing;
        }
        self.fingers = self.fingers.max(valid.len());
    }

    // 2本の指を並べて置いているか（押している親指と、動かす指ではなく）
    fn pair(&self, valid: &[usize]) -> bool {
        let &[a, b] = valid else { return false };
        let (Some(a), Some(b)) = (self.tracks[a], self.tracks[b]) else { return false };
        let (x, y) = sub(a.at, b.at);
        x.abs() <= PAIR.0 && y.abs() <= PAIR.1
    }

    // 押し込んでいないときの動き
    fn touch(&mut self, now: u64, span: u64, valid: &[usize], out: &mut impl FnMut(Action)) {
        let count = valid.len();
        if self.mode == Mode::Ignore {
            return;
        }
        if count > 4 {
            self.mode = Mode::Ignore;
            return;
        }
        if let Mode::Scroll(_) = self.mode
            && count < 2
        {
            self.fling(now);
            self.mode = Mode::Lifting(now);
        }
        match self.mode {
            Mode::Swipe { fingers, done } if count <= fingers => {
                if !done && count == fingers {
                    self.swipe(valid, out);
                }
                return;
            }
            _ if count >= 3 => {
                self.mode = Mode::Swipe { fingers: count, done: matches!(self.mode, Mode::Swipe { done: true, .. }) };
                for &index in valid {
                    self.track(index).anchor(START);
                }
                return;
            }
            _ => {}
        }
        match (self.mode, count) {
            (Mode::Lifting(at), 1) if now < at + LINGER => {}
            (Mode::Lifting(_), 1) => {
                self.halt();
                self.mode = Mode::Point;
                self.track(valid[0]).anchor(START);
            }
            (Mode::Decide, 1) => {
                self.mode = Mode::Point;
                self.track(valid[0]).anchor(START);
            }
            (_, 1) => self.point(valid[0], span, out),
            (Mode::Scroll(axis), 2) => self.drag(now, span, axis, valid, out),
            (Mode::Decide, 2) => self.decide(valid),
            (_, 2) => {
                self.mode = Mode::Decide;
                for &index in valid {
                    self.track(index).anchor(START);
                }
            }
            _ => {}
        }
    }

    // ポインターを動かす。速く動かすほど大きく動く
    fn point(&mut self, index: usize, span: u64, out: &mut impl FnMut(Action)) {
        let track = self.track(index);
        if track.slack > 0 {
            if length(track.since()) >= track.slack {
                track.slack = 0;
            }
            return;
        }
        if track.size < TOUCH_DOWN {
            return; // 離れかけの指は、位置がずれる
        }
        let (dx, dy) = track.delta;
        self.speed = (self.speed + length((dx, dy)) as i64 * 10 / span as i64) / 2;
        let gain = ramp(self.speed, (15, 220), (450, 2200));
        const SPEEDS: [i64; MAX_SPEED as usize] = [160, 200, 252, 320, 400, 500, 640, 800, 1000];
        let speed = SPEEDS[self.settings.speed.clamp(1, MAX_SPEED) as usize - 1];
        // 千分率の速さ2つを掛けて、1000 のとき、パッドの端から端までで画面の端から端まで動く
        let by = |v: i32| v as i64 * self.width as i64 * gain * speed;
        let unit = self.size.width as i64 * 1_000_000;
        self.pointer_rest.0 += by(dx);
        self.pointer_rest.1 += by(dy);
        let (dx, dy) = (take(&mut self.pointer_rest.0, unit), take(&mut self.pointer_rest.1, unit));
        if (dx, dy) != (0, 0) {
            out(Action::Move { dx, dy });
        }
    }

    // 2本指で何をするかを決める
    fn decide(&mut self, valid: &[usize]) {
        let (a, b) = (self.tracks[valid[0]].unwrap(), self.tracks[valid[1]].unwrap());
        let (da, db) = (a.since(), b.since());
        let mean = ((da.0 + db.0) / 2, (da.1 + db.1) / 2);
        let together = da.0 as i64 * db.0 as i64 + da.1 as i64 * db.1 as i64 > 0;
        let (la, lb) = (length(da), length(db));
        if together && la.min(lb) >= STILL && length(mean) >= SCROLL_START {
            self.start_scroll(mean);
        } else if la.max(lb) >= ONE_MOVES {
            if la.min(lb) >= STILL {
                self.mode = Mode::Ignore; // 広げた・狭めた
                return;
            }
            // 手前に置いたままの指は親指。それ以外なら、片方だけでもスクロール
            let still = if la < lb { 0 } else { 1 };
            if [a, b][still].at.1 > self.size.height - BOTTOM {
                self.track(valid[still]).rest = true;
                self.track(valid[1 - still]).slack = 0;
                (self.mode, self.tap) = (Mode::Point, false);
            } else {
                self.start_scroll(mean);
            }
        }
    }

    fn start_scroll(&mut self, (x, y): (i32, i32)) {
        // 縦か横にまっすぐ動かし始めたら、その向きだけに動かす
        let axis = if y.abs() >= x.abs() * 2 {
            Axis::Y
        } else if x.abs() >= y.abs() * 2 {
            Axis::X
        } else {
            Axis::Free
        };
        (self.mode, self.tap) = (Mode::Scroll(axis), false);
        self.scroll_rest = (0, 0);
        self.scroll_phase = Phase::Start;
        self.samples = [Sample::default(); SAMPLES];
    }

    // 指に付いて中身が動く向きにスクロールする
    fn drag(&mut self, now: u64, span: u64, axis: Axis, valid: &[usize], out: &mut impl FnMut(Action)) {
        let (a, b) = (self.tracks[valid[0]].unwrap(), self.tracks[valid[1]].unwrap());
        // 片方だけ動かしても、指の動きのとおりに動くようにする
        let delta = if square(a.delta) >= square(b.delta) { a.delta } else { b.delta };
        let delta = match axis {
            Axis::Free => delta,
            Axis::X => (delta.0, 0),
            Axis::Y => (0, delta.1),
        };
        let speed = length(delta) as i64 * 10 / span as i64;
        let gain = ramp(speed, (40, 300), (100, 250));
        // 1/100 mm × 百分率 → 1/256 画素
        let by = |v: i32| -(v as i64) * SCROLL_GAIN * 256 * gain / 10_000;
        let scroll = (by(delta.0), by(delta.1));
        self.samples[self.sample] = Sample { at: now, span, scroll };
        self.sample = (self.sample + 1) % SAMPLES;
        self.scroll(scroll, self.scroll_phase, out);
    }

    // 離す直前の速さで動かし続ける
    fn fling(&mut self, now: u64) {
        let recent = |s: &&Sample| s.span > 0 && now - s.at <= SAMPLE_TIME;
        let samples = self.samples.iter().filter(recent);
        if !samples.clone().any(|s| now - s.at <= PAUSE) {
            return;
        }
        let (span, x, y) = samples.fold((0, 0, 0), |(span, x, y), s| (span + s.span as i64, x + s.scroll.0, y + s.scroll.1));
        let velocity = |v: i64| {
            let v = v * 1000 / span.max(1);
            if v.abs() < FLING_MIN { 0 } else { v.clamp(-FLING_MAX, FLING_MAX) }
        };
        self.fling = (velocity(x), velocity(y));
        self.fling_at = now;
    }

    fn swipe(&mut self, valid: &[usize], out: &mut impl FnMut(Action)) {
        let fingers = valid.len();
        let sum = valid.iter().fold((0, 0), |sum: (i32, i32), &i| {
            let by = self.tracks[i].unwrap().since();
            (sum.0 + by.0, sum.1 + by.1)
        });
        let (x, y) = (sum.0 / fingers as i32, sum.1 / fingers as i32);
        let (long, short) = (x.abs().max(y.abs()), x.abs().min(y.abs()));
        if long < SWIPE || long < short * 2 {
            return;
        }
        let direction = match (x.abs() > y.abs(), x > 0, y > 0) {
            (true, true, _) => Direction::Right,
            (true, false, _) => Direction::Left,
            (false, _, true) => Direction::Down,
            (false, _, false) => Direction::Up,
        };
        (self.mode, self.tap) = (Mode::Swipe { fingers, done: true }, false);
        out(Action::Swipe { fingers, direction });
    }

    // すべての指が離れた
    fn release(&mut self, now: u64, out: &mut impl FnMut(Action)) {
        self.mode = Mode::Point;
        let button = match self.fingers {
            1 => LEFT,
            2 => RIGHT,
            _ => 0,
        };
        if self.settings.tap && self.tap && button != 0 && now - self.began <= TAP_TIME && !self.pressed {
            out(Action::Buttons(button));
            out(Action::Buttons(0));
        }
    }
}
