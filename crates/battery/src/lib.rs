//! バッテリーで使える残り時間を、使い始めてからの平均の消費から推測する。
//! 消費は 2 つの方法で測る。
//!   速さ: 機器が答えるその瞬間の速さ。すぐに分かるが、読む合間の消費を見逃し、機種によってはずれている
//!   減り: 残りの容量が減った量。合間の消費も含むので正確だが、減るまで分からない
//! 初めは速さを使い、容量が減るほど減りを重く見る。
//! 重い作業を始めたら、残り時間を長く答え続けないように、それまでの平均を捨てて直近の消費に合わせる
#![cfg_attr(not(test), no_std)]

const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
const FULL: u64 = 1_000_000_000; // 満充電。容量は単位（mWh・mAh）によらず、これに対する割合で扱う
const WINDOW: u64 = 45 * MINUTE; // 平均をとる長さ
const LEARNED: u64 = 5 * MINUTE; // 充電の前の平均を、次に使い始めるときに何分ぶんとして残すか
const RECENT: u64 = 5 * MINUTE;  // 直近の消費をとる長さ
const RISING: u64 = 3 * MINUTE;  // 消費の増加がこれより続いたら、一時的なものでないとみなす
const WARM_UP: u64 = MINUTE;     // 前の平均がなければ、これだけ測るまで答えない
const GAP: u64 = 30_000;         // 読む間隔がこれより空いたら（スリープなど）、その間は数えない
const TRUST: u64 = FULL / 200;   // これだけ減ったら、減りと速さを半分ずつ見る
const JUMP: u64 = FULL / 50;     // 速さから見てこれより余計に減ったら、機器が残りの容量を直したとみなす
const FASTEST: u64 = 20 * FULL;  // 速さの上限（1 時間あたり）

/// 放電しているときの、機器の答え。時刻は ms、容量は mWh か mAh、速さは mW か mA
#[derive(Clone, Copy)]
pub struct Reading {
    pub now: u64,
    pub full: u64,
    pub remaining: u64,
    pub rate: Option<u64>, // 分からなければ None
}

// 使った量（満充電に対する割合 × ms / 時）と、かかった時間（ms）。WINDOW より古い分は薄れる
#[derive(Clone, Copy)]
struct Average {
    used: u64,
    time: u64,
}

impl Average {
    const EMPTY: Self = Self { used: 0, time: 0 };

    fn add(&mut self, used: u64, time: u64, window: u64) {
        self.used += used;
        self.time += time;
        self.limit(window);
    }

    fn limit(&mut self, window: u64) {
        if self.time > window {
            self.used -= self.used / self.time * (self.time - window);
            self.time = window;
        }
    }

    // 消費を by / of 倍にする
    fn scale(&mut self, by: u64, of: u64) {
        // 掛けてもあふれない桁にそろえる
        let shift = (64 - (by | of).leading_zeros()).saturating_sub(28);
        let per_hour = self.per_hour().unwrap_or(0).min(FASTEST) * (by >> shift) / (of >> shift).max(1);
        self.used = per_hour.min(FASTEST) * self.time;
    }

    // 1 時間あたりの割合
    fn per_hour(&self) -> Option<u64> {
        (self.time != 0).then(|| self.used / self.time)
    }
}

pub struct Estimator {
    by_rate: Average,
    by_drop: Average,
    recent: Average, // 直近の速さ
    rising: u64,     // 直近の消費が平均を大きく超えている時間
    full: u64,       // 平均をとったときの満充電の容量
    last: Option<Reading>,
    since_drop: u64, // 残りの容量が最後に変わってからの時間
    aligned: bool,   // 残りの容量が変わる瞬間を見た（それまでは、いつから数えればよいか分からない）
    elapsed: u64,
    shown: Option<u16>,
}

impl Estimator {
    pub const fn new() -> Self {
        Self { by_rate: Average::EMPTY, by_drop: Average::EMPTY, recent: Average::EMPTY, rising: 0, full: 0, last: None, since_drop: 0, aligned: false, elapsed: 0, shown: None }
    }

    /// AC につながっている。平均は、次に使い始めるときの手がかりに残す
    pub fn charging(&mut self) {
        if self.last.is_none() {
            return;
        }
        let learned = self.drain().map_or(Average::EMPTY, |drain| {
            let time = self.by_rate.time.max(self.by_drop.time).min(LEARNED);
            Average { used: drain * time, time }
        });
        *self = Self { by_rate: learned, full: self.full, ..Self::new() };
    }

    /// 使える残り時間（分）。まだ分からなければ None。大きいほど粗く丸める
    pub fn discharging(&mut self, reading: Reading) -> Option<u16> {
        if reading.full == 0 {
            return self.shown;
        }
        let reading = Reading { remaining: reading.remaining.min(reading.full), ..reading };
        // バッテリーを替えたら、同じ消費が新しい容量のどれだけに当たるかに直す
        if self.full != reading.full {
            for average in [&mut self.by_rate, &mut self.by_drop, &mut self.recent] {
                average.scale(self.full, reading.full);
            }
            self.full = reading.full;
            self.last = None;
        }
        match self.last {
            Some(last) if reading.now.saturating_sub(last.now) <= GAP => self.measure(last, reading),
            _ => self.realign(),
        }
        self.last = Some(reading);
        let drain = self.drain().filter(|&drain| drain != 0 && (self.elapsed >= WARM_UP || self.by_rate.time >= LEARNED));
        self.shown = drain.map(|drain| self.round(share(reading.remaining, reading.full) * 60 / drain));
        self.shown
    }

    fn measure(&mut self, last: Reading, reading: Reading) {
        let time = reading.now.saturating_sub(last.now);
        self.elapsed += time;
        self.since_drop += time;
        if let Some(rate) = reading.rate {
            let used = share(rate, reading.full).min(FASTEST) * time;
            self.by_rate.add(used, time, WINDOW);
            self.recent.add(used, time, RECENT);
            self.follow_rise(time);
        }
        if reading.remaining > last.remaining {
            self.realign();
        } else if reading.remaining < last.remaining {
            let drop = share(last.remaining - reading.remaining, reading.full);
            let expected = self.by_rate.per_hour().or(self.by_drop.per_hour()).map(|rate| rate * (self.since_drop / 1000) / (HOUR / 1000));
            if expected.is_some_and(|expected| drop > expected * 4 + JUMP) {
                return self.realign();
            }
            if self.aligned {
                self.by_drop.add(drop * HOUR, self.since_drop, WINDOW);
            }
            self.aligned = true;
            self.since_drop = 0;
        }
    }

    // 直近の消費が平均の 1.5 倍を超えたまま続いたら、直近に合わせる
    fn follow_rise(&mut self, time: u64) {
        let (Some(recent), Some(average)) = (self.recent.per_hour(), self.by_rate.per_hour()) else { return };
        if self.recent.time < RECENT || recent <= average * 3 / 2 {
            self.rising = 0;
            return;
        }
        self.rising += time;
        if self.rising > RISING {
            self.by_drop.scale(recent, average);
            self.by_drop.limit(RECENT);
            self.by_rate = self.recent;
            self.rising = 0;
        }
    }

    fn realign(&mut self) {
        (self.aligned, self.since_drop) = (false, 0);
    }

    // 平均の消費（1 時間あたりの割合）
    fn drain(&self) -> Option<u64> {
        match (self.by_rate.per_hour(), self.by_drop.per_hour()) {
            (Some(rate), Some(drop)) => {
                // 掛けてもあふれない細かさにする
                let (weight, trust) = (self.by_drop.used / HOUR / 1000, TRUST / 1000);
                Some((rate * trust + drop * weight) / (trust + weight))
            }
            (rate, drop) => rate.or(drop),
        }
    }

    // 1 時間以上は 10 分、10 分以上は 5 分ごとにする。境目で行き来しないように、はっきり変わるまで前の値を保つ
    fn round(&self, minutes: u64) -> u16 {
        let minutes = minutes.min(60_000);
        let step = if minutes >= 60 { 10 } else if minutes >= 10 { 5 } else { 1 };
        match self.shown {
            Some(shown) if minutes.abs_diff(shown.into()) * 4 <= step * 3 => shown,
            _ => ((minutes + step / 2) / step * step).max(1) as u16,
        }
    }
}

impl Default for Estimator {
    fn default() -> Self {
        Self::new()
    }
}

fn share(amount: u64, full: u64) -> u64 {
    amount.min(u32::MAX.into()) * FULL / full
}

#[cfg(test)]
mod tests;
