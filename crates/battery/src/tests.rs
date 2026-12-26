use super::*;

const CAPACITY: u64 = 50_000; // mWh

// 機器のくせ
struct Device {
    every: u64,        // 読む間隔（ms）
    step: u64,         // 残りの容量の刻み（mWh）
    rate: Option<u64>, // 速さを、本当の何 % と答えるか。答えなければ None
}

const PLAIN: Device = Device { every: 3000, step: 10, rate: Some(100) };

struct Outcome {
    error: f64,   // 本当の残り時間とのずれの平均（残り 10 分まで）
    rises: usize, // 答えが増えた回数
    hours: f64,
}

// 満充電から空になるまで使う。load は、その時刻（秒）の消費（mW）
fn drain(device: &Device, load: impl Fn(u64) -> u64) -> Outcome {
    let mut left = CAPACITY as f64;
    let mut readings = Vec::new();
    let mut now = 0;
    while left > 0.0 {
        let power = load(now / 1000);
        left -= power as f64 * device.every as f64 / HOUR as f64;
        now += device.every;
        let remaining = left.max(0.0) as u64 / device.step * device.step;
        readings.push(Reading { now, full: CAPACITY, remaining, rate: device.rate.map(|percent| power * percent / 100) });
    }
    let mut estimator = Estimator::new();
    let (mut errors, mut rises, mut before) = (Vec::new(), 0, None);
    for reading in readings {
        let Some(minutes) = estimator.discharging(reading) else { continue };
        rises += before.is_some_and(|before| minutes > before) as usize;
        before = Some(minutes);
        let truth = (now - reading.now) as f64 / MINUTE as f64;
        if truth > 10.0 {
            errors.push((minutes as f64 - truth).abs() / truth);
        }
    }
    Outcome { error: errors.iter().sum::<f64>() / errors.len() as f64, rises, hours: now as f64 / HOUR as f64 }
}

// 秒ごとに決まる乱数（0〜1023）
fn noise(second: u64) -> u64 {
    let x = (second + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    (x ^ x >> 29).wrapping_mul(0xBF58_476D_1CE4_E5B9) >> 40 & 1023
}

// 揺れながら、ときどき跳ね上がる
fn busy(second: u64) -> u64 {
    6000 + noise(second) * 3 + if noise(second / 7) < 60 { 15_000 } else { 0 }
}

#[test]
fn stays_steady_while_the_load_jitters() {
    let outcome = drain(&PLAIN, busy);
    assert!(outcome.error < 0.05, "{}", outcome.error);
    assert!(outcome.rises as f64 <= outcome.hours * 3.0, "{}", outcome.rises);
}

// EC の知らせのたびに読む機種では、読む間隔がとても短くなる
#[test]
fn does_not_depend_on_how_often_it_is_read() {
    let outcome = drain(&Device { every: 100, ..PLAIN }, busy);
    assert!(outcome.error < 0.05, "{}", outcome.error);
    assert!(outcome.rises as f64 <= outcome.hours * 3.0, "{}", outcome.rises);
}

#[test]
fn corrects_a_wrong_rate_by_the_capacity() {
    let outcome = drain(&Device { rate: Some(70), ..PLAIN }, busy);
    assert!(outcome.error < 0.08, "{}", outcome.error);
}

#[test]
fn works_without_a_rate_and_with_coarse_capacity() {
    let outcome = drain(&Device { rate: None, step: CAPACITY / 100, ..PLAIN }, busy);
    assert!(outcome.error < 0.05, "{}", outcome.error);
}

// 軽く 1 時間使ったあと、重い作業を始める
#[test]
fn follows_a_rise_soon() {
    let mut estimator = Estimator::new();
    let mut left = 50_000_000; // µWh
    for second in (0..3600 + 1800).step_by(3) {
        let power = if second < 3600 { 5_000 } else { 20_000 };
        left -= power * 3 * 1000 / 3600;
        let minutes = estimator.discharging(Reading { now: second * 1000, full: CAPACITY, remaining: left / 1000, rate: Some(power) }).unwrap_or(0);
        let truth = left / 1000 * 60 / 20_000;
        let limit = match second.saturating_sub(3600) {
            300 => 170,
            900 => 130,
            1797 => 120,
            _ => continue,
        };
        assert!((truth * 9 / 10..=truth * limit / 100).contains(&minutes.into()), "{second}: {minutes} {truth}");
    }
}

// 軽く 1 時間使ったあと、2 分だけ重い作業をして、また軽く使う
#[test]
fn ignores_a_short_burst() {
    let mut estimator = Estimator::new();
    let mut left = 50_000_000; // µWh
    for second in (0..3600 + 1800).step_by(3) {
        let power = if (3600..3720).contains(&second) { 20_000 } else { 5_000 };
        left -= power * 3 * 1000 / 3600;
        let minutes = estimator.discharging(Reading { now: second * 1000, full: CAPACITY, remaining: left / 1000, rate: Some(power) }).unwrap_or(0);
        let truth = left / 1000 * 60 / 5_000;
        if second > 3600 {
            assert!((truth * 85 / 100..=truth * 110 / 100).contains(&minutes.into()), "{second}: {minutes} {truth}");
        }
    }
}

fn at(second: u64, remaining: u64) -> Reading {
    Reading { now: second * 1000, full: CAPACITY, remaining, rate: Some(10_000) }
}

#[test]
fn answers_after_a_minute_and_right_after_unplugging_again() {
    let mut estimator = Estimator::new();
    for second in (0..60).step_by(3) {
        assert_eq!(estimator.discharging(at(second, 40_000)), None);
    }
    for second in (60..600).step_by(3) {
        assert_eq!(estimator.discharging(at(second, 40_000)), Some(240));
    }
    estimator.charging();
    estimator.charging();
    assert_eq!(estimator.discharging(at(5000, 50_000)), Some(300));
}

// スリープの間の減りと、機器が残りの容量を直したときの変化は、消費に数えない
#[test]
fn ignores_sleep_and_recalibration() {
    for rate in [Some(10_000), None] {
        ignores_jumps(rate);
    }
}

fn ignores_jumps(rate: Option<u64>) {
    let mut estimator = Estimator::new();
    let mut remaining = 40_000_000;
    let mut answer = None;
    for second in (0..1800).step_by(3) {
        remaining -= 10_000 * 3 * 1000 / 3600;
        let shift = match second {
            0..600 => 0,
            600..1200 => 5_000,
            _ => 10_000,
        };
        let slept = if second < 900 { 0 } else { 7200 };
        answer = estimator.discharging(Reading { rate, ..at(second + slept, remaining / 1000 - shift) });
    }
    assert_eq!(answer, Some(150));
}

// 2 個のうち 1 個を外しても、使っているときも充電中も、消費は変わらない
#[test]
fn keeps_the_drain_when_a_battery_is_removed() {
    for charge in [false, true] {
        let mut estimator = Estimator::new();
        for second in (0..1800).step_by(3) {
            estimator.discharging(Reading { now: second * 1000, full: 91_000, remaining: 90_000 - second * 10_000 / 3600, rate: Some(10_000) });
        }
        if charge {
            estimator.charging();
        }
        assert_eq!(estimator.discharging(Reading { now: 1_800_000, full: 23_000, remaining: 20_000, rate: Some(10_000) }), Some(120));
    }
}

#[test]
fn survives_extreme_values() {
    let mut estimator = Estimator::new();
    for i in 0..2000 {
        let odd = i % 2 == 0;
        estimator.discharging(Reading { now: i * 30_000, full: if i < 1000 { 1 } else { u32::MAX.into() }, remaining: if odd { u32::MAX.into() } else { 0 }, rate: Some(if odd { u32::MAX.into() } else { 0 }) });
    }
}
