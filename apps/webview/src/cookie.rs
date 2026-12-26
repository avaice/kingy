// cookie。ウィンドウが開いている間だけ覚えておく（ファイルには書かない）
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::cmp::Reverse;
use fetch::Url;
use fetch::http::Request;

use crate::{files, guard};

// 上限（RFC 6265bis）
const MAX: usize = 3000; // 覚えておく数（超えたら、最後に使ったのが古いものから捨てる）
const MAX_PER_SITE: usize = 180; // そのうち、同じサイトのもの
const MAX_PAIR: usize = 4096; // 名前と値の長さ
const MAX_ATTRIBUTE: usize = 1024;
const MAX_HEADER: usize = 64 << 10; // Set-Cookie の値の全体
const MAX_AGE: u64 = 400 * 86400;

// 別のサイトから頼まれた通信に付けてよいか（SameSite。指定がなければ Lax）
#[derive(Clone, Copy, PartialEq)]
enum SameSite {
    None,
    Lax,
    Strict,
}

// 通信で扱う cookie の範囲
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Scope {
    pub strict: bool, // SameSite=Strict も送る
    pub lax: bool,    // SameSite=Lax も送る
    pub keep: bool,   // SameSite のついたものも受け取る
}

impl Scope {
    pub const ALL: Scope = Scope { strict: true, lax: true, keep: true };
    // 別のサイトから頼まれた、ページの移動でない通信
    pub const CROSS: Scope = Scope { strict: false, lax: false, keep: false };

    // 別のタスクへ渡す形
    pub fn bits(self) -> u64 {
        u64::from(self.strict) | u64::from(self.lax) << 1 | u64::from(self.keep) << 2
    }

    pub fn from_bits(bits: u64) -> Scope {
        Scope { strict: bits & 1 != 0, lax: bits & 2 != 0, keep: bits & 4 != 0 }
    }
}

struct Cookie {
    name: String,
    value: String,
    domain: String,
    host_only: bool,
    path: String,
    secure: bool,
    http_only: bool,
    same_site: SameSite,
    expires: Option<u64>, // 1970 年からの秒。None はアプリを閉じるまで
    used: u64,            // 最後に使った時刻（kingy::ticks）
}

struct Jar(UnsafeCell<Vec<Cookie>>);
unsafe impl Sync for Jar {} // アプリは1つの流れでしか動かない
static JAR: Jar = Jar(UnsafeCell::new(Vec::new()));

fn jar() -> &'static mut Vec<Cookie> {
    unsafe { &mut *JAR.0.get() }
}

fn host_of(url: &Url) -> String {
    url.host().unwrap_or("").trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase()
}

fn domain_match(host: &str, domain: &str) -> bool {
    host == domain || !guard::is_ip(host) && host.len() > domain.len() && host.ends_with(domain) && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
}

fn path_match(path: &str, cookie: &str) -> bool {
    path == cookie || path.starts_with(cookie) && (cookie.ends_with('/') || path.as_bytes().get(cookie.len()) == Some(&b'/'))
}

// URL の道すじの、最後の / までのところ
fn default_path(url: &Url) -> String {
    let path = url.path();
    match path.rfind('/') {
        Some(0) | None => String::from("/"),
        Some(end) => String::from(&path[..end]),
    }
}

// Set-Cookie の値（http は応答のヘッダから、false は document.cookie から）
pub fn set(url: &Url, header: &str, http: bool, scope: Scope) {
    if !matches!(url.scheme(), "http" | "https") || header.bytes().any(|b| b < 0x20 && b != b'\t' || b == 0x7f) || header.len() > MAX_HEADER {
        return;
    }
    let mut parts = header.split(';');
    let Some((name, value)) = parts.next().and_then(|pair| pair.split_once('=')) else {
        return;
    };
    let (name, value) = (name.trim(), value.trim());
    if name.is_empty() || name.len() + value.len() > MAX_PAIR {
        return;
    }
    if !files::own() {
        return files::set_cookie(url, header, http, scope);
    }
    let safe = guard::trustworthy(url);
    let host = host_of(url);
    let now = kingy::time();
    let mut cookie = Cookie {
        name: name.into(),
        value: value.into(),
        domain: host.clone(),
        host_only: true,
        path: default_path(url),
        secure: false,
        http_only: false,
        same_site: SameSite::Lax,
        expires: None,
        used: kingy::ticks(),
    };
    let mut rooted = false; // Path=/ と書いてある
    let (mut max_age, mut until) = (None, None);
    for attr in parts {
        let (key, val) = attr.split_once('=').unwrap_or((attr, ""));
        let (key, val) = (key.trim(), val.trim());
        if val.len() > MAX_ATTRIBUTE {
            continue;
        }
        if key.eq_ignore_ascii_case("domain") {
            let domain = val.trim_start_matches('.').to_ascii_lowercase();
            if domain.is_empty() {
                (cookie.domain, cookie.host_only) = (host.clone(), true);
                continue;
            }
            if !domain_match(&host, &domain) {
                return; // ほかのサイトの cookie は受け取らない
            }
            if guard::public_suffix(&domain) {
                // みんなで使うドメインの全体には渡さない
                if domain != host {
                    return;
                }
                (cookie.domain, cookie.host_only) = (domain, true);
                continue;
            }
            cookie.domain = domain;
            cookie.host_only = false;
        } else if key.eq_ignore_ascii_case("path") {
            cookie.path = if val.starts_with('/') { val.into() } else { default_path(url) };
            rooted = val == "/";
        } else if key.eq_ignore_ascii_case("secure") {
            cookie.secure = true;
        } else if key.eq_ignore_ascii_case("httponly") {
            cookie.http_only = true;
        } else if key.eq_ignore_ascii_case("samesite") {
            cookie.same_site = match val {
                val if val.eq_ignore_ascii_case("none") => SameSite::None,
                val if val.eq_ignore_ascii_case("strict") => SameSite::Strict,
                _ => SameSite::Lax,
            };
        } else if key.eq_ignore_ascii_case("max-age") {
            max_age = seconds(val).or(max_age);
        } else if key.eq_ignore_ascii_case("expires") {
            until = date(val).or(until);
        }
    }
    cookie.expires = max_age.map(|seconds| if seconds == 0 { 0 } else { now.saturating_add(seconds) }).or(until).map(|t| t.min(now.saturating_add(MAX_AGE)));
    if !http && cookie.http_only || cookie.secure && !safe {
        return;
    }
    if cookie.same_site == SameSite::None && !cookie.secure || cookie.same_site != SameSite::None && !scope.keep {
        return;
    }
    let named = |prefix: &str| cookie.name.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix));
    if named("__Secure-") && !cookie.secure || named("__Host-") && !(cookie.secure && cookie.host_only && rooted) {
        return;
    }
    let jar = jar();
    // 安全でない通信から、Secure の cookie を差し替えさせない
    if !safe && jar.iter().any(|c| c.secure && c.name == cookie.name && (domain_match(&c.domain, &cookie.domain) || domain_match(&cookie.domain, &c.domain)) && path_match(&cookie.path, &c.path)) {
        return;
    }
    let old = jar.iter().position(|c| c.name == cookie.name && c.domain == cookie.domain && c.host_only == cookie.host_only && c.path == cookie.path);
    if old.is_some_and(|at| !http && jar[at].http_only) {
        return;
    }
    let expired = cookie.expires.is_some_and(|t| t <= now);
    match old {
        Some(at) if expired => {
            jar.remove(at);
        }
        Some(at) => jar[at] = cookie, // 順番は、最初に作ったときのまま
        None if expired => {}
        None => {
            let site = String::from(guard::site(&cookie.domain));
            jar.push(cookie);
            trim(jar, now, &site);
        }
    }
}

// 上限を超えた分を捨てる。1 つのサイトが、ほかのサイトの分を追い出さないように、site の分から見る
fn trim(jar: &mut Vec<Cookie>, now: u64, site: &str) {
    if jar.len() <= MAX_PER_SITE {
        return;
    }
    jar.retain(|c| c.expires.is_none_or(|t| t > now));
    let own = |c: &Cookie| domain_match(&c.domain, site);
    if jar.iter().filter(|c| own(c)).count() > MAX_PER_SITE
        && let Some((at, _)) = jar.iter().enumerate().filter(|(_, c)| own(c)).min_by_key(|(_, c)| (c.secure, c.used))
    {
        jar.remove(at);
    }
    if jar.len() > MAX
        && let Some((at, _)) = jar.iter().enumerate().min_by_key(|(_, c)| c.used)
    {
        jar.remove(at);
    }
}

// url に送る cookie（"a=1; b=2"）。http でなければ HttpOnly のものは入れない
pub fn get(url: &Url, http: bool, scope: Scope) -> String {
    if !matches!(url.scheme(), "http" | "https") {
        return String::new();
    }
    if !files::own() {
        return files::cookie(url, http, scope);
    }
    let host = host_of(url);
    let path = url.path();
    let secure = guard::trustworthy(url);
    let now = kingy::time();
    jar().retain(|c| c.expires.is_none_or(|t| t > now));
    let used = kingy::ticks();
    let mut found: Vec<&Cookie> = Vec::new();
    for c in jar().iter_mut() {
        let host_ok = if c.host_only { host == c.domain } else { domain_match(&host, &c.domain) };
        let site_ok = match c.same_site {
            SameSite::None => true,
            SameSite::Lax => scope.lax,
            SameSite::Strict => scope.strict,
        };
        if !site_ok || !host_ok || !path_match(path, &c.path) || c.secure && !secure || c.http_only && !http {
            continue;
        }
        c.used = used;
        found.push(c);
    }
    found.sort_by_key(|c| Reverse(c.path.len())); // 長い Path が先
    let mut out = String::new();
    for c in found {
        if !out.is_empty() {
            out.push_str("; ");
        }
        out.push_str(&c.name);
        out.push('=');
        out.push_str(&c.value);
    }
    out
}

// url と同じサイトの cookie を捨てる
pub fn forget(url: &Url) {
    let host = host_of(url);
    let site = guard::site(&host);
    jar().retain(|c| guard::site(&c.domain) != site);
}

// リクエストの Cookie ヘッダを、行き先に合わせて付け直す。scope が None なら付けない
pub fn apply(request: &mut Request, scope: Option<Scope>) {
    let cookies = scope.map_or(String::new(), |scope| get(&request.url, true, scope));
    if cookies.is_empty() {
        request.headers.remove("Cookie");
    } else {
        request.headers.set("Cookie", cookies.as_bytes());
    }
}

// 応答の Set-Cookie を覚える
pub fn store(url: &Url, response: &fetch::http::Response, scope: Scope) {
    for value in response.headers.get_all("Set-Cookie") {
        if let Ok(text) = core::str::from_utf8(value) {
            set(url, text, true, scope);
        }
    }
}

// Max-Age の値。負の数は 0
fn seconds(text: &str) -> Option<u64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(if digits.len() < text.len() { 0 } else { digits.parse().unwrap_or(u64::MAX) })
}

// 先頭の数字（min〜max 桁）と、その後ろ
fn number(text: &[u8], min: usize, max: usize) -> Option<(u64, &[u8])> {
    let len = text.iter().take_while(|b| b.is_ascii_digit()).count();
    let (digits, rest) = text.split_at(len);
    (min..=max).contains(&len).then(|| (digits.iter().fold(0, |n, b| n * 10 + u64::from(b - b'0')), rest))
}

// "07:28:00"
fn clock(text: &[u8]) -> Option<(u64, u64, u64)> {
    let (hour, rest) = number(text, 1, 2)?;
    let (minute, rest) = number(rest.strip_prefix(b":")?, 1, 2)?;
    let (second, _) = number(rest.strip_prefix(b":")?, 1, 2)?;
    Some((hour, minute, second))
}

// Expires の日付（"Wed, 21 Oct 2015 07:28:00 GMT"）を 1970 年からの秒にする。それより前は 0。読み方は RFC 6265 の 5.1.1
fn date(text: &str) -> Option<u64> {
    const MONTHS: [&[u8; 3]; 12] = [b"jan", b"feb", b"mar", b"apr", b"may", b"jun", b"jul", b"aug", b"sep", b"oct", b"nov", b"dec"];
    let (mut time, mut day, mut month, mut year) = (None, None, None, None);
    let delimiter = |b: &u8| matches!(b, b'\t' | b' '..=b'/' | b';'..=b'@' | b'['..=b'`' | b'{'..=b'~');
    for word in text.as_bytes().split(delimiter).filter(|word| !word.is_empty()) {
        if time.is_none() && let Some(found) = clock(word) {
            time = Some(found);
        } else if day.is_none() && let Some((n, _)) = number(word, 1, 2) {
            day = Some(n);
        } else if month.is_none() && let Some(at) = MONTHS.iter().position(|name| word.get(..3).is_some_and(|head| head.eq_ignore_ascii_case(*name))) {
            month = Some(at as u64 + 1);
        } else if year.is_none() && let Some((n, _)) = number(word, 2, 4) {
            year = Some(match n {
                0..=69 => n + 2000,
                70..=99 => n + 1900,
                _ => n,
            });
        }
    }
    let ((hour, minute, second), d, m, y) = (time?, day?, month?, year?);
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match m {
        2 => 28 + u64::from(leap),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=days).contains(&d) || y < 1601 || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // 1970-01-01 からの日数
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y / 400;
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((era * 146097 + doe).checked_sub(719468).map_or(0, |days| days * 86400 + hour * 3600 + minute * 60 + second))
}
