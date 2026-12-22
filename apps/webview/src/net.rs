// ページを取ってくる。HTTP・圧縮・文字コードは fetch クレートが受け持ち、ここは Kingy の通信をつなぐだけ
use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell, UnsafeCell};
use core::net::Ipv4Addr;
use fetch::http::{Request, Response as HttpResponse};
use fetch::url::percent_decode;
use fetch::{BodyMode, Event, LoadError, Loader, Step};
use tls::TlsStream;

use crate::{cookie, download, pdf_view};

pub use fetch::Url;

const MAX_PAGE: usize = 8 << 20;
const STREAM_CHUNK: usize = 256 << 10; // JS の通信で、一度に渡す量の目安
const MAX_STREAMS: usize = 12;         // JS の通信を同時にいくつまで開くか
const MAX_PER_HOST: usize = 6;         // そのうち、同じつなぎ先へのもの
const TEXT_RECV_TIMEOUT_SECS: u64 = 10; // 待つ受信と同じ、データが来ない時間の上限
pub const MAX_IMAGES: usize = 6; // 画像やフォントを同時にいくつまで読むか
const MAX_CONNS: usize = 18; // 同時に開く接続の数の上限（カーネルの枠は全部のアプリで 24 本）

// 打ち込まれた文字を URL にする。「example.com/a」のようにスキームがなければ https とみなす
pub fn parse(text: &str) -> Option<Url> {
    let text = text.trim();
    let url = if text.contains("://") { Url::parse(text, None) } else { Url::parse(&format!("https://{text}"), None) };
    url.ok().filter(openable)
}

const SEARCH: &str = "https://lite.duckduckgo.com/lite/?q=";

// 打ち込まれた文字の行き先。URL らしくなければ検索
pub fn address(text: &str) -> Option<Url> {
    let text = text.trim();
    let url = text.contains("://") || !text.contains(char::is_whitespace) && (text.contains('.') || text.starts_with("localhost"));
    if url { parse(text) } else { search(text) }
}

// text の検索結果
pub fn search(text: &str) -> Option<Url> {
    Url::parse(&format!("{SEARCH}{}", encode(text.trim())), None).ok()
}

// フォームの値を URL に入れられる形に（空白は +）
pub fn encode(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// ページの中に書かれた href の行き先。開けないもの（mailto: やページ内の # など）は None
pub fn join(base: &Url, href: &str) -> Option<Url> {
    let href = href.trim();
    if href.is_empty() || href.starts_with('#') {
        return None;
    }
    base.join(href).ok().filter(openable)
}

// <meta http-equiv=refresh content="0; url=行き先"> の行き先。すぐ（5 秒まで）移るものだけ。行き先のない再読み込みは None
pub fn refresh(doc: &engine::Document, base: &Url) -> Option<Url> {
    use engine::names;
    let meta = doc.descendants(doc.root()).find(|&n| {
        doc.is_html(n, names::META) && doc.attr(n, names::HTTP_EQUIV).is_some_and(|v| v.trim().eq_ignore_ascii_case("refresh"))
    })?;
    let content = doc.attr(meta, names::CONTENT)?;
    let (delay, rest) = content.split_once([';', ',']).unwrap_or((content, ""));
    if delay.trim().parse::<u32>().is_ok_and(|seconds| seconds > 5) {
        return None;
    }
    let rest = rest.trim();
    let target = match rest.get(..3) {
        Some(head) if head.eq_ignore_ascii_case("url") => rest[3..].trim_start().strip_prefix('=')?,
        _ => rest,
    };
    join(base, target.trim().trim_matches(['"', '\'']).trim())
}

fn openable(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https" | "file")
}

// HTML アプリのパッケージ（apps/<名前>）。中身は file:///apps/<名前>/<パス> で読める
struct Mount(UnsafeCell<Option<(String, Vec<u8>)>>);
unsafe impl Sync for Mount {} // アプリは1つの流れでしか動かない
static MOUNT: Mount = Mount(UnsafeCell::new(None));

pub fn mount(name: &str, bytes: Vec<u8>) {
    unsafe { *MOUNT.0.get() = Some((String::from(name), bytes)) };
}

// パッケージの中身のパス（apps/<名前>/ の後ろ）
fn mounted(path: &str) -> Option<&'static [u8]> {
    let (name, bytes) = unsafe { (*MOUNT.0.get()).as_ref()? };
    let rest = path.strip_prefix("apps/")?.strip_prefix(name.as_str())?.strip_prefix('/')?;
    package::Package::open(bytes)?.file(rest)
}

// USB メモリのファイル（パッケージの中身も）を読む
pub fn read_local(path: &str) -> Option<Vec<u8>> {
    if let Some(bytes) = mounted(path) {
        return Some(bytes.to_vec());
    }
    if !crate::api::allowed(kingy::Permission::Read) {
        return None;
    }
    let size = kingy::read_file(path, &mut [])?;
    if size > MAX_PAGE {
        return None;
    }
    let mut body = vec![0; size];
    kingy::read_file(path, &mut body)?;
    Some(body)
}

// file: の URL が指すファイルのパス
fn local_path(url: &Url) -> Result<String, String> {
    let path = percent_decode(url.path().as_bytes());
    let path = path.strip_prefix(b"/").unwrap_or(&path);
    core::str::from_utf8(path).map(String::from).map_err(|_| String::from("bad file name"))
}

// file: の URL を、USB メモリのファイルとして読む。.html と .htm はページ、それ以外は文章として扱う
fn local(url: &Url) -> Result<Response, String> {
    let path = local_path(url)?;
    let body = read_local(&path).ok_or_else(|| format!("cannot open {path}"))?;
    let lower = path.to_ascii_lowercase();
    let html = lower.ends_with(".html") || lower.ends_with(".htm");
    Ok(Response { url: url.clone(), body, html })
}

// file: の URL を開く。PDF は大きくても開けるように、要る所だけを後で読む
fn open_local(url: &Url) -> Result<Opened, String> {
    let path = local_path(url)?;
    if local_type(&path) != "application/pdf" || mounted(&path).is_some() {
        return local(url).map(Opened::Page);
    }
    let size = crate::api::allowed(kingy::Permission::Read).then(|| kingy::read_file(&path, &mut [])).flatten();
    let size = size.ok_or_else(|| format!("cannot open {path}"))?;
    let read = move |at: usize, buf: &mut [u8]| kingy::read_file_at(&path, at, buf);
    Ok(Opened::Pdf(url.clone(), pdf::Source::parts(size, Box::new(read))))
}

pub fn read_media_file(url: &str) -> Option<Vec<u8>> {
    let url = Url::parse(url, None).ok()?;
    if url.scheme() != "file" || url.host().is_some_and(|host| !host.is_empty()) {
        return None;
    }
    let path = percent_decode(url.path().as_bytes());
    let path = core::str::from_utf8(path.strip_prefix(b"/")?).ok()?;
    if local_type(path) != "video/mp4" {
        return None;
    }
    read_local(path)
}

// Explorer から渡された道すじを file: の URL にする。USB メモリにないときは None
pub fn local_url(path: &str) -> Option<Url> {
    let path = path.trim().trim_start_matches('/');
    if path.is_empty() || mounted(path).is_none() && (!crate::api::allowed(kingy::Permission::Read) || kingy::read_file(path, &mut []).is_none()) {
        return None;
    }
    Url::parse(&format!("file:///{path}"), None).ok()
}

pub struct Response {
    pub url: Url, // リダイレクトをたどった後の場所
    pub body: Vec<u8>, // UTF-8 に直した本文
    pub html: bool,
}

// 開いた結果。ページか、保存するかどうか聞くファイル
pub enum Opened {
    Page(Response),
    File(Download),
    Pdf(Url, pdf::Source), // USB メモリの PDF
}

// ページとして見せられない（HTML や文字ではない）応答。ヘッダまで読んで止めてある
pub struct Download {
    job: Job,
    pub name: String,
    pub size: Option<u64>,
}

impl Download {
    // PDF を見る画面で開けるもの（添付と書かれていれば、開かずに保存する）
    pub fn is_pdf(&self) -> bool {
        let Some(response) = self.job.loader.response() else { return false };
        let kind = response.headers.get_str("Content-Type").unwrap_or("").split(';').next().unwrap_or("");
        kind.trim().eq_ignore_ascii_case("application/pdf") && !attachment(response) && self.size.is_none_or(|size| size <= pdf_view::MAX_SIZE as u64)
    }

    // リダイレクトをたどった後の場所
    pub fn url(&self) -> &Url {
        &self.job.at
    }

    // 続きを、待たずに少し受け取る（溜めすぎないように、届いた分ずつ返る）。take で取り出す。読み終えたら Some
    pub fn poll(&mut self, buf: &mut [u8]) -> Option<Result<(), String>> {
        self.job.hold = false;
        self.job.stream = true;
        self.job.advance(false, buf, &mut |_| {})
    }

    // 届いた分を取り出す
    pub fn take(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.job.body)
    }

    // 読み終えた。接続を返して、応答が失敗でなかったかを見る
    pub fn finish(self, result: Result<(), String>) -> Result<(), String> {
        let (loaded, _) = self.job.finish(result);
        let (_, _, _, _, status) = loaded?;
        if status >= 400 { Err(format!("HTTP {status}")) } else { Ok(()) }
    }
}

enum Conn {
    None,
    Tcp(u64),
    Tls(TlsStream),
}

// 取ってくるのにかかった時間（CPU のクロックの数）。リダイレクトした分も足す
#[derive(Default, Clone, Copy)]
pub struct Timing {
    pub dns: u64,
    pub tcp: u64,
    pub tls: u64,  // 握手
    pub wait: u64, // 送ってから、最初の返事が届くまで
    pub all: u64,  // 全部
    pub connects: u32,
}

// start から今までの時間を to に足して、今を返す
fn lap(start: u64, to: &mut u64) -> u64 {
    let now = kingy::ticks();
    *to += now - start;
    now
}

// つなぎ先（TLS か、ホスト、ポート）
type Target = (bool, String, u16);

// 開いている接続の数と、読み終えて空いている接続。
// 接続はカーネルの枠と受信バッファを使うので、ページを読み終えたら release で閉じる
struct Pool {
    open: usize,
    idle: Vec<(Conn, Target)>,
    encoding: fetch::encoding::Encoding, // 今のページの文字コード。charset のない CSS はこれで読む
    pictures: Vec<Rc<Picture>>,
    sheets: Vec<Sheet>,
    ahead: Vec<(String, Result<Vec<u8>, String>)>, // 文書を出す前に読んでおいたスタイルシート（求めた URL）
}
struct Shared(UnsafeCell<Pool>);
unsafe impl Sync for Shared {} // アプリは1つの流れでしか動かない
static POOL: Shared = Shared(UnsafeCell::new(Pool { encoding: fetch::encoding::Encoding::Utf8, open: 0, idle: Vec::new(), pictures: Vec::new(), sheets: Vec::new(), ahead: Vec::new() }));

fn pool() -> &'static mut Pool {
    unsafe { &mut *POOL.0.get() }
}

// 空いている接続を全部閉じる
pub fn release() {
    for (conn, _) in core::mem::take(&mut pool().idle) {
        conn.close();
    }
}

impl Conn {
    // つなぐ（TLS の握手は、この後 shake で進める）。開いている接続が上限なら、空いているものを閉じて場所を作る
    fn open(host: &str, port: u16, tls: bool, timing: &mut Timing) -> Result<Conn, String> {
        while pool().open >= MAX_CONNS && !pool().idle.is_empty() {
            pool().idle.remove(0).0.close();
        }
        if !crate::api::allowed(kingy::Permission::External) {
            return Err(String::from("missing permission: External"));
        }
        timing.connects += 1;
        let start = kingy::ticks();
        let ip = match host.parse::<Ipv4Addr>() {
            Ok(ip) => ip.octets(),
            Err(_) => kingy::dns_resolve_with_error(host.as_bytes()).map_err(|message| format!("{host}: {message}"))?,
        };
        let start = lap(start, &mut timing.dns);
        let tcp = kingy::tcp_connect(ip, port).ok_or("TCP connect failed")?;
        lap(start, &mut timing.tcp);
        let conn = if tls { TlsStream::start(host, tcp).map(Conn::Tls).map_err(|error| error.message())? } else { Conn::Tcp(tcp) };
        pool().open += 1;
        Ok(conn)
    }

    // TLS の握手を進める。使えるようになったら true。wait でなければ待たない
    fn shake(&mut self, wait: bool) -> Result<bool, String> {
        match self {
            Conn::Tls(stream) => stream.shake(wait).map_err(|error| error.message()),
            _ => Ok(true),
        }
    }

    fn send(&mut self, data: &[u8]) -> Result<(), String> {
        match self {
            Conn::Tls(stream) => stream.write_all(data).map_err(|error| error.message()),
            Conn::Tcp(tcp) => kingy::tcp_send(*tcp, data).map(|_| ()).ok_or_else(|| "TCP send failed".into()),
            Conn::None => Err("not connected".into()),
        }
    }

    // 届いた量。0 は相手が閉じた（切れたときも 0）。wait でなければ待たず、まだ届いていなければ None
    fn recv(&mut self, buf: &mut [u8], wait: bool) -> Option<usize> {
        match (self, wait) {
            (Conn::Tls(stream), true) => Some(stream.read(buf).unwrap_or(0)),
            (Conn::Tls(stream), false) => stream.try_read(buf).unwrap_or(Some(0)),
            (Conn::Tcp(tcp), true) => Some(kingy::tcp_recv(*tcp, buf).unwrap_or(0)),
            (Conn::Tcp(tcp), false) => match kingy::tcp_try_recv(*tcp, buf) {
                kingy::TcpRecv::Data(n) => Some(n),
                kingy::TcpRecv::NotYet => None,
                kingy::TcpRecv::End | kingy::TcpRecv::Closed => Some(0),
            },
            (Conn::None, _) => Some(0),
        }
    }

    fn close(self) {
        if !matches!(self, Conn::None) {
            pool().open -= 1;
        }
        match self {
            Conn::Tls(stream) => stream.close(),
            Conn::Tcp(tcp) => kingy::tcp_close(tcp),
            Conn::None => {}
        }
    }
}

// url のつなぎ先。http・https でなければ None
fn target(url: &Url) -> Option<Target> {
    let tls = match url.scheme() {
        "http" => false,
        "https" => true,
        _ => return None,
    };
    let host = url.host()?;
    let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    Some((tls, host.into(), url.port_or_default()?))
}

// 1つの URL の読み込み。待ちながら最後まで進めることも、待たずに少しずつ進めることもできる
struct Job {
    loader: Loader,
    bytes: bool, // 本文をバイト列のまま受け取る
    preview: Option<bool>, // 上限まで読むときは Some。本文を途中で切ったら true
    body: Vec<u8>,
    head: Option<(Url, bool, bool)>, // 場所、HTML か、文字として読めるか
    hold: bool,                      // ファイルと分かったところで止まる
    stream: bool,                    // 届いた分ずつ受け取る（JS の通信）
    cookies: bool,                   // cookie を送り、受け取る
    at: Url,                         // いまリクエストしている場所（リダイレクトでも変わる）
    file: Option<(String, Option<u64>)>, // ファイルとして受け取る（名前、大きさ）
    conn: Conn,
    to: Option<Target>,
    reused: bool,      // 送る先が、前から開いていた接続
    untouched: bool,   // conn をまだ使っていない（data: URL など）
    sent: Option<u64>, // 送って、まだ返事が届いていない
    recv_deadline: Option<u64>, // 待たない受信でデータを待つ期限
    shaking: Option<u64>, // TLS の握手を始めた時刻（終わったら None）
    start: u64,
    timing: Timing,
}

// (リダイレクトをたどった後の場所, 本文, HTML か, 文字として読めたか, ステータス)
type Loaded = (Url, Vec<u8>, bool, bool, u16);

impl Job {
    // cookie を送らず、受け取らない
    fn without_cookies(request: Request) -> Job {
        let mut job = Job::with_request(request, true);
        job.cookies = false;
        job.loader.request_mut().headers.remove("Cookie");
        job
    }

    fn with_request(mut request: Request, bytes: bool) -> Job {
        cookie::apply(&mut request);
        let at = request.url.clone();
        let to = target(&request.url);
        let mut loader = Loader::with_request(request);
        if bytes {
            loader.body_mode = BodyMode::Bytes;
        }
        // 同じつなぎ先の空いている接続があれば使う
        let idle = &mut pool().idle;
        let (conn, to) = match idle.iter().position(|(_, kept)| Some(kept) == to.as_ref()) {
            Some(at) => {
                let (conn, to) = idle.remove(at);
                loader.reuse(to.0, &to.1, to.2);
                (conn, Some(to))
            }
            None => (Conn::None, None),
        };
        let reused = to.is_some();
        Job { loader, bytes, preview: None, body: Vec::new(), head: None, hold: false, stream: false, cookies: true, at, file: None, conn, to, reused, untouched: true, sent: None, recv_deadline: None, shaking: None, start: kingy::ticks(), timing: Timing::default() }
    }

    // 進められるだけ進める。wait なら届くのを待って最後まで。読み終えたら結果を返す
    fn advance(&mut self, wait: bool, buf: &mut [u8], progress: &mut dyn FnMut(&str)) -> Option<Result<(), String>> {
        let Job { loader, bytes, preview, body, head, hold, stream, cookies, at, file, conn, to, reused, untouched, sent, recv_deadline, shaking, timing, .. } = self;
        let (paused, overflow, redirected, grown) = (Cell::new(false), Cell::new(false), Cell::new(false), Cell::new(0usize));
        // request は loader.max_body で制限済み。ページの上限で途中までにしない
        let keep = file.is_some() || *stream || preview.is_some();
        let mut sink = |event: Event| match event {
            Event::Head(head_event) => {
                if let (true, Some(response)) = (*cookies, head_event.response) {
                    cookie::store(head_event.url, response);
                }
                let html = head_event.content_type.is_none_or(|kind| kind.essence.contains("html"));
                *head = Some((head_event.url.clone(), html, head_event.text));
                let response = head_event.response.filter(|response| response.status < 400);
                if *hold && response.is_some_and(|response| !head_event.text || attachment(response)) {
                    *file = Some((file_name(head_event.url, response), response.and_then(content_length)));
                    paused.set(true);
                }
            }
            Event::Text(text) => {
                grown.set(grown.get() + text.len());
                collect(body, text.as_bytes(), file.is_some(), keep, &overflow)
            }
            Event::Bytes(part) => {
                if *bytes || file.is_some() {
                    grown.set(grown.get() + part.len());
                    collect(body, part, file.is_some(), keep, &overflow);
                }
            }
            Event::Redirect { response, to } => {
                if *cookies {
                    cookie::store(at, response);
                }
                *at = to.clone();
                redirected.set(true);
            }
        };
        loop {
            if overflow.get() {
                return Some(Err("file too large".into()));
            }
            if paused.get() {
                return Some(Ok(()));
            }
            if let Some(start) = *shaking {
                match conn.shake(wait) {
                    Ok(true) => {
                        lap(start, &mut timing.tls);
                        *shaking = None;
                    }
                    Ok(false) if kingy::ticks() - start >= TEXT_RECV_TIMEOUT_SECS * kingy::ticks_per_second() => return Some(Err("TLS handshake timeout".into())),
                    Ok(false) => return None,
                    Err(message) => return Some(Err(message)),
                }
            }
            match loader.step(&mut sink) {
                Step::Connect { host, port, tls } => {
                    core::mem::replace(conn, Conn::None).close();
                    (*to, *reused, *untouched) = (Some((tls, host.into(), port)), false, false);
                    progress(host);
                    match Conn::open(host, port, tls, timing) {
                        Ok(opened) => {
                            *conn = opened;
                            *shaking = tls.then(kingy::ticks);
                        }
                        Err(message) => return Some(Err(message)),
                    }
                }
                Step::Send(data) => {
                    *untouched = false;
                    if let Err(message) = conn.send(data) {
                        if !*reused {
                            return Some(Err(message));
                        }
                        *reused = false;
                        loader.closed(&mut sink); // 開いていた接続が切れていた。つなぎ直して送り直す
                        continue;
                    }
                    sent.get_or_insert_with(kingy::ticks);
                }
                Step::Recv => match conn.recv(buf, wait) {
                    Some(0) => {
                        *recv_deadline = None;
                        loader.closed(&mut sink);
                    }
                    Some(n) => {
                        *recv_deadline = None;
                        if let Some(sent) = sent.take() {
                            lap(sent, &mut timing.wait);
                        }
                        loader.feed(&buf[..n], &mut sink);
                        if redirected.replace(false) && *cookies {
                            cookie::apply(loader.request_mut());
                        }
                        if *stream && grown.get() >= STREAM_CHUNK {
                            return None; // 届いた分を先に渡す
                        }
                    }
                    None => {
                        if !*bytes {
                            let now = kingy::ticks();
                            let deadline = *recv_deadline.get_or_insert_with(|| now + TEXT_RECV_TIMEOUT_SECS * kingy::ticks_per_second());
                            if now >= deadline {
                                return Some(Err("receive timeout".into()));
                            }
                        }
                        return None;
                    }
                },
                Step::Done => return Some(Ok(())),
                Step::Failed(LoadError::TooLarge) if preview.is_some() => {
                    *preview = Some(true);
                    return Some(Ok(()));
                }
                Step::Failed(error) => return Some(Err(format!("{error:?}"))),
            }
        }
    }

    // 読み終えた。接続を使い回せるなら、空いている接続に戻す
    fn finish(mut self, result: Result<(), String>) -> (Result<Loaded, String>, Timing) {
        let conn = core::mem::replace(&mut self.conn, Conn::None);
        match self.to.take() {
            Some(to) if self.untouched || (result.is_ok() && self.loader.reusable()) => pool().idle.push((conn, to)),
            _ => conn.close(),
        }
        lap(self.start, &mut self.timing.all);
        let status = self.loader.response().map_or(200, |response| response.status);
        let loaded = result.and_then(|()| {
            let (url, html, text) = self.head.take().ok_or("no response")?;
            Ok((url, core::mem::take(&mut self.body), html, text, status))
        });
        (loaded, self.timing)
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        core::mem::replace(&mut self.conn, Conn::None).close();
    }
}

// 本文を溜める。ページは上限まで、ファイルは上限を超えたら overflow。keep なら切らずに全部
fn collect(body: &mut Vec<u8>, part: &[u8], file: bool, keep: bool, overflow: &Cell<bool>) {
    if file && body.len() + part.len() > download::MAX_SIZE {
        overflow.set(true);
    } else if keep || body.len() < MAX_PAGE {
        body.extend_from_slice(part);
    }
}

fn attachment(response: &HttpResponse) -> bool {
    let disposition = response.headers.get_str("Content-Disposition").unwrap_or("");
    disposition.trim_start().get(..10).is_some_and(|head| head.eq_ignore_ascii_case("attachment"))
}

fn content_length(response: &HttpResponse) -> Option<u64> {
    response.headers.get_str("Content-Length")?.trim().parse().ok()
}

// 保存するときの名前。Content-Disposition の filename、なければ URL の最後の部分
fn file_name(url: &Url, response: Option<&HttpResponse>) -> String {
    let disposition = response.and_then(|response| response.headers.get_str("Content-Disposition")).unwrap_or("");
    let named = disposition.split(';').filter_map(|part| part.split_once('=')).find(|(key, _)| key.trim().eq_ignore_ascii_case("filename"));
    let raw = match named {
        Some((_, value)) => String::from(value.trim().trim_matches('"')),
        None => {
            let last = url.path().rsplit('/').find(|part| !part.is_empty()).unwrap_or("");
            String::from_utf8_lossy(&percent_decode(last.as_bytes())).into_owned()
        }
    };
    download::safe_name(&raw)
}

const ACCEPT_PAGE: &[u8] = b"text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";
const ACCEPT_CSS: &[u8] = b"text/css,*/*;q=0.1";

// 読みたい言語。navigator.languages と揃える
pub fn accept_language() -> &'static [u8] {
    if kingy::language() == kingy::Language::Japanese {
        b"ja-JP,en-US;q=0.9,en;q=0.8"
    } else {
        b"en-US,en;q=0.9"
    }
}

// 取りに行くもとの文書（Referer に入れる）
#[derive(Clone, Default)]
pub struct Referrer {
    url: Option<Url>,
    policy: String, // <meta name=referrer> の値
}

impl Referrer {
    pub fn new(url: Option<Url>, policy: &str) -> Referrer {
        Referrer { url: url.filter(|url| url.scheme().starts_with("http")), policy: policy.trim().to_ascii_lowercase() }
    }

    pub fn of(doc: &engine::Document, url: &Url) -> Referrer {
        Referrer::new(Some(url.clone()), web::net::referrer_policy(doc).unwrap_or(""))
    }

    // to へ送る値（Referrer Policy）
    pub fn value(&self, to: &Url) -> Option<String> {
        let url = self.url.as_ref()?;
        let same = url.same_origin(to);
        let down = url.scheme() == "https" && to.scheme() != "https";
        let (full, origin) = match self.policy.as_str() {
            "no-referrer" | "never" => (false, false),
            "same-origin" => (same, false),
            "origin" => (false, true),
            "strict-origin" => (false, !down),
            "origin-when-cross-origin" | "origin-when-crossorigin" => (same, true),
            "no-referrer-when-downgrade" | "default" => (!down, false),
            "unsafe-url" | "always" => (true, true),
            _ => (same, !down),
        };
        if full {
            return Some(String::from(url.as_str().split('#').next().unwrap_or("")));
        }
        let port = url.port().map_or(String::new(), |port| format!(":{port}"));
        origin.then(|| format!("{}://{}{port}/", url.scheme(), url.host().unwrap_or("")))
    }

    // Referer と Sec-Fetch-*（Fetch Metadata）を付ける
    pub fn apply(&self, request: &mut Request, dest: &str, mode: &str) {
        if trustworthy(&request.url) {
            let to = &request.url;
            let site = match &self.url {
                None => "none",
                Some(url) if url.same_origin(to) => "same-origin",
                Some(url) if url.scheme() == to.scheme() && site(url) == site(to) => "same-site",
                Some(_) => "cross-site",
            };
            for (name, value) in [("Sec-Fetch-Dest", dest), ("Sec-Fetch-Mode", mode), ("Sec-Fetch-Site", site)] {
                request.headers.set(name, value.as_bytes());
            }
        }
        if let Some(value) = self.value(&request.url) {
            request.headers.set("Referer", value.as_bytes());
        }
    }
}

// 通信の途中で書き換えられないとみなせる相手か（Secure Contexts）
fn trustworthy(url: &Url) -> bool {
    let host = url.host().unwrap_or("");
    url.scheme() == "https" || matches!(host, "localhost" | "127.0.0.1" | "[::1]") || host.ends_with(".localhost")
}

// 登録できるドメイン（同じサイトかを比べる）。公開サフィックスは、よくあるものだけを見分ける
fn site(url: &Url) -> &str {
    const SHARED: [&str; 14] = ["github.io", "gitlab.io", "pages.dev", "workers.dev", "vercel.app", "netlify.app", "web.app", "firebaseapp.com", "herokuapp.com", "appspot.com", "cloudfront.net", "amazonaws.com", "blogspot.com", "azurewebsites.net"];
    let host = url.host().unwrap_or("");
    let tail = |n: usize| host.rmatch_indices('.').nth(n - 1).map_or(host, |(i, _)| &host[i + 1..]);
    if host.starts_with('[') || host.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return host;
    }
    let two = tail(2);
    let country = two.split_once('.').is_some_and(|(second, top)| top.len() == 2 && matches!(second, "co" | "com" | "ne" | "net" | "or" | "org" | "ac" | "edu" | "go" | "gov" | "gr" | "ed" | "lg" | "ad"));
    if country || SHARED.contains(&two) { tail(3) } else { two }
}

pub(crate) fn page_request(method: &str, url: Url) -> Request {
    let mut request = Request::new(method, url);
    request.headers.set("Accept", ACCEPT_PAGE);
    request.headers.set("Accept-Language", accept_language());
    Referrer::default().apply(&mut request, "document", "navigate");
    request
}

// url を取ってくる。リダイレクトはたどる。progress には、つなぐ相手を渡す。ファイルならエラー
pub fn fetch(url: Url, progress: impl FnMut(&str)) -> Result<Response, String> {
    if url.scheme() == "file" {
        return local(&url);
    }
    match load(page_request("GET", url), false, progress)? {
        Opened::Page(response) => Ok(response),
        Opened::File(_) | Opened::Pdf(..) => Err("cannot show this kind of file".into()),
    }
}

pub struct HttpResult {
    pub url: Url,
    pub response: HttpResponse,
    pub body: Vec<u8>,
    pub truncated: bool,
}

pub fn request(request: Request, max_body: usize) -> Result<HttpResult, String> {
    let mut job = Job::with_request(request, true);
    job.preview = Some(false);
    job.loader.max_body = max_body as u64;
    let result = job.advance(true, &mut vec![0u8; 64 * 1024], &mut |_| {}).unwrap_or(Err("stopped".into()));
    let response = job.loader.response().cloned();
    let truncated = job.preview == Some(true);
    let (url, body, _, _, _) = job.finish(result).0?;
    Ok(HttpResult { url, response: response.ok_or("no HTTP response")?, body, truncated })
}

// f の間だけ、ページの文字コードを encoding にする（iframe の中の文書を開くとき）
pub(crate) fn with_encoding<T>(encoding: fetch::encoding::Encoding, f: impl FnOnce() -> T) -> T {
    let old = core::mem::replace(&mut pool().encoding, encoding);
    let out = f();
    pool().encoding = old;
    out
}

// 最後に開いたページの文字コード
pub fn encoding() -> fetch::encoding::Encoding {
    pool().encoding
}

// url を取ってくる。body があれば、フォームの内容として POST する。ファイルなら、ヘッダまでで止める
pub fn visit(url: Url, body: Option<String>, progress: impl FnMut(&str)) -> Result<Opened, String> {
    if url.scheme() == "file" {
        pool().encoding = fetch::encoding::Encoding::Utf8;
        return open_local(&url);
    }
    load(visit_request(url, body), true, progress)
}

fn visit_request(url: Url, body: Option<String>) -> Request {
    match body {
        Some(body) => {
            let mut request = page_request("POST", url);
            request.headers.append("Content-Type", b"application/x-www-form-urlencoded");
            request.body = body.into_bytes();
            request
        }
        None => page_request("GET", url),
    }
}

fn load(request: Request, hold: bool, mut progress: impl FnMut(&str)) -> Result<Opened, String> {
    let mut job = Job::with_request(request, false);
    job.hold = hold;
    let result = job.advance(true, &mut vec![0u8; 64 * 1024], &mut progress).unwrap_or(Err("stopped".into()));
    opened(job, result)
}

fn opened(job: Job, result: Result<(), String>) -> Result<Opened, String> {
    if let (Ok(()), true, Some((name, size))) = (&result, job.hold, job.file.clone()) {
        return Ok(Opened::File(Download { job, name, size }));
    }
    if let Some(encoding) = job.loader.encoding() {
        pool().encoding = encoding;
    }
    text_response(job.finish(result).0?).map(Opened::Page)
}

// visit を、待たずに少しずつ進める（DNS と TCP の接続だけは待つ）。
// HTML を受け取りながら、届いた所の <link rel=stylesheet> を読み始め、全部読んでから終える（出すときに待たないように）
pub struct Visit {
    job: Option<Job>,
    ahead: Option<Ahead>,
    early: Option<Streams>, // 先読みしているスクリプトと画像（文書を出すときに、ページへ渡す）
    scanned: usize, // 本文のうち、タグを拾い終えた所まで
    done: Option<Result<Opened, String>>,
    buf: Vec<u8>,
}

impl Visit {
    pub fn start(url: Url, body: Option<String>) -> Visit {
        forget_ahead();
        forget_early();
        if url.scheme() == "file" {
            pool().encoding = fetch::encoding::Encoding::Utf8;
            return Visit { job: None, ahead: None, early: None, scanned: 0, done: Some(open_local(&url)), buf: Vec::new() };
        }
        let mut job = Job::with_request(visit_request(url, body), false);
        job.hold = true;
        Visit { job: Some(job), ahead: None, early: None, scanned: 0, done: None, buf: vec![0u8; 64 * 1024] }
    }

    // 読み終えていれば結果を返す
    pub fn poll(&mut self) -> Option<Result<Opened, String>> {
        if let Some(job) = self.job.as_mut() {
            let result = job.advance(false, &mut self.buf, &mut |_| {});
            let job = self.job.as_mut()?;
            // 届いた所までのスタイルシートを読み始める
            match &job.head {
                Some((url, true, true)) if job.file.is_none() => {
                    if self.ahead.as_ref().is_none_or(|ahead| ahead.base != *url) {
                        self.ahead = Some(Ahead::new(url.clone()));
                        self.scanned = 0;
                    }
                    if let Some(ahead) = self.ahead.as_mut()
                        && let Some(end) = job.body.iter().rposition(|&b| b == b'>')
                        && end >= self.scanned
                    {
                        ahead.scan(&job.body[self.scanned..=end]);
                        self.scanned = end + 1;
                    }
                }
                _ => self.ahead = None,
            }
            if let Some(ahead) = self.ahead.as_mut() {
                ahead.pump();
            }
            let result = result?;
            let job = self.job.take()?;
            let opened = opened(job, result);
            match (&opened, self.ahead.as_mut()) {
                (Ok(Opened::Page(response)), Some(ahead)) if response.html && ahead.base == response.url => {
                    ahead.scan(response.body.get(self.scanned..).unwrap_or_default());
                }
                _ => self.ahead = None,
            }
            self.done = Some(opened);
        }
        if let Some(ahead) = self.ahead.as_mut() {
            if !ahead.finish() {
                return None;
            }
            self.early = self.ahead.take().map(|ahead| ahead.streams);
        }
        self.done.take()
    }

    // 先読みしているスクリプトと画像（poll が結果を返したあとで）
    pub fn take_early(&mut self) -> Option<Streams> {
        self.early.take()
    }
}

// 描く前に読んでおくスタイルシートの数の上限（style.rs の MAX_SHEETS より少なく）
const AHEAD_SHEETS: usize = 32;

// HTML の中の、名前が tag のタグの属性（名前は小文字）。解析はせず、タグだけを拾う
fn each_tag(html: &[u8], tag: &[u8], mut each: impl FnMut(&[(String, String)]) -> bool) {
    let mut i = 0;
    loop {
        let Some(at) = html[i..].windows(tag.len() + 1).position(|w| w[0] == b'<' && w[1..].eq_ignore_ascii_case(tag)) else { return };
        i += at + 1 + tag.len();
        if !html.get(i).is_some_and(|b| b.is_ascii_whitespace() || *b == b'/') {
            continue;
        }
        let mut attrs: Vec<(String, String)> = Vec::new();
        // 属性を > まで読む
        loop {
            while html.get(i).is_some_and(|b| b.is_ascii_whitespace() || *b == b'/') {
                i += 1;
            }
            match html.get(i) {
                None => break,
                Some(b'>') => {
                    i += 1;
                    break;
                }
                _ => {}
            }
            let start = i;
            while html.get(i).is_some_and(|b| !b.is_ascii_whitespace() && !b"=>/".contains(b)) {
                i += 1;
            }
            if i == start {
                i += 1; // 読めない字は飛ばす
                continue;
            }
            let name = String::from_utf8_lossy(&html[start..i]).to_ascii_lowercase();
            while html.get(i).is_some_and(u8::is_ascii_whitespace) {
                i += 1;
            }
            let mut value: &[u8] = b"";
            if html.get(i) == Some(&b'=') {
                i += 1;
                while html.get(i).is_some_and(u8::is_ascii_whitespace) {
                    i += 1;
                }
                match html.get(i) {
                    Some(&quote @ (b'"' | b'\'')) => {
                        let from = i + 1;
                        let end = html[from..].iter().position(|&b| b == quote).map_or(html.len(), |n| from + n);
                        value = &html[from..end];
                        i = (end + 1).min(html.len());
                    }
                    _ => {
                        let from = i;
                        while html.get(i).is_some_and(|b| !b.is_ascii_whitespace() && *b != b'>') {
                            i += 1;
                        }
                        value = &html[from..i];
                    }
                }
            }
            attrs.push((name, String::from_utf8_lossy(value).replace("&amp;", "&")));
        }
        if !each(&attrs) {
            return;
        }
    }
}

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

// 文書を出す前に、スタイルシートを並行して読んでおく
struct Ahead {
    base: Url,
    batch: Batch,
    urls: Vec<String>, // start に渡した番号の URL
    queue: VecDeque<(usize, Url)>, // まだ始めていないもの（同時に MAX_IMAGES まで）
    got: Vec<(String, Result<Vec<u8>, String>)>,
    streams: Streams, // スクリプトと画像の先読み
    early: Vec<String>, // 先読みを始めた URL
}

// 先読みするスクリプトと画像の数の上限
const EARLY_SCRIPTS: usize = 24;
const EARLY_IMAGES: usize = 12;
// 先読みの番号（ページの JS の通信の番号と重ならない所）
const EARLY_ID: u32 = 0xFFF0_0000;

impl Ahead {
    fn new(base: Url) -> Ahead {
        let mut batch = Batch::new(Referrer::new(Some(base.clone()), ""));
        batch.ahead = true;
        Ahead { base, batch, urls: Vec::new(), queue: VecDeque::new(), got: Vec::new(), streams: Streams::new(), early: Vec::new() }
    }

    // HTML の一部から、<meta name=referrer> と <link rel=stylesheet> を拾って読み始める
    fn scan(&mut self, html: &[u8]) {
        each_tag(html, b"meta", |attrs| {
            if attr(attrs, "name").is_some_and(|name| name.eq_ignore_ascii_case("referrer"))
                && let Some(content) = attr(attrs, "content").filter(|content| !content.trim().is_empty())
            {
                self.batch.from = Referrer::new(Some(self.base.clone()), content);
            }
            true
        });
        each_tag(html, b"link", |attrs| {
            let rel = attr(attrs, "rel").unwrap_or("").to_ascii_lowercase();
            let words = || rel.split_ascii_whitespace();
            let href = attr(attrs, "href").unwrap_or("").trim();
            if words().any(|word| word == "stylesheet") && !words().any(|word| word == "alternate") && !href.is_empty()
                && let Some(url) = join(&self.base, href).filter(|url| matches!(url.scheme(), "http" | "https"))
            {
                let asked = String::from(bare(url.as_str()));
                if !self.urls.contains(&asked) {
                    self.queue.push_back((self.urls.len(), url));
                    self.urls.push(asked);
                }
            }
            self.urls.len() < AHEAD_SHEETS
        });
        // ふつうのスクリプト（モジュールでなく、CORS でないもの）と、すぐ出る画像
        let mut scripts = 0;
        each_tag(html, b"script", |attrs| {
            let kind = attr(attrs, "type").unwrap_or("").trim().to_ascii_lowercase();
            let classic = kind.is_empty() || kind.ends_with("javascript") || kind == "text/ecmascript";
            if classic && attr(attrs, "nomodule").is_none() && attr(attrs, "crossorigin").is_none()
                && let Some(src) = attr(attrs, "src")
            {
                scripts += usize::from(self.early(src, "script"));
            }
            scripts < EARLY_SCRIPTS
        });
        let mut images = 0;
        each_tag(html, b"img", |attrs| {
            let lazy = attr(attrs, "loading").is_some_and(|loading| loading.eq_ignore_ascii_case("lazy"));
            if !lazy && attr(attrs, "srcset").is_none() && attr(attrs, "crossorigin").is_none()
                && let Some(src) = attr(attrs, "src")
            {
                images += usize::from(self.early(src, "image"));
            }
            images < EARLY_IMAGES
        });
    }

    // ページの JS が頼むのと同じ形で、先読みを始める。始めたら true
    fn early(&mut self, src: &str, dest: &str) -> bool {
        let Some(url) = join(&self.base, src.trim()).filter(|url| matches!(url.scheme(), "http" | "https")) else { return false };
        let asked = String::from(bare(url.as_str()));
        if self.early.contains(&asked) {
            return false;
        }
        let mut request = Request::get(url);
        request.headers.set("User-Agent", web::location::DEFAULT_USER_AGENT.as_bytes());
        request.headers.set("Accept-Language", accept_language());
        // web の <img> と <script> が付けるものと同じ（画像は、描く側と分け合う印にもなる）
        request.headers.set("Accept", if dest == "image" { b"image/webp,image/png,image/*;q=0.8,*/*;q=0.5".as_slice() } else { b"*/*".as_slice() });
        self.batch.from.apply(&mut request, dest, "no-cors");
        let id = EARLY_ID + self.early.len() as u32;
        self.streams.prefetch(id, request, dest == "image");
        if dest == "image"
            && let Some(picture) = Picture::find(&asked)
        {
            picture.early.set(true);
        }
        self.early.push(asked);
        true
    }

    // 待たずに進める
    fn pump(&mut self) {
        self.streams.poll();
        while self.batch.len() < MAX_IMAGES
            && let Some((id, url)) = self.queue.pop_front()
        {
            self.batch.start(id, url, "style");
        }
        for fetched in self.batch.poll() {
            if let Some(url) = self.urls.get(fetched.id) {
                self.got.push((url.clone(), fetched.body));
            }
        }
    }

    // 読み終えたら true。読んだものは、出すときに Batch が使う
    fn finish(&mut self) -> bool {
        self.pump();
        if self.batch.len() > 0 || !self.queue.is_empty() {
            return false;
        }
        pool().ahead.append(&mut self.got);
        true
    }
}

// 読んでおいたスタイルシートを捨てる（文書を出し終えたとき、読み込みをやめたとき）
pub fn forget_ahead() {
    pool().ahead.clear();
    for sheet in &mut pool().sheets {
        sheet.ahead = false;
    }
}

fn text_response((url, body, html, text, status): Loaded) -> Result<Response, String> {
    if !text {
        return Err("cannot show this kind of file".into());
    }
    if body.is_empty() && status >= 400 {
        return Err(format!("HTTP {status}"));
    }
    Ok(Response { url, body, html })
}

// CSS などをいくつかずつ並行して読み、指定順に返す
pub fn fetch_texts(from: Referrer, mut urls: impl Iterator<Item = Option<Url>>) -> impl Iterator<Item = Option<String>> {
    let mut batch = Batch::new(from);
    let mut ready = Vec::new().into_iter();
    core::iter::from_fn(move || {
        if let Some(text) = ready.next() {
            return Some(text);
        }
        let mut group = Vec::new();
        for url in urls.by_ref().take(MAX_IMAGES) {
            if let Some(url) = url {
                batch.start(group.len(), url, "style");
            }
            group.push(None);
        }
        while batch.len() > 0 {
            for fetched in batch.poll() {
                group[fetched.id] = fetched.body.ok().map(|body| {
                    String::from_utf8(body).unwrap_or_else(|err| String::from_utf8_lossy(err.as_bytes()).into_owned())
                });
            }
        }
        ready = group.into_iter();
        ready.next()
    })
}

// 画像や CSS などをいくつも同時に取ってくる
pub struct Batch {
    ahead: bool, // 文書を出す前に読んでいる（読んだスタイルシートを、文書を出すまで覚えておく）
    jobs: Vec<(usize, Job)>,
    from: Referrer,
    shared: Vec<(usize, Url, Rc<Picture>, u64)>, // JS が取っているもの（始めた時刻）
    ready: Vec<Fetched>, // file: の URL は、読んだらすぐここに入れる
    buf: Vec<u8>,
}

// 読み終えたもの。id は start に渡した番号
pub struct Fetched {
    pub id: usize,
    pub body: Result<Vec<u8>, String>,
    pub timing: Timing,
}

impl Batch {
    pub fn new(from: Referrer) -> Batch {
        Batch { ahead: false, from, jobs: Vec::new(), shared: Vec::new(), ready: Vec::new(), buf: Vec::new() }
    }

    // 読んでいる途中の数
    pub fn len(&self) -> usize {
        self.jobs.len() + self.shared.len() + self.ready.len()
    }

    // start に渡した id の読み込みをやめる
    pub fn cancel(&mut self, id: usize) {
        self.jobs.retain(|(job, _)| *job != id);
        self.shared.retain(|(shared, ..)| *shared != id);
        self.ready.retain(|fetched| fetched.id != id);
    }

    // dest は何に使うか（Fetch の destination）。style は文字として読む
    pub fn start(&mut self, id: usize, url: Url, dest: &str) {
        let bytes = dest != "style";
        if url.scheme() == "file" {
            let start = kingy::ticks();
            let body = local(&url).map(|response| response.body);
            let timing = Timing { all: kingy::ticks() - start, ..Timing::default() };
            self.ready.push(Fetched { id, body, timing });
            return;
        }
        if bytes && url.scheme() == "data" {
            let body = fetch::data_url::decode(&url).map(|data| data.body).ok_or_else(|| "data URL".into());
            self.ready.push(Fetched { id, body, timing: Timing::default() });
            return;
        }
        if bytes && let Some(picture) = Picture::find(url.as_str()) {
            picture.wanted.set(true);
            self.shared.push((id, url, picture, kingy::ticks()));
            return;
        }
        self.request(id, url, dest);
    }

    fn request(&mut self, id: usize, url: Url, dest: &str) {
        let bytes = dest != "style";
        if !bytes && let Some(sheet) = Sheet::take(true, url.as_str()) && sheet.utf8() {
            self.ready.push(Fetched { id, body: Ok(sheet.body), timing: Timing::default() });
            return;
        }
        if !bytes && let Some(at) = pool().ahead.iter().position(|(asked, _)| asked == bare(url.as_str())) {
            let (_, body) = pool().ahead.remove(at);
            self.ready.push(Fetched { id, body, timing: Timing::default() });
            return;
        }
        let mut request = Request::get(url);
        self.from.apply(&mut request, dest, if dest == "font" { "cors" } else { "no-cors" });
        request.headers.set("Accept-Language", accept_language());
        if !bytes {
            request.headers.set("Accept", ACCEPT_CSS);
        }
        let mut job = Job::with_request(request, bytes);
        job.loader.fallback = pool().encoding;
        self.jobs.push((id, job));
    }

    // 待たずに進めて、読み終えたものを返す。つなぐときと送るときは待つ
    pub fn poll(&mut self) -> Vec<Fetched> {
        if self.buf.is_empty() {
            self.buf = vec![0u8; 64 * 1024];
        }
        let mut done = Vec::new();
        done.extend(self.ready.drain(..));
        let mut i = 0;
        while i < self.shared.len() {
            if let Progress::Loading = *self.shared[i].2.progress.borrow() {
                i += 1;
                continue;
            }
            let (id, url, picture, start) = self.shared.remove(i);
            let timing = Timing { all: kingy::ticks() - start, ..Timing::default() };
            match &*picture.progress.borrow() {
                Progress::Done => done.push(Fetched { id, body: Ok(picture.take()), timing }),
                Progress::Failed(message) => done.push(Fetched { id, body: Err(message.clone()), timing }),
                _ => self.request(id, url, "image"), // JS がやめたので、自分で取る
            }
        }
        let mut i = 0;
        while i < self.jobs.len() {
            let Some(result) = self.jobs[i].1.advance(false, &mut self.buf, &mut |_| {}) else {
                i += 1;
                continue;
            };
            let (id, job) = self.jobs.remove(i);
            let bytes = job.bytes;
            let head = job.loader.response().filter(|_| !bytes).map(|response| (response.status, String::from(response.reason()), header_list(response)));
            let asked = String::from(bare(job.at.as_str()));
            let (loaded, timing) = job.finish(result);
            if let (Some((status, reason, mut headers)), Ok((_, body, ..))) = (head, &loaded) {
                for (name, value) in &mut headers {
                    if name == "content-type" {
                        *value = format!("{}; charset=utf-8", value.split(';').next().unwrap_or(""));
                    }
                }
                Sheet { js: false, ahead: self.ahead, url: asked, status, reason, headers, body: body.clone() }.keep();
            }
            let body = if bytes {
                loaded.and_then(|(_, body, _, _, status)| if status >= 400 { Err(format!("HTTP {status}")) } else { Ok(body) })
            } else {
                loaded.and_then(text_response).map(|response| response.body)
            };
            done.push(Fetched { id, body, timing });
        }
        done
    }
}

// 読んだスタイルシート。描く側と JS の <link> の両方が使うので、先に取った側が、もう一方のために置いておく
struct Sheet {
    js: bool, // JS が取った
    ahead: bool, // 文書を出す前に取った（出すまでは forget_sheets で捨てない）
    url: String,
    status: u16,
    reason: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>, // 描く側が取ったものは UTF-8 に直してある
}

// JS が取り終えたスタイルシートの中身（UTF-8 のときだけ。描く側が使う）
pub fn js_sheet(url: &str) -> Option<Vec<u8>> {
    let sheet = Sheet::take(true, url)?;
    if sheet.utf8() {
        return Some(sheet.body);
    }
    sheet.keep();
    None
}

// 覚えておくスタイルシートの量
const MAX_SHEETS: usize = 8 << 20;

impl Sheet {
    fn keep(self) {
        let sheets = &mut pool().sheets;
        sheets.retain(|old| old.js != self.js || old.url != self.url);
        sheets.push(self);
        let mut total: usize = sheets.iter().map(|sheet| sheet.body.len()).sum();
        while total > MAX_SHEETS {
            total -= sheets.remove(0).body.len();
        }
    }

    fn take(js: bool, url: &str) -> Option<Sheet> {
        let sheets = &mut pool().sheets;
        let at = sheets.iter().position(|sheet| sheet.js == js && sheet.url == bare(url))?;
        Some(sheets.remove(at))
    }

    // UTF-8 として読めるか（ほかの文字コードなら、描く側が自分で取る）
    fn utf8(&self) -> bool {
        let kind = self.headers.iter().find(|(name, _)| name == "content-type").map_or("", |(_, value)| value);
        let charset = kind.to_ascii_lowercase().split_once("charset=").map(|(_, rest)| String::from(rest.trim_matches(['"', ' '])));
        charset.is_none_or(|name| name.starts_with("utf-8")) && !self.body.starts_with(b"@charset") && core::str::from_utf8(&self.body).is_ok()
    }
}

// JS に渡すヘッダー
fn header_list(response: &HttpResponse) -> Vec<(String, String)> {
    response
        .headers
        .iter()
        .filter(|(name, _)| !["content-encoding", "content-length", "transfer-encoding", "set-cookie"].iter().any(|skip| name.eq_ignore_ascii_case(skip)))
        .map(|(name, value)| (name.to_ascii_lowercase(), String::from_utf8_lossy(value).into_owned()))
        .collect()
}

// JS の <img> が取っている・取った画像。描く側が同じものを取り直さないように分け合う
struct Picture {
    url: String,
    wanted: Cell<bool>, // 描く側が待っている
    early: Cell<bool>,  // 文書を出す前に読み始めた（次のページへ移るまで捨てない）
    body: RefCell<Vec<u8>>,
    progress: RefCell<Progress>,
}

enum Progress {
    Loading,
    Done,
    Failed(String),
    Dropped,
}

// 描く側がまだ受け取っていない画像を覚えておく量
const MAX_PICTURES: usize = 16 << 20;

// 断片（#）は送らないので、外して比べる
fn bare(url: &str) -> &str {
    url.split('#').next().unwrap_or("")
}

impl Picture {
    fn find(url: &str) -> Option<Rc<Picture>> {
        pool().pictures.iter().find(|picture| picture.url == bare(url)).cloned()
    }

    // 中身を受け取る。もう覚えておかない。ほかにも待っていれば写しを渡す
    fn take(self: &Rc<Picture>) -> Vec<u8> {
        pool().pictures.retain(|kept| !Rc::ptr_eq(kept, self));
        if Rc::strong_count(self) > 1 { self.body.borrow().clone() } else { self.body.take() }
    }
}

// 取っている側。途中でやめたら、待っている側に伝える
struct Feed(Rc<Picture>);

impl Feed {
    fn new(request: &Request) -> Option<Feed> {
        let image = request.method == "GET" && (request.headers.get_str("Accept").is_some_and(|accept| accept.starts_with("image/")) || request.headers.get_str("Sec-Fetch-Dest") == Some("font"));
        if !image {
            return None;
        }
        if let Some(old) = Picture::find(request.url.as_str()) {
            if !matches!(*old.progress.borrow(), Progress::Failed(_)) {
                return None;
            }
            pool().pictures.retain(|kept| !Rc::ptr_eq(kept, &old));
        }
        let picture = Rc::new(Picture { url: bare(request.url.as_str()).into(), wanted: Cell::new(false), early: Cell::new(false), body: RefCell::default(), progress: RefCell::new(Progress::Loading) });
        pool().pictures.push(picture.clone());
        Some(Feed(picture))
    }

    fn finish(self, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.0.progress.replace(Progress::Done);
                // 受け取られていない古いものから捨てる
                let size = |picture: &Rc<Picture>| if matches!(*picture.progress.borrow(), Progress::Done) { picture.body.borrow().len() } else { 0 };
                let kept = &mut pool().pictures;
                let mut total: usize = kept.iter().map(size).sum();
                kept.retain(|picture| {
                    let drop = total > MAX_PICTURES && size(picture) > 0;
                    if drop {
                        total -= size(picture);
                    }
                    !drop
                });
            }
            Err(message) => {
                self.0.progress.replace(Progress::Failed(message));
            }
        }
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        let mut progress = self.0.progress.borrow_mut();
        if let Progress::Loading = *progress {
            *progress = Progress::Dropped;
            pool().pictures.retain(|kept| !Rc::ptr_eq(kept, &self.0));
        }
    }
}

// 覚えている画像を捨てる（次のページへ移るとき）
pub fn forget_pictures() {
    pool().pictures.retain(|picture| picture.early.get() || matches!(*picture.progress.borrow(), Progress::Loading));
}

// 文書を出す前に読み始めた画像も、次に forget_pictures したときに捨てる
fn forget_early() {
    for picture in &pool().pictures {
        picture.early.set(false);
    }
}

// 覚えているスタイルシートを捨てる
pub fn forget_sheets() {
    pool().sheets.retain(|sheet| sheet.ahead);
}

// JS の通信（fetch・XHR・スクリプト）。届いた分ずつ返す
#[derive(Clone)]
pub enum Delivery {
    Head { status: u16, text: String, headers: Vec<(String, String)>, url: String },
    Data(Vec<u8>),
    Done(Option<String>),
}

struct Streaming {
    id: u32,
    job: Job,
    head: bool, // Head を渡した
    feed: Option<Feed>,
    sheet: Option<Sheet>,
}

struct Waiting {
    id: u32,
    low: bool, // ほかの通信のあとでよい
    request: Request,
    cookies: bool,
    follow: bool, // リダイレクトを追う。追わないなら 3xx をそのまま渡す
    feed: Option<Feed>,
}

// 先読み（link rel=preload）の結果。同じものを取る次の通信に渡す
struct Kept {
    id: u32,
    key: (String, String, bool), // URL・何に使うか・cookie を送るか
    log: Vec<Delivery>,
    size: usize,
    done: bool,
    to: Vec<u32>, // 途中から加わった通信
}

const MAX_KEPT: usize = 16 << 20; // 覚えておく量

pub struct Streams {
    silent: Vec<u32>, // 先読み（prefetch）の番号。結果は渡さず、同じ通信のために覚えておくだけ
    kept: Vec<Kept>,
    waiting: alloc::collections::VecDeque<Waiting>,
    jobs: Vec<Streaming>,
    ready: Vec<(u32, Delivery)>,
    buf: Vec<u8>,
}

// file: の URL の Content-Type（拡張子から）
pub(crate) fn local_type(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or("");
    let ext = name.rsplit_once('.').map_or("", |(_, ext)| ext).to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" => "application/json",
        "txt" => "text/plain; charset=utf-8",
        "mp4" | "m4s" | "m4v" => "video/mp4",
        "m4a" => "audio/mp4",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

impl Streams {
    pub fn new() -> Streams {
        Streams { silent: Vec::new(), kept: Vec::new(), waiting: Default::default(), jobs: Vec::new(), ready: Vec::new(), buf: Vec::new() }
    }

    // 始める。cookies なら cookie を送り、受け取る。low は急がない。keep なら、結果を次の同じ通信のために覚えておく
    pub fn start(&mut self, id: u32, request: Request, cookies: bool, low: bool, keep: bool) {
        self.start_with(id, request, cookies, low, keep, true);
    }

    // start の、follow でなければリダイレクトを追わないもの（fetch() と XMLHttpRequest。追うのはエンジン）
    pub fn start_with(&mut self, id: u32, request: Request, cookies: bool, low: bool, keep: bool, follow: bool) {
        if request.url.scheme() == "file" {
            let url = String::from(request.url.as_str());
            match local(&request.url) {
                Ok(response) => {
                    let kind = local_type(request.url.path());
                    let headers = vec![(String::from("content-type"), String::from(kind)), (String::from("content-length"), format!("{}", response.body.len()))];
                    self.ready.push((id, Delivery::Head { status: 200, text: String::from("OK"), headers, url }));
                    for part in response.body.chunks(STREAM_CHUNK) {
                        self.ready.push((id, Delivery::Data(part.to_vec())));
                    }
                    self.ready.push((id, Delivery::Done(None)));
                }
                Err(_) => {
                    self.ready.push((id, Delivery::Head { status: 404, text: String::from("Not Found"), headers: Vec::new(), url }));
                    self.ready.push((id, Delivery::Done(None)));
                }
            }
            return;
        }
        let key = (String::from(bare(request.url.as_str())), request.headers.get_str("Sec-Fetch-Dest").map_or(String::new(), String::from), cookies);
        if keep {
            self.kept.push(Kept { id, key, log: Vec::new(), size: 0, done: false, to: Vec::new() });
        } else if follow && request.method == "GET" && let Some(at) = self.kept.iter().position(|k| k.key == key) {
            let kept = &mut self.kept[at];
            self.ready.extend(kept.log.iter().map(|part| (id, part.clone())));
            if kept.done {
                self.kept.remove(at);
            } else {
                kept.to.push(id);
                let first = kept.id;
                self.hurry(first);
            }
            return;
        }
        let feed = Feed::new(&request);
        self.waiting.push_back(Waiting { id, low, request, cookies, follow, feed });
    }

    // 文書の中のスクリプトや画像を、ページが頼む前に読み始める。ページが同じものを頼んだら、その結果を渡す
    pub fn prefetch(&mut self, id: u32, request: Request, low: bool) {
        self.silent.push(id);
        self.start(id, request, true, low, true);
    }

    // 先読みで始めたものが、すぐ要るようになった
    pub fn hurry(&mut self, id: u32) {
        if let Some(w) = self.waiting.iter_mut().find(|w| w.id == id) {
            w.low = false;
        }
    }

    // 先読みの分を覚えて、加わっている通信にも渡す
    fn keep(&mut self, out: &mut Vec<(u32, Delivery)>) {
        for i in 0..out.len() {
            let Some(at) = self.kept.iter().position(|k| k.id == out[i].0 && !k.done) else { continue };
            let part = out[i].1.clone();
            let kept = &mut self.kept[at];
            out.extend(kept.to.iter().map(|&id| (id, part.clone())));
            kept.done = matches!(part, Delivery::Done(_));
            if kept.done && (!kept.to.is_empty() || matches!(part, Delivery::Done(Some(_)))) {
                self.kept.remove(at);
                continue;
            }
            if let Delivery::Data(data) = &part {
                kept.size += data.len();
            }
            kept.log.push(part);
        }
        // 使われないまま多くなったら、古いものから捨てる
        let mut total: usize = self.kept.iter().map(|k| k.size).sum();
        self.kept.retain(|k| {
            let drop = total > MAX_KEPT && k.done;
            if drop {
                total -= k.size;
            }
            !drop
        });
    }

    // 終わっていない通信があるか
    pub fn busy(&self) -> bool {
        !self.waiting.is_empty() || !self.jobs.is_empty() || !self.ready.is_empty()
    }

    // 始められなかった
    pub fn fail(&mut self, id: u32) {
        self.ready.push((id, Delivery::Done(Some(String::from("net::ERR_INVALID_URL")))));
    }

    pub fn abort(&mut self, id: u32) {
        for kept in &mut self.kept {
            kept.to.retain(|&to| to != id);
        }
        self.waiting.retain(|w| w.id != id);
        self.jobs.retain(|s| s.id != id);
        self.ready.retain(|r| r.0 != id);
    }

    // 待たずに進めて、届いたものを返す（つなぐときと送るときは待つ）
    pub fn poll(&mut self) -> Vec<(u32, Delivery)> {
        while self.jobs.len() < MAX_STREAMS {
            let free = |request: &Request| {
                let to = target(&request.url);
                to.is_none() || self.jobs.iter().filter(|s| target(&s.job.at) == to).count() < MAX_PER_HOST
            };
            // 描く側が待っている画像が先
            let wanted = |w: &Waiting| w.feed.as_ref().is_some_and(|feed| feed.0.wanted.get());
            let at = self.waiting.iter().position(|w| wanted(w) && free(&w.request))
                .or_else(|| self.waiting.iter().position(|w| !w.low && free(&w.request)))
                .or_else(|| self.waiting.iter().position(|w| w.low && free(&w.request)));
            let Some(Waiting { id, mut request, cookies, follow, feed, .. }) = at.and_then(|at| self.waiting.remove(at)) else { break };
            let style = request.method == "GET" && request.headers.get_str("Sec-Fetch-Dest") == Some("style") && request.headers.get_str("Origin").is_none();
            if style && let Some(sheet) = Sheet::take(false, request.url.as_str()) {
                let url = String::from(request.url.as_str());
                self.ready.push((id, Delivery::Head { status: sheet.status, text: sheet.reason, headers: sheet.headers, url }));
                self.ready.push((id, Delivery::Data(sheet.body)));
                self.ready.push((id, Delivery::Done(None)));
                continue;
            }
            let sheet = style.then(|| Sheet { js: true, ahead: false, url: bare(request.url.as_str()).into(), status: 0, reason: String::new(), headers: Vec::new(), body: Vec::new() });
            if !cookies {
                request.headers.remove("Cookie");
            }
            let mut job = if cookies { Job::with_request(request, true) } else { Job::without_cookies(request) };
            job.loader.follow_redirects = follow;
            job.stream = true;
            job.preview = None;
            self.jobs.push(Streaming { id, job, head: false, feed, sheet });
        }
        if self.buf.is_empty() && !self.jobs.is_empty() {
            self.buf = vec![0u8; 64 * 1024];
        }
        let mut out = core::mem::take(&mut self.ready);
        let mut i = 0;
        while i < self.jobs.len() {
            let result = self.jobs[i].job.advance(false, &mut self.buf, &mut |_| {});
            let s = &mut self.jobs[i];
            if !s.head && s.job.head.is_some() {
                s.head = true;
                let url = s.job.head.as_ref().map_or(String::new(), |head| String::from(head.0.as_str()));
                let (status, text, headers) = match s.job.loader.response() {
                    Some(response) => {
                        (response.status, String::from(response.reason()), header_list(response))
                    }
                    None => (200, String::from("OK"), Vec::new()), // data: URL
                };
                if let Some(sheet) = &mut s.sheet {
                    sheet.status = status;
                    sheet.headers = headers.clone();
                }
                out.push((s.id, Delivery::Head { status, text, headers, url }));
            }
            if !s.job.body.is_empty() {
                let part = core::mem::take(&mut s.job.body);
                if let Some(feed) = &s.feed {
                    feed.0.body.borrow_mut().extend_from_slice(&part);
                }
                if let Some(sheet) = &mut s.sheet {
                    sheet.body.extend_from_slice(&part);
                }
                out.push((s.id, Delivery::Data(part)));
            }
            let Some(result) = result else {
                i += 1;
                continue;
            };
            let s = self.jobs.remove(i);
            let (id, head) = (s.id, s.head);
            let (loaded, _) = s.job.finish(result);
            if let Some(mut sheet) = s.sheet && let Ok((_, body, _, _, 200)) = &loaded {
                sheet.body.extend_from_slice(body);
                sheet.keep();
            }
            if let Some(feed) = s.feed {
                let result = match &loaded {
                    Ok((_, _, _, _, status)) if *status >= 400 => Err(format!("HTTP {status}")),
                    Ok((_, body, ..)) => {
                        feed.0.body.borrow_mut().extend_from_slice(body);
                        Ok(())
                    }
                    Err(message) => Err(message.clone()),
                };
                feed.finish(result);
            }
            match loaded {
                Ok((_, body, ..)) => {
                    if !body.is_empty() {
                        out.push((id, Delivery::Data(body)));
                    }
                    out.push((id, Delivery::Done(None)));
                }
                Err(_) if head => out.push((id, Delivery::Done(Some(String::from("net::ERR_FAILED"))))),
                Err(message) => out.push((id, Delivery::Done(Some(message)))),
            }
        }
        if self.jobs.is_empty() && self.waiting.is_empty() {
            self.buf = Vec::new();
        }
        if !self.kept.is_empty() {
            self.keep(&mut out);
        }
        if !self.silent.is_empty() {
            out.retain(|(id, _)| !self.silent.contains(id));
        }
        out
    }
}
