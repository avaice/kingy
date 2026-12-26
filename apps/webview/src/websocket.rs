// WebSocket の通信。手順は web::websocket が受け持ち、ここは TCP か TLS でつないで、バイトの並びを運ぶ。待たずに少しずつ進める
use crate::cookie::{self, Scope};
use crate::guard::{Guard, Initiator};
use crate::live::now_ms;
use crate::net::{self, Slot};
use crate::socket::{Conn, Trouble};
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::net::Ipv4Addr;
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use fetch::Url;
use fetch::http::Request;
use i3engine_js::Vm;
use web::net::Credentials;
use web::security::Client;

const MAX_OPEN: usize = 6; // 1 つのタスクで同時に開く数（iframe と Worker の分も合わせる。カーネルの枠は全部のアプリで 24 本）
const MAX_THIRD: usize = 4; // そのうち、別のサイトの iframe などが開ける数
const CHUNK: usize = 64 << 10; // 1 回に受け取る最大
const MAX_HELD: usize = 48 << 20; // 相手が受け取るのを待って、ためておく量の合計の上限（別のサイトの分を除く）。超えたら切る（仕様の full）
const SHARE: usize = 4 << 20; // ほかの接続がどれだけためていても、1 本にためられる量
const THIRD_HELD: usize = 8 << 20; // 別のサイトの 1 本にためられる量。合計で決めると、ほかのサイトの量がわかってしまう
const OPEN_MS: f64 = 30_000.0; // 空きを待つ時間と、つなぎ始めてから答えの頭が届くまでを待つ時間
const STEP_MS: f64 = 8.0; // 1 回の poll で進める時間（画面を止めないため）
const CLOSE_MS: f64 = 5_000.0; // 閉じるときに、残りを送るのを待つ時間

enum Stage {
    Waiting, // 空きを待っている
    Resolving,
    Connecting,
    Shaking,
    Open,
}

struct Wire {
    id: u32,
    url: Url, // ws を http に、wss を https にしたもの
    client: Client,
    scope: Option<Scope>,
    stage: Stage,
    conn: Conn,
    slot: Option<Opened>,
    since: f64, // 頼まれたか、つなぎ始めたか、閉じ始めた時刻
    answered: u8, // 答えの頭の終わり（CR LF CR LF）を、何字まで見たか
    broken: bool, // もう送れない
    closing: bool,
    sending: VecDeque<Vec<u8>>,
    size: usize, // sending の大きさ（先頭の、渡し終えた分も含む）
    held: Arc<Held>,
    at: usize, // sending の先頭のうち、渡し終えた量
    full: bool,
}

static OPENED: AtomicUsize = AtomicUsize::new(0);
static THIRD: AtomicUsize = AtomicUsize::new(0); // OPENED のうち、別のサイトのもの
static HELD: AtomicUsize = AtomicUsize::new(0); // Held の大きさの合計（別のサイトの分を除く）

// 開いている 1 本分
struct Opened {
    third: bool,
    _slot: Slot,
}

impl Opened {
    fn new(third: bool) -> Option<Opened> {
        if OPENED.load(Relaxed) >= MAX_OPEN || third && THIRD.load(Relaxed) >= MAX_THIRD {
            return None;
        }
        OPENED.fetch_add(1, Relaxed);
        THIRD.fetch_add(third as usize, Relaxed);
        Some(Opened { third, _slot: Slot::new() })
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        OPENED.fetch_sub(1, Relaxed);
        THIRD.fetch_sub(self.third as usize, Relaxed);
    }
}

// 1 本に、送るためにためている量。Worker のスレッドでは、親に渡す前の分も数える
pub struct Held {
    size: AtomicUsize,
    third: bool,
}

impl Held {
    pub fn new(client: &Client) -> Arc<Held> {
        Arc::new(Held { size: AtomicUsize::new(0), third: client.third_party })
    }

    // あと len をためておけるか
    pub fn room(&self, len: usize) -> bool {
        let size = self.size.load(Relaxed) + len;
        if self.third { size <= THIRD_HELD } else { size <= SHARE || HELD.load(Relaxed) + len <= MAX_HELD }
    }

    pub fn add(&self, n: usize) {
        self.size.fetch_add(n, Relaxed);
        if !self.third {
            HELD.fetch_add(n, Relaxed);
        }
    }

    pub fn sub(&self, n: usize) {
        self.size.fetch_sub(n, Relaxed);
        if !self.third {
            HELD.fetch_sub(n, Relaxed);
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let size = *self.size.get_mut();
        self.sub(size);
    }
}

// ページに渡す結果
pub enum Event {
    Open(Vec<(String, String)>), // 要求に足すヘッダー
    Data(Vec<u8>),
    Sent(usize),
    Closed(String),
    Failed(&'static str), // つながった後でも、error を起こす
}

// ws を http に、wss を https にする
pub fn address(url: &web::url::Url) -> Option<Url> {
    Url::parse(&format!("http{}", url.href().strip_prefix("ws")?), None).ok()
}

#[derive(Default)]
pub struct Wires {
    list: Vec<Wire>,
    buf: Vec<u8>, // 受け取るところ
}

impl Wires {
    pub fn open(&mut self, id: u32, url: &web::url::Url, client: &Client, held: Arc<Held>) -> bool {
        let Some(mut url) = address(url) else { return false };
        crate::hsts::upgrade(&mut url);
        let guard = Guard::new(Initiator::new(client.clone(), ""), "", "websocket", Credentials::Include);
        let scope = guard.cookies(&Request::get(url.clone()));
        self.list.push(Wire { id, url, client: client.clone(), scope, stage: Stage::Waiting, conn: Conn::None, slot: None, since: now_ms(), answered: 0, broken: false, closing: false, sending: VecDeque::new(), size: 0, held, at: 0, full: false });
        true
    }

    // ページが送る 1 通を、ためておけるか。できなければ、次の poll で切る
    pub fn room(&mut self, id: u32, len: usize) -> bool {
        let Some(wire) = self.find(id) else { return true };
        if !wire.held.room(len) {
            wire.overflow();
        }
        !wire.full
    }

    // ためておけなかったものとして、次の poll で切る
    pub fn overflow(&mut self, id: u32) {
        if let Some(wire) = self.find(id) {
            wire.overflow();
        }
    }

    pub fn send(&mut self, id: u32, data: Vec<u8>) {
        if let Some(wire) = self.find(id) {
            wire.held.add(data.len());
            wire.push(data);
        }
    }

    // もう held に足してあるものを送る
    pub fn send_held(&mut self, id: u32, data: Vec<u8>, held: &Held) {
        match self.find(id) {
            Some(wire) => wire.push(data),
            None => held.sub(data.len()),
        }
    }

    pub fn close(&mut self, id: u32) {
        if let Some(wire) = self.find(id) {
            (wire.closing, wire.since) = (true, now_ms());
        }
    }

    pub fn store_cookies(&mut self, id: u32, cookies: &[String]) {
        let Some(Wire { url, scope: Some(scope), .. }) = self.find(id) else { return };
        for value in cookies {
            cookie::set(url, value, true, *scope);
        }
    }

    fn find(&mut self, id: u32) -> Option<&mut Wire> {
        self.list.iter_mut().find(|wire| wire.id == id && !wire.closing)
    }

    pub fn poll(&mut self) -> Vec<(u32, Event)> {
        let mut events = Vec::new();
        if self.list.is_empty() {
            return events;
        }
        self.buf.resize(CHUNK, 0);
        let until = now_ms() + STEP_MS;
        self.list.retain_mut(|wire| {
            if matches!(wire.stage, Stage::Waiting) && !wire.closing {
                wire.slot = Opened::new(wire.client.third_party);
                if wire.slot.is_none() {
                    let waiting = now_ms() - wire.since < OPEN_MS;
                    if !waiting {
                        events.push((wire.id, Event::Closed("net::ERR_INSUFFICIENT_RESOURCES".into())));
                    }
                    return waiting;
                }
                (wire.stage, wire.since) = (Stage::Resolving, now_ms());
            }
            match wire.advance(&mut self.buf, until, &mut events) {
                Ok(keep) => keep,
                Err(_) if wire.closing => false,
                Err(why) => {
                    events.push((wire.id, Event::Closed(why)));
                    false
                }
            }
        });
        events
    }
}

impl From<Trouble> for String {
    fn from(trouble: Trouble) -> String {
        String::from(match trouble.reason {
            "certificate" => "net::ERR_CERT_AUTHORITY_INVALID",
            "tls" => "net::ERR_SSL_PROTOCOL_ERROR",
            _ => "net::ERR_CONNECTION_CLOSED",
        })
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        self.held.sub(self.size);
    }
}

impl Wire {
    fn overflow(&mut self) {
        self.full = true;
        self.sending.clear();
        self.held.sub(self.size);
        (self.size, self.at) = (0, 0);
    }

    // close と pong は、room で断らずに送る
    fn push(&mut self, mut data: Vec<u8>) {
        if self.full {
            self.held.sub(data.len());
            return;
        }
        self.size += data.len();
        match self.sending.back_mut() {
            Some(last) if last.len() + data.len() <= CHUNK => last.append(&mut data), // 短いものはまとめる
            _ => self.sending.push_back(data),
        }
    }

    // 進められるだけ進める。もういらなければ false
    fn advance(&mut self, buf: &mut [u8], until: f64, events: &mut Vec<(u32, Event)>) -> Result<bool, String> {
        if !matches!(self.stage, Stage::Open) {
            if self.closing {
                return Ok(false); // つながる前にやめた
            }
            if now_ms() - self.since >= OPEN_MS {
                return Err("net::ERR_CONNECTION_TIMED_OUT".into());
            }
            if !self.connect()? {
                return Ok(true);
            }
            self.stage = Stage::Open;
            events.push((self.id, Event::Open(self.headers())));
            return Ok(true);
        }
        if self.full {
            if !self.closing {
                events.push((self.id, Event::Failed("Too much data is waiting to be sent")));
            }
            return Ok(false);
        }
        if !self.closing && self.answered < 4 && now_ms() - self.since >= OPEN_MS {
            return Err("net::ERR_CONNECTION_TIMED_OUT".into());
        }
        // 相手が最後に送ったものを渡せるように、先に受け取る
        while !self.closing {
            let Some(n) = self.conn.read(buf)? else {
                if self.broken {
                    return Err("net::ERR_CONNECTION_CLOSED".into());
                }
                break;
            };
            if n == 0 {
                return Err("net::ERR_CONNECTION_CLOSED".into());
            }
            for &byte in &buf[..n] {
                self.answered = match (self.answered, byte) {
                    (4, _) => break,
                    (0 | 2, b'\r') | (1 | 3, b'\n') => self.answered + 1,
                    (_, b'\r') => 1,
                    _ => 0,
                };
            }
            events.push((self.id, Event::Data(buf[..n].to_vec())));
            if now_ms() >= until {
                break;
            }
        }
        if self.broken {
            return Ok(!self.closing);
        }
        let before = self.size - self.at;
        let written = self.write(until);
        let left = self.size - self.at;
        if !self.closing && left < before {
            events.push((self.id, Event::Sent(before - left)));
        }
        match written {
            Ok(done) if self.closing => Ok(!done && now_ms() - self.since < CLOSE_MS),
            Err(why) if self.closing => Err(why),
            Err(_) => {
                self.broken = true; // 届いているものを読み終えてから切る
                Ok(true)
            }
            Ok(_) => Ok(true),
        }
    }

    // 送れるだけ送る。全部送ったら true
    fn write(&mut self, until: f64) -> Result<bool, String> {
        while let Some(data) = self.sending.front() {
            let n = self.conn.write(&data[self.at..])?;
            self.at += n;
            if self.at == data.len() {
                self.held.sub(self.at);
                self.size -= self.at;
                self.at = 0;
                self.sending.pop_front();
            }
            if n == 0 || now_ms() >= until {
                break;
            }
        }
        Ok(self.conn.flush()? && self.sending.is_empty())
    }

    // つなぐのを進める。使えるようになったら true
    fn connect(&mut self) -> Result<bool, String> {
        let host = self.url.host().unwrap_or("");
        if matches!(self.stage, Stage::Resolving) {
            if !crate::api::allowed(kingy::Permission::External) {
                return Err("missing permission: External".into());
            }
            let ip = match host.parse::<Ipv4Addr>() {
                Ok(ip) => ip.octets(),
                Err(_) => match kingy::dns_try_resolve(host.as_bytes()) {
                    None => return Ok(false),
                    Some(answer) => answer.map_err(|_| "net::ERR_NAME_NOT_RESOLVED")?,
                },
            };
            let port = self.url.port_or_default().unwrap_or(0);
            if !net::allowed(Some(&self.client), (self.url.scheme() == "https", host, port), ip) {
                return Err(net::BLOCKED.into());
            }
            let tcp = kingy::tcp_start(ip, port).ok_or("net::ERR_CONNECTION_FAILED")?;
            (self.conn, self.stage) = (Conn::Tcp(tcp), Stage::Connecting);
        }
        if matches!(self.stage, Stage::Connecting) {
            let Conn::Tcp(tcp) = self.conn else { return Ok(false) };
            match kingy::tcp_connected(tcp) {
                None => return Ok(false),
                Some(false) => return Err("net::ERR_CONNECTION_REFUSED".into()),
                Some(true) if self.url.scheme() == "http" => return Ok(true),
                Some(true) => self.conn.secure(host, None)?,
            }
            self.stage = Stage::Shaking;
        }
        Ok(self.conn.shake()?)
    }

    fn headers(&self) -> Vec<(String, String)> {
        let language = String::from_utf8_lossy(crate::net::accept_language()).into_owned();
        let mut headers = vec![(String::from("Accept-Language"), language)];
        let cookies = self.scope.map_or(String::new(), |scope| cookie::get(&self.url, true, scope));
        if !cookies.is_empty() {
            headers.push((String::from("Cookie"), cookies));
        }
        headers
    }
}

pub fn deliver(vm: &mut Vm, id: u32, event: Event) {
    match event {
        Event::Open(headers) => web::websocket::opened(vm, id, &headers),
        Event::Data(data) => web::websocket::received(vm, id, &data),
        Event::Sent(n) => web::websocket::sent(vm, id, n),
        Event::Closed(why) => web::websocket::closed(vm, id, &why),
        Event::Failed(why) => web::websocket::failed(vm, id, why),
    }
}
