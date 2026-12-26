// HSTS（RFC 6797）。https でつなぐように求めたサイト。cookie と同じく、ウィンドウが開いている間だけ覚えておく
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use fetch::Url;
use fetch::http::Headers;

use crate::{files, guard};

const MAX: usize = 1000; // 覚えておく数の上限（超えたら古いものから捨てる）

struct Known {
    host: String,
    below: bool,  // 下のドメインも（includeSubDomains）
    expires: u64, // 1970 年からの秒
}

struct List(UnsafeCell<Vec<Known>>);
unsafe impl Sync for List {} // アプリは1つの流れでしか動かない
static LIST: List = List(UnsafeCell::new(Vec::new()));

fn list() -> &'static mut Vec<Known> {
    unsafe { &mut *LIST.0.get() }
}

// url のドメイン。IP アドレスなら None
fn domain(url: &Url) -> Option<&str> {
    let host = url.host()?;
    let host = host.strip_suffix('.').unwrap_or(host);
    (!guard::is_ip(host)).then_some(host)
}

// Strict-Transport-Security の値。(秒, 下のドメインも)。読めなければ None
fn parse(value: &str) -> Option<(u64, bool)> {
    let (mut age, mut below) = (None, false);
    for part in value.split(';').map(str::trim).filter(|part| !part.is_empty()) {
        let (name, value) = part.split_once('=').unwrap_or((part, ""));
        let (name, value) = (name.trim(), value.trim());
        if name.eq_ignore_ascii_case("max-age") {
            let digits = value.strip_prefix('"').and_then(|value| value.strip_suffix('"')).unwrap_or(value);
            if age.is_some() || digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            age = Some(digits.parse().unwrap_or(u64::MAX));
        } else if name.eq_ignore_ascii_case("includesubdomains") {
            if below {
                return None;
            }
            below = true;
        }
    }
    Some((age?, below))
}

// 応答の Strict-Transport-Security を覚える（https のものだけ。2 つ目からのヘッダーは見ない）
pub fn store(url: &Url, headers: &Headers) {
    if let Some(value) = headers.get_all("Strict-Transport-Security").next().and_then(|value| core::str::from_utf8(value).ok()) {
        keep(url, value);
    }
}

pub fn keep(url: &Url, value: &str) {
    let Some(host) = domain(url).filter(|_| url.scheme() == "https") else { return };
    let Some((age, below)) = parse(value) else { return };
    if !files::own() {
        return files::set_secure(url, value);
    }
    let (list, now) = (list(), kingy::time());
    list.retain(|known| known.host != host && known.expires > now);
    if age == 0 {
        return;
    }
    if list.len() >= MAX {
        list.remove(0);
    }
    list.push(Known { host: host.into(), below, expires: now.saturating_add(age) });
}

pub fn known(host: &str) -> bool {
    if !files::own() {
        return files::secure(host);
    }
    let now = kingy::time();
    list().iter().any(|known| {
        let under = known.below && host.strip_suffix(known.host.as_str()).is_some_and(|rest| rest.ends_with('.'));
        known.expires > now && (known.host == host || under)
    })
}

// https を求めたサイトへの http の URL を、https に変える
pub fn upgrade(url: &mut Url) {
    if url.scheme() == "http"
        && domain(url).is_some_and(known)
        && let Some(secure) = url.as_str().strip_prefix("http:").and_then(|rest| Url::parse(&format!("https:{rest}"), None).ok())
    {
        *url = secure;
    }
}
