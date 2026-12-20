// タイムゾーンの設定。USB メモリの system/config/timezone.ini に書かれたとおりにする（なければ UTC）
//
//   timezone=Asia/Tokyo
//   rule=JST-9
//
// rule は POSIX の TZ の書き方（EST5EDT,M3.2.0,M11.1.0 など）。IANA の表はカーネルに持たず、書いたアプリが引く
use crate::{config, fat32::Fat32};

const CONFIG: &[u8] = b"system/config/timezone.ini";
const MAX_NAME: usize = 64;

// 夏時間に入る日・出る日
#[derive(Clone, Copy)]
enum Day {
    Month(u8, u8, u8), // Mm.w.d
    Julian(u16),       // Jn（うるう日を数えない 1 始まり）
    Zero(u16),         // n（0 始まり）
}

#[derive(Clone, Copy)]
struct Switch {
    day: Day,
    time: i32,
}

// std と dst は、UTC から東向きの秒
#[derive(Clone, Copy)]
struct Rule {
    std: i32,
    dst: Option<(i32, Switch, Switch)>,
}

const UTC: Rule = Rule { std: 0, dst: None };

static mut NAME: [u8; MAX_NAME] = [0; MAX_NAME];
static mut NAME_LEN: usize = 0;
static mut RULE: Rule = UTC;

// 今のタイムゾーンの名前（なければ空）
pub fn name() -> &'static [u8] {
    unsafe { core::slice::from_raw_parts((&raw const NAME).cast::<u8>(), NAME_LEN) }
}

// timezone.ini を読んで、そのとおりのタイムゾーンにする。ファイルがなかったり、読めなかったりしたら UTC
pub fn apply(fs: &Fat32) -> Option<()> {
    let mut text = [0; 256];
    let text = config::read(fs, CONFIG, &mut text).unwrap_or(b"");
    let rule = config::value(text, b"rule").and_then(parse);
    let name = config::value(text, b"timezone").filter(|n| n.len() <= MAX_NAME && n.iter().all(u8::is_ascii_graphic));
    unsafe {
        match (rule, name) {
            (Some(rule), Some(name)) => {
                RULE = rule;
                NAME_LEN = name.len();
                core::ptr::copy_nonoverlapping(name.as_ptr(), (&raw mut NAME).cast::<u8>(), name.len());
            }
            _ => {
                RULE = UTC;
                NAME_LEN = 0;
            }
        }
    }
    Some(())
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.0.first().copied()
    }

    fn eat(&mut self, c: u8) -> Option<()> {
        (self.peek() == Some(c)).then(|| self.0 = &self.0[1..])
    }

    // EST や <+03> のような名前を読み飛ばす
    fn skip_name(&mut self) -> Option<()> {
        let len = if self.eat(b'<').is_some() {
            self.0.iter().position(|&c| c == b'>')? + 1
        } else {
            self.0.iter().take_while(|c| c.is_ascii_alphabetic()).count()
        };
        (len > 0).then(|| self.0 = &self.0[len..])
    }

    fn number(&mut self, max: i32) -> Option<i32> {
        let len = self.0.iter().take_while(|c| c.is_ascii_digit()).count();
        let n = core::str::from_utf8(&self.0[..len]).ok()?.parse().ok().filter(|&n| n <= max)?;
        self.0 = &self.0[len..];
        Some(n)
    }

    // [+-]hh[:mm[:ss]] を秒で
    fn hms(&mut self) -> Option<i32> {
        let sign = if self.eat(b'-').is_some() { -1 } else { self.eat(b'+').map_or(1, |_| 1) };
        let mut seconds = self.number(167)? * 3600;
        for unit in [60, 1] {
            if self.eat(b':').is_some() {
                seconds += self.number(59)? * unit;
            }
        }
        Some(sign * seconds)
    }

    fn switch(&mut self) -> Option<Switch> {
        self.eat(b',')?;
        let day = if self.eat(b'M').is_some() {
            let month = self.number(12).filter(|&m| m >= 1)?;
            self.eat(b'.')?;
            let week = self.number(5).filter(|&w| w >= 1)?;
            self.eat(b'.')?;
            Day::Month(month as u8, week as u8, self.number(6)? as u8)
        } else if self.eat(b'J').is_some() {
            Day::Julian(self.number(365).filter(|&n| n >= 1)? as u16)
        } else {
            Day::Zero(self.number(365)? as u16)
        };
        let time = if self.eat(b'/').is_some() { self.hms()? } else { 7200 };
        Some(Switch { day, time })
    }
}

fn parse(text: &[u8]) -> Option<Rule> {
    let mut r = Reader(text.trim_ascii());
    r.skip_name()?;
    let std = -r.hms()?;
    if r.peek().is_none() {
        return Some(Rule { std, dst: None });
    }
    r.skip_name()?;
    let dst = if matches!(r.peek(), Some(b',') | None) { std + 3600 } else { -r.hms()? };
    let (start, end) = (r.switch()?, r.switch()?);
    r.peek().is_none().then_some(Rule { std, dst: Some((dst, start, end)) })
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}

fn year_of_days(days: i64) -> i64 {
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let month_from_march = (5 * doy + 2) / 153;
    yoe + era * 400 + (month_from_march >= 10) as i64 // 3 月始まりの 10 か月目から次の年
}

fn is_leap(y: i64) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}

// y 年の切り替えの、現地の時計での時刻（1970 年 1 月 1 日 0 時からの秒）
fn local_seconds(s: Switch, y: i64) -> i64 {
    let days = match s.day {
        Day::Month(m, w, d) => {
            let first = days_from_civil(y, m as i64, 1);
            let weekday = (first + 4).rem_euclid(7); // 1970 年 1 月 1 日は木曜
            let length = match m {
                2 => 28 + is_leap(y) as i64,
                4 | 6 | 9 | 11 => 30,
                _ => 31,
            };
            let mut day = 1 + (d as i64 - weekday).rem_euclid(7) + (w as i64 - 1) * 7;
            while day > length {
                day -= 7;
            }
            first + day - 1
        }
        Day::Julian(n) => days_from_civil(y, 1, 1) + n as i64 - 1 + (is_leap(y) && n >= 60) as i64,
        Day::Zero(n) => days_from_civil(y, 1, 1) + n as i64,
    };
    days * 86400 + s.time as i64
}

// UTC の秒 t でのオフセット（東向きの秒）
pub fn offset(t: u64) -> i64 {
    let rule = unsafe { RULE };
    let Some((dst, start, end)) = rule.dst else { return rule.std as i64 };
    let t = t as i64;
    let year = year_of_days((t + rule.std as i64).div_euclid(86400));
    let (mut now, mut latest) = (rule.std, i64::MIN);
    for y in year - 1..=year + 1 {
        for (at, offset) in [(local_seconds(start, y) - rule.std as i64, dst), (local_seconds(end, y) - dst as i64, rule.std)] {
            if at <= t && at >= latest {
                (now, latest) = (offset, at);
            }
        }
    }
    now as i64
}
