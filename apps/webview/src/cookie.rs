// cookie。アプリが動いている間だけ覚えておく（ファイルには書かない）
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use fetch::Url;
use fetch::http::Request;

const MAX: usize = 512; // 覚えておく数の上限（超えたら古いものから捨てる）

struct Cookie {
    name: String,
    value: String,
    domain: String,
    host_only: bool,
    path: String,
    secure: bool,
    http_only: bool,
    expires: Option<u64>, // 1970 年からの秒。None はアプリを閉じるまで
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
    host == domain || host.len() > domain.len() && host.ends_with(domain) && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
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
pub fn set(url: &Url, header: &str, http: bool) {
    if !matches!(url.scheme(), "http" | "https") {
        return;
    }
    let mut parts = header.split(';');
    let Some((name, value)) = parts.next().and_then(|pair| pair.split_once('=')) else {
        return;
    };
    let (name, value) = (name.trim(), value.trim());
    if name.is_empty() {
        return;
    }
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
        expires: None,
    };
    for attr in parts {
        let (key, val) = attr.split_once('=').unwrap_or((attr, ""));
        let (key, val) = (key.trim(), val.trim());
        if key.eq_ignore_ascii_case("domain") {
            let domain = val.trim_start_matches('.').to_ascii_lowercase();
            if domain.is_empty() {
                continue;
            }
            if !domain_match(&host, &domain) {
                return; // ほかのサイトの cookie は受け取らない
            }
            cookie.domain = domain;
            cookie.host_only = false;
        } else if key.eq_ignore_ascii_case("path") && val.starts_with('/') {
            cookie.path = val.into();
        } else if key.eq_ignore_ascii_case("secure") {
            cookie.secure = true;
        } else if key.eq_ignore_ascii_case("httponly") {
            cookie.http_only = true;
        } else if key.eq_ignore_ascii_case("max-age") {
            if let Ok(seconds) = val.parse::<i64>() {
                cookie.expires = Some(if seconds <= 0 { 0 } else { now + seconds as u64 });
            }
        } else if key.eq_ignore_ascii_case("expires") && cookie.expires.is_none() {
            cookie.expires = expires(val);
        }
    }
    if !http && cookie.http_only {
        return;
    }
    let jar = jar();
    if let Some(at) = jar.iter().position(|c| c.name == cookie.name && c.domain == cookie.domain && c.path == cookie.path) {
        if !http && jar[at].http_only {
            return;
        }
        jar.remove(at);
    }
    if cookie.expires.is_some_and(|t| t <= now) {
        return; // 消す指定
    }
    if jar.len() >= MAX {
        jar.remove(0);
    }
    jar.push(cookie);
}

// url に送る cookie（"a=1; b=2"）。http でなければ HttpOnly のものは入れない
pub fn get(url: &Url, http: bool) -> String {
    let host = host_of(url);
    let path = url.path();
    let secure = url.scheme() == "https";
    let now = kingy::time();
    jar().retain(|c| c.expires.is_none_or(|t| t > now));
    let mut out = String::new();
    for c in jar().iter() {
        let host_ok = if c.host_only { host == c.domain } else { domain_match(&host, &c.domain) };
        if !host_ok || !path_match(path, &c.path) || c.secure && !secure || c.http_only && !http {
            continue;
        }
        if !out.is_empty() {
            out.push_str("; ");
        }
        out.push_str(&c.name);
        out.push('=');
        out.push_str(&c.value);
    }
    out
}

// リクエストの Cookie ヘッダを、行き先に合わせて付け直す
pub fn apply(request: &mut Request) {
    let cookies = get(&request.url, true);
    if cookies.is_empty() {
        request.headers.remove("Cookie");
    } else {
        request.headers.set("Cookie", cookies.as_bytes());
    }
}

// 応答の Set-Cookie を覚える
pub fn store(url: &Url, response: &fetch::http::Response) {
    for value in response.headers.get_all("Set-Cookie") {
        if let Ok(text) = core::str::from_utf8(value) {
            set(url, text, true);
        }
    }
}

// Expires の日付（"Wed, 21 Oct 2015 07:28:00 GMT"）
fn expires(text: &str) -> Option<u64> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let (mut day, mut month, mut year, mut time) = (None, None, None, None);
    for word in text.split(|c: char| c == ' ' || c == ',' || c == '-').filter(|w| !w.is_empty()) {
        if word.contains(':') {
            let mut hms = word.split(':').map(|n| n.parse::<u64>().ok());
            if let (Some(Some(h)), Some(Some(m)), Some(Some(s))) = (hms.next(), hms.next(), hms.next()) {
                time = Some(h * 3600 + m * 60 + s);
            }
        } else if let Some(at) = MONTHS.iter().position(|m| word.len() >= 3 && word[..3].eq_ignore_ascii_case(m)) {
            month = Some(at as u64 + 1);
        } else if let Ok(n) = word.parse::<u64>() {
            if day.is_none() && n <= 31 && word.len() <= 2 {
                day = Some(n);
            } else {
                year = Some(if n < 70 { n + 2000 } else if n < 100 { n + 1900 } else { n });
            }
        }
    }
    let (d, m, y) = (day?, month?, year?);
    // 1970-01-01 からの日数
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = y / 400;
    let yoe = y - era * 400;
    let doy = (153 * m + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = (era * 146097 + doe).checked_sub(719468)?;
    Some(days * 86400 + time.unwrap_or(0))
}
