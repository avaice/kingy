// WebSocket の通信。手順は web::websocket が受け持ち、ここは TCP か TLS でつないで、バイトの並びを運ぶ。待たずに少しずつ進める
use crate::cookie::{self, Scope};
use crate::guard::{Guard, Initiator};
use crate::live::now_ms;
use crate::net::{self, Slot};
use crate::socket::{Conn, Trouble};
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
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
const CHUNK: usize = 64 << 10; // 1 回に受け取る最大
const MAX_SENDING: usize = 32 << 20; // 相手が受け取るのを待って、ためておく量の上限。超えたら切る（仕様の full）
const OPEN_MS: f64 = 30_000.0; // つながるのを待つ時間（TLS の握手まで）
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
    since: f64, // つなぎ始めたか、閉じ始めた時刻
    closing: bool,
    sending: VecDeque<Vec<u8>>,
    at: usize, // sending の先頭のうち、渡し終えた量
    left: usize, // sending に残っている量
    full: bool,
}

static OPENED: AtomicUsize = AtomicUsize::new(0);

// 開いている 1 本分
struct Opened {
    _slot: Slot,
}

impl Opened {
    fn new() -> Option<Opened> {
        if OPENED.load(Relaxed) >= MAX_OPEN {
            return None;
        }
        OPENED.fetch_add(1, Relaxed);
        Some(Opened { _slot: Slot::new() })
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        OPENED.fetch_sub(1, Relaxed);
    }
}

// ページに渡す結果
pub enum Event {
    Open(Vec<(String, String)>), // 要求に足すヘッダー
    Data(Vec<u8>),
    Sent(usize),
    Closed(String),
}

#[derive(Default)]
pub struct Wires {
    list: Vec<Wire>,
}

impl Wires {
    pub fn open(&mut self, id: u32, url: &web::url::Url, client: &Client) -> bool {
        let Some(mut url) = url.href().strip_prefix("ws").and_then(|rest| Url::parse(&format!("http{rest}"), None).ok()) else { return false };
        crate::hsts::upgrade(&mut url);
        let guard = Guard::new(Initiator::new(client.clone(), ""), "", "websocket", Credentials::Include);
        let scope = guard.cookies(&Request::get(url.clone()));
        self.list.push(Wire { id, url, client: client.clone(), scope, stage: Stage::Waiting, conn: Conn::None, slot: None, since: 0.0, closing: false, sending: VecDeque::new(), at: 0, left: 0, full: false });
        true
    }

    pub fn send(&mut self, id: u32, data: Vec<u8>) {
        if let Some(wire) = self.find(id) {
            wire.push(data);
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
        self.list.retain_mut(|wire| {
            if matches!(wire.stage, Stage::Waiting) && !wire.closing {
                wire.slot = Opened::new();
                if wire.slot.is_none() {
                    return true;
                }
                (wire.stage, wire.since) = (Stage::Resolving, now_ms());
            }
            match wire.advance(&mut events) {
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

impl Wire {
    fn push(&mut self, mut data: Vec<u8>) {
        self.full |= data.len() > MAX_SENDING - self.left;
        if self.full {
            (self.sending, self.at, self.left) = (VecDeque::new(), 0, 0);
            return;
        }
        self.left += data.len();
        match self.sending.back_mut() {
            Some(last) if last.len() + data.len() <= CHUNK => last.append(&mut data), // 短いものはまとめる
            _ => self.sending.push_back(data),
        }
    }

    // 進められるだけ進める。もういらなければ false
    fn advance(&mut self, events: &mut Vec<(u32, Event)>) -> Result<bool, String> {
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
            return Err("net::ERR_CONNECTION_CLOSED".into());
        }
        let mut sent = 0;
        while let Some(data) = self.sending.front() {
            let n = self.conn.write(&data[self.at..])?;
            sent += n;
            self.at += n;
            self.left -= n;
            if self.at < data.len() {
                break;
            }
            self.at = 0;
            self.sending.pop_front();
        }
        let flushed = self.conn.flush()?;
        if self.closing {
            return Ok(!(self.sending.is_empty() && flushed) && now_ms() - self.since < CLOSE_MS);
        }
        if sent > 0 {
            events.push((self.id, Event::Sent(sent)));
        }
        let mut data = vec![0; CHUNK];
        match self.conn.read(&mut data)? {
            None => {}
            Some(0) => return Err("net::ERR_CONNECTION_CLOSED".into()),
            Some(n) => {
                data.truncate(n);
                events.push((self.id, Event::Data(data)));
            }
        }
        Ok(true)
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

pub fn deliver(vm: &mut Vm, events: Vec<(u32, Event)>) {
    for (id, event) in events {
        match event {
            Event::Open(headers) => web::websocket::opened(vm, id, &headers),
            Event::Data(data) => web::websocket::received(vm, id, &data),
            Event::Sent(n) => web::websocket::sent(vm, id, n),
            Event::Closed(why) => web::websocket::closed(vm, id, &why),
        }
    }
}
