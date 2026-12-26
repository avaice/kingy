extern crate std;
use crate::gesture::{LEFT, RIGHT};
use crate::*;
use std::{vec, vec::Vec};

const SCREEN: i32 = 2560;
const FRAME_MS: u64 = 8;

const SIZE: Size = Size { width: 10_500, height: 7_600 };

// 機器の代わりに、指の位置を 8 ミリ秒ごとに渡す。位置は mm
struct Pad {
    gestures: Gestures,
    now: u64,
    out: Vec<Action>,
}

const FINGER: i32 = 400;

impl Pad {
    fn new() -> Pad {
        Pad { gestures: Gestures::new(SIZE, SCREEN, Settings::DEFAULT), now: 1000, out: vec![] }
    }

    fn wait(&mut self, ms: u64) {
        for _ in 0..ms {
            self.now += 1;
            let out = &mut self.out;
            self.gestures.tick(self.now, &mut |a| out.push(a));
        }
    }

    fn sized(&mut self, pressed: bool, fingers: &[(f64, f64, i32)]) {
        self.wait(FRAME_MS);
        let mut frame = Frame::new(pressed);
        for &(x, y, size) in fingers {
            frame.push(Finger { x: (x * 100.0) as i32, y: (y * 100.0) as i32, size });
        }
        let out = &mut self.out;
        self.gestures.frame(self.now, &frame, &mut |a| out.push(a));
    }

    fn put(&mut self, pressed: bool, fingers: &[(f64, f64)]) {
        self.sized(pressed, &fingers.iter().map(|&(x, y)| (x, y, FINGER)).collect::<Vec<_>>());
    }

    // すべての指を by だけ、ms かけて動かす
    fn drag(&mut self, pressed: bool, fingers: &[(f64, f64)], by: (f64, f64), ms: u64) {
        let steps = ms / FRAME_MS;
        for i in 0..=steps {
            let t = i as f64 / steps as f64;
            self.put(pressed, &fingers.iter().map(|&(x, y)| (x + by.0 * t, y + by.1 * t)).collect::<Vec<_>>());
        }
    }

    fn hold(&mut self, pressed: bool, fingers: &[(f64, f64)], ms: u64) {
        self.drag(pressed, fingers, (0.0, 0.0), ms);
    }

    fn lift(&mut self) {
        self.put(false, &[]);
    }

    fn take(&mut self) -> Vec<Action> {
        core::mem::take(&mut self.out)
    }
}

fn moved(actions: &[Action]) -> (i32, i32) {
    actions.iter().fold((0, 0), |sum, a| if let Action::Move { dx, dy } = a { (sum.0 + dx, sum.1 + dy) } else { sum })
}

fn scrolled(actions: &[Action]) -> (i32, i32) {
    actions.iter().fold((0, 0), |sum, a| if let Action::Scroll { dx, dy, .. } = a { (sum.0 + dx, sum.1 + dy) } else { sum })
}

fn buttons(actions: &[Action]) -> Vec<u8> {
    actions.iter().filter_map(|a| if let Action::Buttons(b) = a { Some(*b) } else { None }).collect()
}

fn swipes(actions: &[Action]) -> Vec<(usize, Direction)> {
    actions.iter().filter_map(|a| if let Action::Swipe { fingers, direction } = a { Some((*fingers, *direction)) } else { None }).collect()
}

// ---- ポインター ----

#[test]
fn default_speed_matches_the_previous_minimum() {
    let mut pad = Pad::new();
    assert_eq!(pad.gestures.settings.speed, 5);
    pad.drag(false, &[(30.0, 30.0)], (5.0, 0.0), 5000);
    let (x, y) = moved(&pad.out);
    assert!((18..24).contains(&x), "{x}"); // 速さ 9 の移動量の 40%
    assert_eq!(y, 0);
}

#[test]
fn one_finger_moves_the_pointer() {
    let mut pad = Pad::new();
    pad.gestures.settings.speed = 9;
    pad.drag(false, &[(30.0, 30.0)], (20.0, 10.0), 300);
    pad.lift();
    let (x, y) = moved(&pad.out);
    assert!(x > 200 && (y * 2 - x).abs() < 20, "{x} {y}");
    assert_eq!((buttons(&pad.out), scrolled(&pad.out)), (vec![], (0, 0)));
}

#[test]
fn the_pointer_is_fine_when_slow_and_far_when_fast() {
    let run = |ms, speed| {
        let mut pad = Pad::new();
        pad.gestures.settings.speed = speed;
        pad.drag(false, &[(20.0, 30.0)], (40.0, 0.0), ms);
        moved(&pad.out).0
    };
    let (slow, fast) = (run(4000, 5), run(160, 5));
    assert!(slow * 2 < fast, "{slow} {fast}");
    let speeds: Vec<i32> = (1..=MAX_SPEED).map(|speed| run(400, speed)).collect();
    for (distance, percent) in speeds.iter().zip([40, 50, 63, 80, 100, 125, 160, 200, 250]) {
        assert!((distance * 100 - speeds[4] * percent).abs() <= 250, "{speeds:?}");
    }
    assert!(speeds.windows(2).all(|w| w[0] < w[1]), "{speeds:?}");
}

#[test]
fn slow_motion_is_not_lost() {
    let mut pad = Pad::new();
    pad.gestures.settings.speed = 9;
    pad.drag(false, &[(30.0, 30.0)], (5.0, 0.0), 5000);
    let (x, _) = moved(&pad.out);
    assert!((45..60).contains(&x), "{x}"); // 4.5mm × 24.4 画素/mm × 0.45
}

// ---- クリック ----

#[test]
fn pressing_clicks_and_ignores_the_small_shift() {
    let mut pad = Pad::new();
    pad.hold(false, &[(50.0, 40.0)], 100);
    pad.drag(true, &[(50.0, 40.0)], (0.6, 0.6), 80);
    pad.drag(false, &[(50.6, 40.6)], (0.4, 0.4), 40);
    pad.lift();
    assert_eq!((buttons(&pad.out), moved(&pad.out)), (vec![LEFT, 0], (0, 0)));
}

#[test]
fn pressing_and_moving_drags() {
    let mut pad = Pad::new();
    pad.gestures.settings.speed = 9;
    pad.drag(true, &[(30.0, 40.0)], (30.0, 0.0), 400);
    pad.put(false, &[(60.0, 40.0)]);
    assert_eq!(buttons(&pad.out), [LEFT, 0]);
    assert!(moved(&pad.out).0 > 300);
}

#[test]
fn another_finger_can_move_while_the_thumb_presses() {
    let mut pad = Pad::new();
    pad.hold(false, &[(50.0, 70.0)], 50);
    pad.hold(true, &[(50.0, 70.0)], 50);
    for i in 0..40 {
        pad.put(true, &[(50.0, 70.0), (40.0 + i as f64 * 0.8, 30.0)]);
    }
    assert_eq!(buttons(&pad.out), [LEFT]);
    assert!(moved(&pad.out).0 > 300);
    assert_eq!(scrolled(&pad.out), (0, 0));
}

#[test]
fn pressing_with_two_fingers_is_a_right_click() {
    let mut pad = Pad::new();
    pad.hold(false, &[(45.0, 40.0), (65.0, 38.0)], 60);
    pad.hold(true, &[(45.0, 40.0), (65.0, 38.0)], 60);
    pad.hold(false, &[(45.0, 40.0), (65.0, 38.0)], 30);
    pad.lift();
    assert_eq!(buttons(&pad.out), [RIGHT, 0]);
}

#[test]
fn a_thumb_pressing_below_a_finger_is_a_left_click() {
    let mut pad = Pad::new();
    pad.hold(true, &[(50.0, 72.0), (50.0, 30.0)], 60);
    pad.lift();
    assert_eq!(buttons(&pad.out), [LEFT, 0]);
}

// ---- タップ ----

#[test]
fn taps_click() {
    for (fingers, button) in [(&[(50.0, 40.0)][..], LEFT), (&[(45.0, 40.0), (65.0, 38.0)][..], RIGHT)] {
        let mut pad = Pad::new();
        pad.drag(false, fingers, (0.3, 0.3), 80);
        pad.lift();
        assert_eq!((buttons(&pad.out), moved(&pad.out), scrolled(&pad.out)), (vec![button, 0], (0, 0), (0, 0)));
    }
}

#[test]
fn two_finger_tap_may_land_and_lift_unevenly() {
    let mut pad = Pad::new();
    pad.hold(false, &[(45.0, 40.0)], 16);
    pad.hold(false, &[(45.0, 40.0), (65.0, 38.0)], 40);
    pad.hold(false, &[(65.0, 38.0)], 16);
    pad.lift();
    assert_eq!(buttons(&pad.out), [RIGHT, 0]);
}

#[test]
fn double_tap_clicks_twice_at_the_same_place() {
    let mut pad = Pad::new();
    for x in [50.0, 51.5] {
        pad.hold(false, &[(x, 40.0)], 60);
        pad.lift();
        pad.wait(80);
    }
    assert_eq!((buttons(&pad.out), moved(&pad.out)), (vec![LEFT, 0, LEFT, 0], (0, 0)));
}

#[test]
fn not_every_touch_is_a_tap() {
    // 長く触れた、動かした、3本指、端、手のひら
    let mut pad = Pad::new();
    pad.hold(false, &[(50.0, 40.0)], 400);
    pad.lift();
    pad.drag(false, &[(50.0, 40.0)], (5.0, 0.0), 80);
    pad.lift();
    pad.hold(false, &[(30.0, 40.0), (50.0, 40.0), (70.0, 40.0)], 60);
    pad.lift();
    pad.hold(false, &[(2.0, 40.0)], 60);
    pad.lift();
    pad.sized(false, &[(50.0, 60.0, 500)]);
    pad.sized(false, &[(50.0, 60.0, 1000)]);
    pad.sized(false, &[(50.0, 60.0, 500)]);
    pad.lift();
    assert_eq!(buttons(&pad.out), []);
}

#[test]
fn taps_can_be_turned_off() {
    let mut pad = Pad::new();
    pad.gestures.settings.tap = false;
    pad.hold(false, &[(50.0, 40.0)], 60);
    pad.lift();
    assert_eq!(buttons(&pad.out), []);
    pad.hold(true, &[(50.0, 40.0)], 60);
    pad.lift();
    assert_eq!(buttons(&pad.out), [LEFT, 0]);
}

#[test]
fn pressing_quickly_clicks_once() {
    let mut pad = Pad::new();
    pad.put(false, &[(50.0, 40.0)]);
    pad.hold(true, &[(50.0, 40.0)], 40);
    pad.put(false, &[(50.0, 40.0)]);
    pad.lift();
    assert_eq!(buttons(&pad.out), [LEFT, 0]);
}

// ---- 手のひら ----

#[test]
fn a_resting_palm_does_nothing_and_leaves_the_finger_working() {
    let mut pad = Pad::new();
    for i in 0..60 {
        pad.sized(false, &[(20.0 + i as f64 * 0.1, 65.0, 1200)]);
    }
    assert_eq!(pad.take(), []);
    for i in 0..40 {
        pad.sized(false, &[(26.0, 65.0, 1200), (40.0 + i as f64 * 0.5, 30.0, FINGER)]);
    }
    let out = pad.take();
    assert!(moved(&out).0 > 150);
    assert_eq!((scrolled(&out), buttons(&out)), ((0, 0), vec![]));
    pad.sized(false, &[(26.0, 65.0, 1200)]);
    // 手のひらを置いたままでもタップできる
    for _ in 0..6 {
        pad.sized(false, &[(26.0, 65.0, 1200), (60.0, 30.0, FINGER)]);
    }
    pad.sized(false, &[(26.0, 65.0, 1200)]);
    assert_eq!(buttons(&pad.out), [LEFT, 0]);
}

#[test]
fn a_hand_on_the_edge_does_not_turn_pointing_into_scrolling() {
    let mut pad = Pad::new();
    for i in 0..40 {
        pad.put(false, &[(3.0, 50.0), (40.0 + i as f64 * 0.5, 30.0)]);
    }
    assert!(moved(&pad.out).0 > 150);
    assert_eq!(scrolled(&pad.out), (0, 0));
}

#[test]
fn a_thumb_resting_near_the_front_does_not_scroll() {
    let mut pad = Pad::new();
    pad.hold(false, &[(50.0, 72.0)], 300);
    for i in 0..60 {
        pad.put(false, &[(50.0, 72.0), (40.0 + i as f64 * 0.5, 30.0)]);
    }
    assert!(moved(&pad.out).0 > 200);
    assert_eq!((scrolled(&pad.out), buttons(&pad.out)), ((0, 0), vec![]));
}

#[test]
fn touches_while_typing_are_ignored() {
    let mut pad = Pad::new();
    pad.gestures.typed(pad.now);
    pad.hold(false, &[(50.0, 50.0)], 60);
    pad.lift();
    pad.drag(false, &[(50.0, 50.0)], (5.0, 0.0), 100);
    pad.lift();
    assert_eq!(pad.take(), []);
    // 触れたまま打ち終われば動かせる
    pad.gestures.typed(pad.now);
    pad.drag(false, &[(20.0, 50.0)], (50.0, 0.0), 1000);
    pad.lift();
    assert!(moved(&pad.out).0 > 100);
    assert_eq!(buttons(&pad.out), []);
    pad.take();
    // 動かしている途中の修飾キーなどでは止まらない
    pad.hold(false, &[(20.0, 50.0)], 20);
    pad.gestures.typed(pad.now);
    pad.drag(false, &[(20.0, 50.0)], (20.0, 0.0), 200);
    assert!(moved(&pad.out).0 > 100);
}

// ---- スクロール ----

const TWO: [(f64, f64); 2] = [(40.0, 40.0), (60.0, 40.0)];

#[test]
fn the_page_follows_two_fingers() {
    for (by, sign) in [((0.0, -15.0), (0, 1)), ((0.0, 15.0), (0, -1)), ((-15.0, 0.0), (1, 0)), ((15.0, 0.0), (-1, 0))] {
        let mut pad = Pad::new();
        pad.drag(false, &TWO, by, 400);
        let (x, y) = scrolled(&pad.out);
        assert_eq!((x.signum(), y.signum()), sign);
        assert!((x + y).abs() > 70, "{x} {y}");
        assert_eq!((moved(&pad.out), buttons(&pad.out)), ((0, 0), vec![]));
        // なめらかに動く
        assert!(pad.out.iter().all(|a| matches!(a, Action::Scroll { dx, dy, .. } if dx.abs() + dy.abs() < 12)));
    }
}

#[test]
fn every_scroll_starts_once_and_inertia_is_told_apart() {
    let phases = |out: &[Action]| {
        let mut phases: Vec<Phase> = out.iter().filter_map(|a| if let Action::Scroll { phase, .. } = a { Some(*phase) } else { None }).collect();
        phases.dedup();
        phases
    };
    let mut pad = Pad::new();
    for _ in 0..2 {
        pad.put(false, &TWO);
        pad.take();
        pad.drag(false, &TWO, (-30.0, 0.0), 160);
        let out = pad.take();
        assert_eq!(phases(&out), [Phase::Start, Phase::Move]);
        assert_eq!(out.iter().filter(|a| matches!(a, Action::Scroll { phase: Phase::Start, .. })).count(), 1);
        pad.lift();
        pad.take();
        pad.wait(200);
        assert_eq!(phases(&pad.take()), [Phase::Inertia]); // 止まる前に、もう一度動かす
    }
}

#[test]
fn a_nearly_straight_scroll_stays_straight() {
    let mut pad = Pad::new();
    pad.drag(false, &TWO, (3.0, 20.0), 300);
    assert_eq!(scrolled(&pad.out).0, 0);
    let mut pad = Pad::new();
    pad.drag(false, &TWO, (15.0, 15.0), 300);
    let (x, y) = scrolled(&pad.out);
    assert!(x < 0 && y < 0);
}

#[test]
fn lifting_while_moving_keeps_scrolling_and_slows_down() {
    let mut pad = Pad::new();
    pad.drag(false, &TWO, (0.0, -30.0), 160);
    pad.lift();
    pad.take();
    pad.wait(200);
    let early = scrolled(&pad.take()).1;
    pad.wait(200);
    let later = scrolled(&pad.take()).1;
    assert!(early > later && later > 0, "{early} {later}");
    pad.wait(4000);
    pad.take();
    pad.wait(1000);
    assert_eq!(pad.take(), []);
}

#[test]
fn stopping_before_lifting_leaves_no_inertia() {
    let mut pad = Pad::new();
    pad.drag(false, &TWO, (0.0, -30.0), 160);
    pad.hold(false, &[(40.0, 10.0), (60.0, 10.0)], 150);
    pad.lift();
    pad.take();
    pad.wait(500);
    assert_eq!(pad.take(), []);
    // 止まった指の様子が届かない機器でも同じ
    let mut pad = Pad::new();
    pad.drag(false, &TWO, (0.0, -30.0), 160);
    pad.wait(150);
    pad.lift();
    pad.take();
    pad.wait(500);
    assert_eq!(pad.take(), []);
}

#[test]
fn touching_stops_the_inertia_without_clicking() {
    let mut pad = Pad::new();
    pad.drag(false, &TWO, (0.0, -30.0), 160);
    pad.lift();
    pad.wait(100);
    pad.put(false, &[(50.0, 40.0)]);
    pad.take();
    pad.hold(false, &[(50.0, 40.0)], 60);
    pad.lift();
    pad.wait(500);
    assert_eq!(pad.take(), []);
    // 次のタップは効く
    pad.hold(false, &[(50.0, 40.0)], 60);
    pad.lift();
    assert_eq!(buttons(&pad.out), [LEFT, 0]);
}

#[test]
fn fingers_may_leave_a_scroll_one_by_one() {
    let mut pad = Pad::new();
    pad.drag(false, &TWO, (0.0, -30.0), 160);
    pad.hold(false, &[(60.0, 10.0)], 30);
    pad.lift();
    pad.take();
    pad.wait(200);
    assert!(scrolled(&pad.out).1 > 50);
    assert_eq!((moved(&pad.out), buttons(&pad.out)), ((0, 0), vec![]));
}

#[test]
fn a_finger_left_after_scrolling_points_again() {
    let mut pad = Pad::new();
    pad.drag(false, &TWO, (0.0, -20.0), 160);
    pad.hold(false, &[(60.0, 20.0)], 300);
    pad.take();
    pad.drag(false, &[(60.0, 20.0)], (20.0, 0.0), 200);
    assert!(moved(&pad.out).0 > 100);
    assert_eq!(scrolled(&pad.out), (0, 0));
}

#[test]
fn spreading_two_fingers_does_nothing() {
    let mut pad = Pad::new();
    for i in 0..40 {
        pad.put(false, &[(45.0 - i as f64 * 0.5, 40.0), (55.0 + i as f64 * 0.5, 40.0)]);
    }
    pad.lift();
    pad.wait(300);
    assert_eq!(pad.out, []);
}

// ---- スワイプ ----

#[test]
fn three_and_four_fingers_swipe_once() {
    let hand = [(30.0, 42.0), (45.0, 40.0), (60.0, 40.0), (75.0, 44.0)];
    for fingers in [3, 4] {
        for (by, direction) in [((20.0, 2.0), Direction::Right), ((-20.0, 2.0), Direction::Left), ((2.0, -20.0), Direction::Up), ((2.0, 20.0), Direction::Down)] {
            let mut pad = Pad::new();
            // 指は少しずつ遅れて触れ、少しずつ早く離れる
            pad.hold(false, &hand[..1], 8);
            pad.hold(false, &hand[..2], 16);
            pad.drag(false, &hand[..fingers], by, 200);
            pad.hold(false, &[(hand[0].0 + by.0, hand[0].1 + by.1)], 20);
            pad.lift();
            pad.wait(300);
            assert_eq!(pad.out, [Action::Swipe { fingers, direction }]);
        }
    }
}

#[test]
fn a_third_finger_joining_late_does_not_scroll_on() {
    let mut pad = Pad::new();
    pad.drag(false, &TWO, (0.0, 4.0), 60);
    pad.take();
    pad.drag(false, &[(40.0, 44.0), (60.0, 44.0), (75.0, 44.0)], (0.0, 20.0), 200);
    pad.lift();
    pad.wait(300);
    assert_eq!(pad.out, [Action::Swipe { fingers: 3, direction: Direction::Down }]);
}

#[test]
fn small_diagonal_or_five_finger_motion_is_not_a_swipe() {
    let three = [(30.0, 42.0), (45.0, 40.0), (60.0, 40.0)];
    let mut pad = Pad::new();
    pad.drag(false, &three, (6.0, 0.0), 200);
    pad.lift();
    pad.drag(false, &three, (15.0, 15.0), 200);
    pad.lift();
    pad.drag(false, &[(20.0, 40.0), (35.0, 40.0), (50.0, 40.0), (65.0, 40.0), (80.0, 40.0)], (20.0, 0.0), 200);
    pad.lift();
    assert_eq!(swipes(&pad.out), []);
    assert_eq!(buttons(&pad.out), []);
}
