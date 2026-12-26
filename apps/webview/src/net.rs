// ページを取ってくる。HTTP・圧縮・文字コードは fetch クレートが受け持ち、ここは Kingy の通信をつなぐだけ
use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell, UnsafeCell};
use web::net::{Credentials, Redirect, Tainting};
use web::security::{self, Client, Context, Policies, Sandbox, Space, Storage};
use core::net::Ipv4Addr;
use fetch::http::{Request, Response as HttpResponse};
use fetch::url::percent_decode;
use fetch::{BodyMode, Event, LoadError, Loader, Step};
use tls::TlsStream;

use crate::guard::{self, FAILED, Guard, Initiator, Onward, Sheet, Visiting, policies};
use crate::{cookie, download, files, hsts, sites};

pub use fetch::Url;

const MAX_PAGE: usize = 8 << 20;
const STREAM_CHUNK: usize = 256 << 10; // JS の通信で、一度に渡す量の目安
const MAX_STREAMS: usize = 12;         // JS の通信を同時にいくつまで開くか
const MAX_PER_HOST: usize = 6;         // そのうち、同じつなぎ先へのもの
const TEXT_RECV_TIMEOUT_SECS: u64 = 10; // 待つ受信と同じ、データが来ない時間の上限
pub const REST_MS: f64 = 20.0; // 通信を待つ間に眠る時間の上限。届いたらカーネルが起こす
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

// パッケージの中身の URL か
pub fn packaged(url: &Url) -> bool {
    local_path(url).is_ok_and(|path| mounted(&path).is_some())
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
    Ok(Response { url: url.clone(), headers: Vec::new(), body, html, space: Space::Loopback, limit: None })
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
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>, // UTF-8 に直した本文
    pub html: bool,
    pub space: Space, // 取ってきた相手の場所
    pub limit: Option<Client>, // ページやリダイレクトで移ったとき、つなぐ相手を制限する文書
}

// 開いた結果。ページか、保存するかどうか聞くファイル
pub enum Opened {
    Page(Response),
    File(Download),
    Pdf(Url, pdf::Source), // USB メモリの PDF
    Blocked(Blocked),      // LAN などへ移されそうになった
    Elsewhere(Box<Visiting>), // このタスクでは開けないサイトへ転送された
}

// つなぐ前に止めた、LAN や自分の機器への移動。allow で続ける
pub struct Blocked {
    job: Job,
}

impl Blocked {
    // 移そうとした文書か、転送したサーバーの URL
    pub fn from(&self) -> &str {
        self.job.mover.as_deref().or(self.job.client.as_ref().map(|client| &*client.url)).unwrap_or("")
    }

    pub fn to(&self) -> &Url {
        &self.job.at
    }

    pub fn ip(&self) -> Ip {
        self.job.ip.unwrap_or_default()
    }

    // 送るもの（フォームの内容）がある
    pub fn sends(&mut self) -> bool {
        !self.job.loader.request_mut().body.is_empty()
    }

    // この機器への 1 回の移動だけを許して、続きから進める
    pub fn allow(self) -> Visit {
        let mut job = self.job;
        job.granted = job.ip.take();
        core::mem::replace(&mut job.conn, Conn::None).close();
        let opened = job.to.clone().ok_or_else(|| String::from(FAILED)).and_then(|(tls, host, port)| Conn::open(&host, port, tls, &mut job.timing));
        match opened {
            Ok(conn) => {
                job.conn = conn;
                Visit::of(Some(job), None)
            }
            Err(message) => Visit::of(None, Some(Err(message))),
        }
    }
}

// ページとして見せられない（HTML や文字ではない）応答。ヘッダまで読んで止めてある
pub struct Download {
    job: Job,
    pub name: String,
    pub size: Option<u64>,
}

impl Download {
    // url のファイルを取り始める。大きさは、応答が届くまで分からない
    pub fn start(mut url: Url) -> Download {
        hsts::upgrade(&mut url);
        Download { job: Job::new(Request::new("GET", url), true, None), name: String::new(), size: None }
    }

    // 応答のステータスと、本文の大きさ
    pub fn response(&self) -> Option<(u16, Option<u64>)> {
        self.job.loader.response().map(|response| (response.status, content_length(response)))
    }

    // PDF を見る画面で開くもの（添付と書かれていれば、開かずに保存する）
    pub fn is_pdf(&self) -> bool {
        let Some(response) = self.job.loader.response() else { return false };
        let kind = response.headers.get_str("Content-Type").unwrap_or("").split(';').next().unwrap_or("");
        kind.trim().eq_ignore_ascii_case("application/pdf") && !attachment(response)
    }

    // リダイレクトをたどった後の場所
    pub fn url(&self) -> &Url {
        &self.job.at
    }

    pub fn space(&self) -> Space {
        self.job.space().unwrap_or_default()
    }

    pub fn limit(&self) -> Option<Client> {
        self.job.client.clone()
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
    Opening(Opening),
    Tcp(u64),
    Tls(TlsStream),
}

// つなぎ始めた接続
struct Opening {
    host: String,
    port: u16,
    tls: bool,
    tcp: Option<u64>, // None なら、まだ名前を調べている
    since: u64,
}

// 接続の相手の IP アドレス
pub type Ip = [u8; 4];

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
    held: usize, // open のうち、Slot の分
    idle: Vec<(Conn, Target, Ip)>,
    encoding: fetch::encoding::Encoding, // 今のページの文字コード。charset のない CSS はこれで読む
    pictures: Vec<Rc<Picture>>,
    sheets: Vec<KeptSheet>,
    ahead: Vec<(String, Result<Vec<u8>, String>)>, // 文書を出す前に読んでおいたスタイルシート（guard::Sheet::key）
}
struct Shared(UnsafeCell<Pool>);
unsafe impl Sync for Shared {} // アプリは1つの流れでしか動かない
static POOL: Shared = Shared(UnsafeCell::new(Pool { encoding: fetch::encoding::Encoding::Utf8, open: 0, held: 0, idle: Vec::new(), pictures: Vec::new(), sheets: Vec::new(), ahead: Vec::new() }));

fn pool() -> &'static mut Pool {
    unsafe { &mut *POOL.0.get() }
}

// 空いている接続を全部閉じる
pub fn release() {
    for (conn, ..) in core::mem::take(&mut pool().idle) {
        conn.close();
    }
}

impl Conn {
    // つなぎ始める（続きは connect で進める）。開いている接続が上限なら、空いているものを閉じて場所を作る
    fn open(host: &str, port: u16, tls: bool, timing: &mut Timing) -> Result<Conn, String> {
        make_room();
        if !crate::api::allowed(kingy::Permission::External) {
            return Err(String::from("missing permission: External"));
        }
        timing.connects += 1;
        pool().open += 1;
        Ok(Conn::Opening(Opening { host: host.into(), port, tls, tcp: None, since: kingy::ticks() }))
    }

    // 名前を調べてつなぐ。つながったら true（TLS の握手は、この後 shake で進める）。wait でなければ待たない。
    // client はつなぐ文書で、つないでよい相手か確かめる（granted は利用者が許した相手）。相手の IP アドレスは ip に入れる
    fn connect(&mut self, wait: bool, (client, granted): (Option<&Client>, Option<Ip>), ip: &mut Option<Ip>, timing: &mut Timing) -> Result<bool, String> {
        let Conn::Opening(Opening { host, port, tls, tcp, since }) = self else { return Ok(true) };
        if tcp.is_none() {
            let found = match host.parse::<Ipv4Addr>() {
                Ok(ip) => ip.octets(),
                Err(_) => {
                    let answer = if wait { Some(kingy::dns_resolve_with_error(host.as_bytes())) } else { kingy::dns_try_resolve(host.as_bytes()) };
                    let Some(answer) = answer else { return Ok(false) };
                    answer.map_err(|message| format!("{host}: {message}"))?
                }
            };
            *since = lap(*since, &mut timing.dns);
            *ip = Some(found);
            if granted != Some(found) && !allowed(client, (*tls, host, *port), found) {
                return Err(BLOCKED.into());
            }
            let started = if wait { kingy::tcp_connect(found, *port) } else { kingy::tcp_start(found, *port) };
            *tcp = Some(started.ok_or("TCP connect failed")?);
        }
        let Some(handle) = *tcp else { return Ok(false) };
        match kingy::tcp_connected(handle) {
            Some(true) => {}
            Some(false) => return Err("TCP connect failed".into()),
            None => return Ok(false),
        }
        lap(*since, &mut timing.tcp);
        *tcp = None; // この後は、できた接続が閉じる
        *self = if *tls { Conn::Tls(TlsStream::start(host, handle).map_err(|error| error.message())?) } else { Conn::Tcp(handle) };
        Ok(true)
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
            Conn::None | Conn::Opening(_) => Err("not connected".into()),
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
            (Conn::None | Conn::Opening(_), _) => Some(0),
        }
    }

    fn close(self) {
        if !matches!(self, Conn::None) {
            pool().open -= 1;
        }
        match self {
            Conn::Tls(stream) => stream.close(),
            Conn::Tcp(tcp) | Conn::Opening(Opening { tcp: Some(tcp), .. }) => kingy::tcp_close(tcp),
            Conn::None | Conn::Opening(_) => {}
        }
    }
}

// 接続が多すぎたら、空いているものを閉じる
fn make_room() {
    while pool().open >= MAX_CONNS && !pool().idle.is_empty() {
        pool().idle.remove(0).0.close();
    }
}

// Conn の外で開く接続（WebSocket）の 1 本分
pub(crate) struct Slot(());

impl Slot {
    pub fn new() -> Slot {
        make_room();
        pool().open += 1;
        pool().held += 1;
        Slot(())
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        pool().open -= 1;
        pool().held -= 1;
    }
}

pub(crate) const BLOCKED: &str = "net::ERR_BLOCKED_BY_LOCAL_NETWORK_ACCESS_CHECKS";

// 文書から、この相手につないでよいか（Local Network Access）
pub(crate) fn allowed(client: Option<&Client>, (tls, host, port): (bool, &str, u16), ip: Ip) -> bool {
    let scheme = if tls { "https" } else { "http" };
    client.is_none_or(|client| web::url::Url::parse(&format!("{scheme}://{host}:{port}/"), None).is_some_and(|url| security::may_connect(client, &url, ip)))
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
    limited: bool, // データが来ないまま待つ時間に上限がある
    preview: Option<bool>, // 上限まで読むときは Some。本文を途中で切ったら true
    body: Vec<u8>,
    head: Option<(Url, bool, bool)>, // 場所、HTML か、文字として読めるか
    hold: bool,                      // ファイルと分かったところで止まる
    stream: bool,                    // 届いた分ずつ受け取る（JS の通信）
    guard: Option<RefCell<Guard>>,   // ページが頼んだもの
    scope: Cell<Option<cookie::Scope>>, // 扱う cookie（None なら送らず、受け取らない）
    preflight: Option<(Box<Job>, Vec<String>)>, // 先に許しを求める通信と、確かめるヘッダーの名前
    stopped: bool,                   // リダイレクトをたどらずに終えた（redirect: "manual"）
    at: Url,                         // いまリクエストしている場所（リダイレクトでも変わる）
    file: Option<(String, Option<u64>)>, // ファイルとして受け取る（名前、大きさ）
    client: Option<Client>, // つなぐ相手を制限する文書
    visits: bool,           // ページの移動
    top: bool,              // <k-webview> のページの移動。別のサイトへ転送されたら、elsewhere に入れて止まる
    elsewhere: Option<Box<Visiting>>,
    hops: u32,              // 転送された数
    asker: Option<Client>,  // 頼んだ文書（guard がないとき、その文書の cookie の範囲に従う）
    granted: Option<Ip>,    // 制限があっても、利用者が移ってよいとした相手
    mover: Option<String>, // 最後に転送したサーバーの URL
    conn: Conn,
    ip: Option<Ip>, // conn の相手
    to: Option<Target>,
    reused: bool,      // 送る先が、前から開いていた接続
    untouched: bool,   // conn をまだ使っていない（data: URL など）
    sent: Option<u64>, // 送って、まだ返事が届いていない
    recv_deadline: Option<u64>, // 待たない受信でデータを待つ期限
    shaking: Option<u64>, // TLS の握手を始めた時刻（終わったら None）
    start: u64,
    timing: Timing,
}

// CORS で、先に許しを求めるなら、その通信
fn ask(guard: &Guard, request: &Request) -> Option<(Box<Job>, Vec<String>)> {
    let (request, names) = guard.preflight(request)?;
    let mut job = Job::build(request, true, None, Some(guard.connector()));
    job.loader.max_redirects = 0;
    Some((Box::new(job), names))
}

// (リダイレクトをたどった後の場所, 本文, HTML か, 文字として読めたか, ステータス)
type Loaded = (Url, Vec<u8>, bool, bool, u16);

impl Job {
    // guard は、admit を済ませたもの（利用者が開いたものなら None）
    fn new(request: Request, bytes: bool, guard: Option<Guard>) -> Job {
        let scope = guard.as_ref().map_or_else(|| guard::own_cookies(&request.url), |guard| guard.cookies(&request));
        // 許しを求める通信を先に作って、空いている接続を使わせる
        let preflight = guard.as_ref().and_then(|guard| ask(guard, &request));
        let mut job = Job::build(request, bytes, scope, guard.as_ref().map(Guard::connector));
        job.visits = guard.as_ref().is_some_and(Guard::navigates);
        job.guard = guard.map(RefCell::new);
        job.preflight = preflight;
        job
    }

    fn build(mut request: Request, bytes: bool, scope: Option<cookie::Scope>, client: Option<Client>) -> Job {
        cookie::apply(&mut request, scope);
        let at = request.url.clone();
        let mut loader = Loader::with_request(request);
        if bytes {
            loader.body_mode = BodyMode::Bytes;
        }
        let mut job = Job { loader, bytes, limited: !bytes, preview: None, body: Vec::new(), head: None, hold: false, stream: false, guard: None, scope: Cell::new(scope), preflight: None, stopped: false, at, file: None, client, visits: false, top: false, elsewhere: None, hops: 0, asker: None, granted: None, mover: None, conn: Conn::None, ip: None, to: None, reused: false, untouched: true, sent: None, recv_deadline: None, shaking: None, start: kingy::ticks(), timing: Timing::default() };
        job.take_idle();
        job
    }

    // 同じつなぎ先の空いている接続があれば使う
    fn take_idle(&mut self) {
        let to = target(&self.at);
        let idle = &mut pool().idle;
        if let Some(at) = idle.iter().position(|(_, kept, ip)| Some(kept) == to.as_ref() && allowed(self.client.as_ref(), (kept.0, &kept.1, kept.2), *ip)) {
            let (conn, to, ip) = idle.remove(at);
            self.loader.reuse(to.0, &to.1, to.2);
            (self.conn, self.ip, self.to, self.reused) = (conn, Some(ip), Some(to), true);
        }
    }

    // 応答した相手の場所（data: なら None）
    fn space(&self) -> Option<Space> {
        self.ip.map(Space::of)
    }

    // 応答の見せ方
    fn tainting(&self) -> Tainting {
        match &self.guard {
            _ if self.stopped => Tainting::Redirect,
            Some(guard) => guard.borrow().tainting,
            None => Tainting::Basic,
        }
    }

    // 許しを求める通信を進める。許されたら Some(Ok)
    fn ask(&mut self, wait: bool, buf: &mut [u8]) -> Option<Result<(), String>> {
        let Some((asking, _)) = self.preflight.as_mut() else { return Some(Ok(())) };
        let result = asking.advance(wait, buf, &mut |_| {})?;
        let (asking, names) = self.preflight.take()?;
        let response = asking.loader.response().cloned();
        if let (Err(message), _) = asking.finish(result) {
            return Some(Err(message));
        }
        let method = self.loader.request_mut().method.clone();
        let allowed = response.is_some_and(|response| self.guard.as_ref().is_some_and(|guard| guard.borrow().preflight_ok(&response, &method, &names)));
        if !allowed {
            return Some(Err(FAILED.into()));
        }
        if self.untouched && self.to.is_none() {
            self.take_idle();
        }
        Some(Ok(()))
    }

    // リダイレクトされた。次の行き先を確かめて、リクエストを直す
    fn redirected(&mut self) -> Result<(), String> {
        let space = self.space();
        self.hops += 1;
        if self.top && self.hand_over(space)? {
            return Ok(());
        }
        let request = self.loader.request_mut();
        if let Some(guard) = &self.guard {
            let mut guard = guard.borrow_mut();
            match guard.redirect {
                Redirect::Error => return Err(FAILED.into()),
                Redirect::Manual => {
                    self.head = Some((self.at.clone(), false, false));
                    self.stopped = true;
                    return Ok(());
                }
                Redirect::Follow => {}
            }
            guard.admit(request)?;
            self.scope.set(guard.cookies(request));
            self.preflight = ask(&guard, request);
        } else {
            hsts::upgrade(&mut request.url);
            self.scope.set(guard::own_cookies(&request.url).filter(|_| self.asker.as_ref().is_none_or(|asker| guard::may_store(asker, &request.url))));
        }
        if let Some(space) = space.filter(|_| self.visits) {
            self.client = Some(guard::moved(self.client.take(), &self.at, space));
            self.mover = Some(self.at.as_str().into());
            self.granted = self.granted.filter(|_| self.granted == self.ip); // 許した機器から離れたら、聞き直す
        }
        self.at = request.url.clone();
        cookie::apply(request, self.scope.get());
        Ok(())
    }

    // 別のサイトへ転送されたら、続きを elsewhere に入れる
    fn hand_over(&mut self, space: Option<Space>) -> Result<bool, String> {
        let request = self.loader.request_mut();
        let mut url = request.url.clone();
        let allowed = self.guard.as_ref().is_none_or(|guard| guard.borrow().forwards(&url));
        hsts::upgrade(&mut url);
        if files::stays(&url) {
            return Ok(false);
        }
        if !allowed {
            return Err("net::ERR_BLOCKED_BY_CSP".into());
        }
        let body = (request.method == "POST").then(|| String::from_utf8_lossy(&request.body).into_owned());
        let limit = match space {
            Some(space) => Some(guard::moved(self.client.take(), &self.at, space)),
            None => self.client.take(),
        };
        let to = Visiting { body, ..Visiting::again(url, limit) };
        let last = self.at.clone();
        self.elsewhere = Some(Box::new(match &self.guard {
            Some(guard) => guard.borrow().onward(last, self.hops, to),
            None => Visiting { onward: Some(Onward::new(last, self.hops, None)), ..to },
        }));
        Ok(true)
    }

    // 進められるだけ進める。wait なら届くのを待って最後まで。読み終えたら結果を返す
    fn advance(&mut self, wait: bool, buf: &mut [u8], progress: &mut dyn FnMut(&str)) -> Option<Result<(), String>> {
        loop {
            if let Err(message) = self.ask(wait, buf)? {
                return Some(Err(message));
            }
            match self.run(wait, buf, progress)? {
                Ok(true) => {}
                result => return Some(result.map(|_| ())),
            }
            if let Err(message) = self.redirected() {
                return Some(Err(message));
            }
            if self.stopped || self.elsewhere.is_some() {
                return Some(Ok(()));
            }
        }
    }

    // リダイレクトされるか、読み終えるまで進める。リダイレクトなら true
    fn run(&mut self, wait: bool, buf: &mut [u8], progress: &mut dyn FnMut(&str)) -> Option<Result<bool, String>> {
        let Job { loader, bytes, limited, preview, body, head, hold, stream, guard, scope, at, file, client, granted, conn, ip, to, reused, untouched, sent, recv_deadline, shaking, timing, .. } = self;
        let (paused, overflow, redirected, refused, grown) = (Cell::new(false), Cell::new(false), Cell::new(false), Cell::new(false), Cell::new(0usize));
        let accepts = |response: &HttpResponse| {
            let ok = guard.as_ref().is_none_or(|guard| guard.borrow().accepts(response));
            refused.set(!ok);
            ok
        };
        // request は loader.max_body で制限済み。ページの上限で途中までにしない
        let keep = file.is_some() || *stream || preview.is_some();
        let mut sink = |event: Event| match event {
            Event::Head(head_event) => {
                if let Some(response) = head_event.response {
                    hsts::store(head_event.url, &response.headers);
                    if let Some(scope) = scope.get() {
                        cookie::store(head_event.url, response, scope);
                    }
                }
                if !head_event.response.is_none_or(accepts) {
                    return;
                }
                let html = head_event.content_type.is_none_or(|kind| kind.essence.contains("html"));
                *head = Some((head_event.url.clone(), html, head_event.text));
                let response = head_event.response.filter(|response| response.status < 400);
                if *hold && response.is_some_and(|response| !head_event.text || attachment(response)) {
                    *file = Some((file_name(head_event.url, response), response.and_then(content_length)));
                    paused.set(true);
                }
            }
            Event::Text(_) | Event::Bytes(_) if refused.get() => {}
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
            Event::Redirect { response, .. } => {
                hsts::store(at, &response.headers);
                if let Some(scope) = scope.get() {
                    cookie::store(at, response, scope);
                }
                redirected.set(accepts(response));
            }
        };
        loop {
            if overflow.get() {
                return Some(Err("file too large".into()));
            }
            if refused.get() {
                return Some(Err(FAILED.into()));
            }
            if paused.get() {
                return Some(Ok(false));
            }
            if let Conn::Opening(_) = conn {
                match conn.connect(wait, (client.as_ref(), *granted), ip, timing) {
                    Ok(true) => *shaking = matches!(conn, Conn::Tls(_)).then(kingy::ticks),
                    Ok(false) => return None,
                    Err(message) => return Some(Err(message)),
                }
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
                    (*ip, *shaking) = (None, None);
                    match Conn::open(host, port, tls, timing) {
                        Ok(opened) => *conn = opened,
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
                        if redirected.get() {
                            return Some(Ok(true));
                        }
                        if *stream && grown.get() >= STREAM_CHUNK {
                            return None; // 届いた分を先に渡す
                        }
                    }
                    None => {
                        if *limited {
                            let now = kingy::ticks();
                            let deadline = *recv_deadline.get_or_insert_with(|| now + TEXT_RECV_TIMEOUT_SECS * kingy::ticks_per_second());
                            if now >= deadline {
                                return Some(Err("receive timeout".into()));
                            }
                        }
                        return None;
                    }
                },
                Step::Done => return Some(Ok(false)),
                Step::Failed(LoadError::TooLarge) if preview.is_some() => {
                    *preview = Some(true);
                    return Some(Ok(false));
                }
                Step::Failed(error) => return Some(Err(format!("{error:?}"))),
            }
        }
    }

    // 読み終えた。接続を使い回せるなら、空いている接続に戻す
    fn finish(mut self, result: Result<(), String>) -> (Result<Loaded, String>, Timing) {
        let conn = core::mem::replace(&mut self.conn, Conn::None);
        match (self.to.take(), self.ip) {
            (Some(to), Some(ip)) if self.untouched || (result.is_ok() && self.loader.reusable()) => pool().idle.push((conn, to, ip)),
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

pub fn page_request(method: &str, url: Url) -> Request {
    let mut request = Request::new(method, url);
    request.headers.set("Accept", ACCEPT_PAGE);
    request.headers.set("Accept-Language", accept_language());
    if crate::guard::trustworthy(&request.url) {
        for (name, value) in [("Sec-Fetch-Dest", "document"), ("Sec-Fetch-Mode", "navigate"), ("Sec-Fetch-Site", "none")] {
            request.headers.set(name, value.as_bytes());
        }
    }
    request
}

// url を取ってくる。リダイレクトはたどる。progress には、つなぐ相手を渡す。ファイルならエラー
pub fn fetch(mut url: Url, progress: impl FnMut(&str)) -> Result<Response, String> {
    hsts::upgrade(&mut url);
    if url.scheme() == "file" {
        return local(&url);
    }
    match load(Job::new(page_request("GET", url), false, None), false, progress)? {
        Opened::Page(response) => Ok(response),
        Opened::File(_) | Opened::Pdf(..) | Opened::Blocked(_) | Opened::Elsewhere(_) => Err("cannot show this kind of file".into()),
    }
}

pub struct HttpResult {
    pub url: Url,
    pub response: HttpResponse,
    pub body: Vec<u8>,
    pub truncated: bool,
}

// from は、頼んだ文書
pub fn request(mut request: Request, max_body: usize, from: Client) -> Result<HttpResult, String> {
    hsts::upgrade(&mut request.url);
    let scope = guard::own_cookies(&request.url).filter(|_| guard::may_store(&from, &request.url));
    let mut job = Job::build(request, true, scope, Some(from.clone()));
    (job.visits, job.asker) = (true, Some(from));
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

// ページを取ってくる。ファイルなら、ヘッダまでで止める
pub fn visit(to: Visiting, progress: impl FnMut(&str)) -> Result<Opened, String> {
    match visit_job(to)? {
        Ok(job) => load(job, true, progress),
        Err(opened) => Ok(opened),
    }
}

// ページを取る通信。file: なら、開いたものを Err で返す
fn visit_job(mut to: Visiting) -> Result<Result<Job, Opened>, String> {
    if to.from.is_none() {
        hsts::upgrade(&mut to.url); // ページが頼んだものは Guard::admit で変える
    }
    let limit = to.limit();
    let mut request = page_request(if to.body.is_some() { "POST" } else { "GET" }, to.url);
    if let Some(body) = to.body {
        request.headers.append("Content-Type", b"application/x-www-form-urlencoded");
        request.body = body.into_bytes();
    }
    let mut guard = to.from.map(|from| Guard::page(from, to.form));
    if let Some(guard) = &mut guard {
        if let Some(onward) = &to.onward {
            guard.resume(onward, limit.clone());
        }
        guard.admit(&mut request)?;
    }
    if request.url.scheme() == "file" {
        pool().encoding = fetch::encoding::Encoding::Utf8;
        return open_local(&request.url).map(Err);
    }
    let mut job = match guard {
        Some(guard) => Job::new(request, false, Some(guard)),
        None => {
            let scope = guard::own_cookies(&request.url);
            Job::build(request, false, scope, limit)
        }
    };
    (job.visits, job.top) = (true, true);
    if let Some(Onward { last, count, .. }) = to.onward {
        (job.hops, job.mover) = (count, Some(last.as_str().into()));
        job.loader.max_redirects = job.loader.max_redirects.saturating_sub(count);
    }
    Ok(Ok(job))
}

fn load(mut job: Job, hold: bool, mut progress: impl FnMut(&str)) -> Result<Opened, String> {
    job.hold = hold;
    let result = job.advance(true, &mut vec![0u8; 64 * 1024], &mut progress).unwrap_or(Err("stopped".into()));
    opened(job, result)
}

fn opened(mut job: Job, result: Result<(), String>) -> Result<Opened, String> {
    if let Some(to) = job.elsewhere.take() {
        return Ok(Opened::Elsewhere(to));
    }
    if let (Ok(()), true, Some((name, size))) = (&result, job.hold, job.file.clone()) {
        return Ok(Opened::File(Download { job, name, size }));
    }
    if job.visits && result.as_ref().is_err_and(|message| message == BLOCKED) {
        return Ok(Opened::Blocked(Blocked { job }));
    }
    if let Some(encoding) = job.loader.encoding() {
        pool().encoding = encoding;
    }
    let headers = job.loader.response().map(header_list).unwrap_or_default();
    let space = job.space().unwrap_or_default();
    let limit = job.client.clone();
    text_response(job.finish(result).0?).map(|response| Opened::Page(Response { headers, space, limit, ..response }))
}

// visit を、待たずに少しずつ進める。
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
    pub fn start(to: Visiting) -> Visit {
        forget_ahead();
        forget_early();
        let (job, done) = match visit_job(to) {
            Ok(Ok(mut job)) => {
                job.hold = true;
                (Some(job), None)
            }
            Ok(Err(opened)) => (None, Some(Ok(opened))),
            Err(message) => (None, Some(Err(message))),
        };
        Visit::of(job, done)
    }

    fn of(job: Option<Job>, done: Option<Result<Opened, String>>) -> Visit {
        Visit { job, ahead: None, early: None, scanned: 0, done, buf: vec![0u8; 64 * 1024] }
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
                        self.ahead = Some(Ahead::new(url.clone(), &job.loader.response().map(header_list).unwrap_or_default(), job.space().unwrap_or_default()));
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
    csp: Policies,
    space: Space, // ページを取ってきた相手の場所
    storage: Storage, // 利用者がサイトに決めた、cookie の範囲
    scripting: bool, // スクリプトを動かすページ
    policy: String, // <meta name=referrer> の値
    batch: Batch,
    urls: Vec<String>, // start_sheet に渡した番号の Sheet::key
    queue: VecDeque<(usize, Sheet)>, // まだ始めていないもの（同時に MAX_IMAGES まで）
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
    fn new(base: Url, headers: &[(String, String)], space: Space) -> Ahead {
        let mut batch = Batch::new(Initiator::default());
        batch.ahead = true;
        let csp = policies(headers, &base);
        let site = sites::of(base.as_str());
        let scripting = site.scripts && !csp.sandbox().blocks(Sandbox::SCRIPTS);
        let mut ahead = Ahead { base, csp, space, scripting, storage: site.storage, policy: String::new(), batch, urls: Vec::new(), queue: VecDeque::new(), got: Vec::new(), streams: Streams::new(), early: Vec::new() };
        ahead.settle();
        ahead
    }

    // 要求元を、分かっている決まりに合わせる
    fn settle(&mut self) {
        let context = Context { sandbox: self.csp.sandbox(), csp: Rc::new(self.csp.clone()), space: self.space, storage: self.storage, ..Context::default() };
        self.batch.from = Initiator::new(context.client(self.base.as_str()), &self.policy);
    }

    // HTML の一部から、<meta> と <link rel=stylesheet> を拾って読み始める
    fn scan(&mut self, html: &[u8]) {
        each_tag(html, b"meta", |attrs| {
            let content = attr(attrs, "content").unwrap_or("");
            if attr(attrs, "name").is_some_and(|name| name.eq_ignore_ascii_case("referrer")) && !content.trim().is_empty() {
                self.policy = String::from(content);
            }
            if attr(attrs, "http-equiv").is_some_and(|name| name.eq_ignore_ascii_case("content-security-policy")) {
                self.csp.add(content, self.base.as_str(), true);
            }
            true
        });
        self.settle();
        each_tag(html, b"link", |attrs| {
            let rel = attr(attrs, "rel").unwrap_or("").to_ascii_lowercase();
            let words = || rel.split_ascii_whitespace();
            let href = attr(attrs, "href").unwrap_or("").trim();
            if words().any(|word| word == "stylesheet") && !words().any(|word| word == "alternate") && !href.is_empty()
                && let Some(url) = join(&self.base, href).filter(|url| matches!(url.scheme(), "http" | "https"))
            {
                let sheet = Sheet::link(url, String::from(attr(attrs, "nonce").unwrap_or("")), attr(attrs, "crossorigin"), attr(attrs, "integrity"));
                let asked = sheet.key();
                if !self.urls.contains(&asked) {
                    self.queue.push_back((self.urls.len(), sheet));
                    self.urls.push(asked);
                }
            }
            self.urls.len() < AHEAD_SHEETS
        });
        // ふつうのスクリプト（モジュールでなく、CORS でないもの）と、すぐ出る画像
        if self.scripting {
            let mut scripts = 0;
            each_tag(html, b"script", |attrs| {
                let kind = attr(attrs, "type").unwrap_or("").trim().to_ascii_lowercase();
                let classic = kind.is_empty() || kind.ends_with("javascript") || kind == "text/ecmascript";
                if classic && attr(attrs, "nomodule").is_none() && attr(attrs, "crossorigin").is_none()
                    && let Some(src) = attr(attrs, "src")
                {
                    scripts += usize::from(self.early(src, "script", attrs));
                }
                scripts < EARLY_SCRIPTS
            });
        }
        let mut images = 0;
        each_tag(html, b"img", |attrs| {
            let lazy = attr(attrs, "loading").is_some_and(|loading| loading.eq_ignore_ascii_case("lazy"));
            if !lazy && attr(attrs, "srcset").is_none() && attr(attrs, "crossorigin").is_none()
                && let Some(src) = attr(attrs, "src")
            {
                images += usize::from(self.early(src, "image", attrs));
            }
            images < EARLY_IMAGES
        });
    }

    // ページの JS が頼むのと同じ形で、先読みを始める。始めたら true
    fn early(&mut self, src: &str, dest: &'static str, attrs: &[(String, String)]) -> bool {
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
        let mut guard = Guard::new(self.batch.from.clone(), dest, "no-cors", Credentials::Include);
        if dest == "script" {
            guard.set_script(attr(attrs, "nonce").unwrap_or(""), attr(attrs, "integrity").unwrap_or(""));
        }
        let id = EARLY_ID + self.early.len() as u32;
        self.streams.prefetch(id, request, guard, dest == "image");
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
            && let Some((id, sheet)) = self.queue.pop_front()
        {
            self.batch.start_sheet(id, &sheet);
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
    Ok(Response { url, headers: Vec::new(), body, html, space: Space::default(), limit: None })
}

// CSS などをいくつかずつ並行して読み、指定順に返す
pub fn fetch_texts(from: Initiator, mut sheets: impl Iterator<Item = Option<Sheet>>) -> impl Iterator<Item = Option<String>> {
    let mut batch = Batch::new(from);
    let mut ready = Vec::new().into_iter();
    core::iter::from_fn(move || {
        if let Some(text) = ready.next() {
            return Some(text);
        }
        let mut group = Vec::new();
        for sheet in sheets.by_ref().take(MAX_IMAGES) {
            if let Some(sheet) = sheet {
                batch.start_sheet(group.len(), &sheet);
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
    jobs: Vec<Reading>,
    pub from: Initiator,
    shared: Vec<Joined>, // JS が取っているもの
    ready: Vec<Fetched>, // file: の URL は、読んだらすぐここに入れる
    buf: Vec<u8>,
}

struct Reading {
    id: usize,
    job: Job,
    sheet: Option<Sheet>, // スタイルシートを取っている
}

struct Joined {
    id: usize,
    request: Request,
    guard: Guard,
    picture: Rc<Picture>,
    start: u64,
}

// 読み終えたもの。id は start に渡した番号
pub struct Fetched {
    pub id: usize,
    pub body: Result<Vec<u8>, String>,
    pub timing: Timing,
}

impl Batch {
    pub fn new(from: Initiator) -> Batch {
        Batch { ahead: false, from, jobs: Vec::new(), shared: Vec::new(), ready: Vec::new(), buf: Vec::new() }
    }

    // 読んでいる途中の数
    pub fn len(&self) -> usize {
        self.jobs.len() + self.shared.len() + self.ready.len()
    }

    // start に渡した id の読み込みをやめる
    pub fn cancel(&mut self, id: usize) {
        self.jobs.retain(|reading| reading.id != id);
        self.shared.retain(|joined| joined.id != id);
        self.ready.retain(|fetched| fetched.id != id);
    }

    fn refuse(&mut self, id: usize, message: String) {
        self.ready.push(Fetched { id, body: Err(message), timing: Timing::default() });
    }

    // 画像かフォントを取る。dest は何に使うか（Fetch の destination）
    pub fn start(&mut self, id: usize, url: Url, dest: &'static str) {
        // 手元のファイルのフォントは描くだけで、中身を JS に渡さないので、手元の文書なら使える
        let cors = dest == "font" && !(url.scheme() == "file" && self.from.client.is_file());
        let (mode, credentials) = if cors { ("cors", Credentials::SameOrigin) } else { ("no-cors", Credentials::Include) };
        let mut guard = Guard::new(self.from.clone(), dest, mode, credentials);
        let mut request = Request::get(url);
        if let Err(message) = guard.admit(&mut request) {
            return self.refuse(id, message);
        }
        let start = kingy::ticks();
        if request.url.scheme() == "file" {
            let body = local(&request.url).map(|response| response.body);
            let timing = Timing { all: kingy::ticks() - start, ..Timing::default() };
            self.ready.push(Fetched { id, body, timing });
            return;
        }
        if request.url.scheme() == "data" {
            let body = fetch::data_url::decode(&request.url).map(|data| data.body).ok_or_else(|| "data URL".into());
            self.ready.push(Fetched { id, body, timing: Timing::default() });
            return;
        }
        // 別のサイトのフォントは、JS も CORS で取ったものだけを使う
        if let Some(picture) = Picture::find(request.url.as_str()).filter(|picture| !guard.cors() || picture.reader.as_deref() == Some(guard.origin())) {
            picture.wanted.set(true);
            self.shared.push(Joined { id, request, guard, picture, start });
            return;
        }
        self.request(id, request, guard);
    }

    fn request(&mut self, id: usize, mut request: Request, guard: Guard) {
        request.headers.set("Accept-Language", accept_language());
        self.jobs.push(Reading { id, job: Job::new(request, true, Some(guard)), sheet: None });
    }

    // スタイルシートを取る。UTF-8 の文字にして返す
    pub fn start_sheet(&mut self, id: usize, sheet: &Sheet) {
        let mut guard = Guard::sheet(self.from.clone(), sheet);
        let mut request = Request::get(sheet.url.clone());
        if let Err(message) = guard.admit(&mut request) {
            return self.refuse(id, message);
        }
        let start = kingy::ticks();
        if request.url.scheme() == "file" {
            let body = local(&request.url).map(|response| response.body).and_then(|body| verified(sheet, guard.tainting, body));
            let timing = Timing { all: kingy::ticks() - start, ..Timing::default() };
            self.ready.push(Fetched { id, body, timing });
            return;
        }
        if let Some(body) = js_sheet(sheet, guard.origin()) {
            self.ready.push(Fetched { id, body, timing: Timing::default() });
            return;
        }
        let key = sheet.key();
        if let Some(at) = pool().ahead.iter().position(|(asked, _)| *asked == key) {
            let (_, body) = pool().ahead.remove(at);
            self.ready.push(Fetched { id, body, timing: Timing::default() });
            return;
        }
        request.headers.set("Accept-Language", accept_language());
        request.headers.set("Accept", ACCEPT_CSS);
        let mut job = Job::new(request, true, Some(guard));
        job.limited = true;
        self.jobs.push(Reading { id, job, sheet: Some(sheet.clone()) });
    }

    // 待たずに進めて、読み終えたものを返す。送るときは待つ
    pub fn poll(&mut self) -> Vec<Fetched> {
        if self.buf.is_empty() {
            self.buf = vec![0u8; 64 * 1024];
        }
        let mut done = Vec::new();
        done.extend(self.ready.drain(..));
        let mut i = 0;
        while i < self.shared.len() {
            if let Progress::Loading = *self.shared[i].picture.progress.borrow() {
                i += 1;
                continue;
            }
            let Joined { id, request, guard, picture, start } = self.shared.remove(i);
            let timing = Timing { all: kingy::ticks() - start, ..Timing::default() };
            match &*picture.progress.borrow() {
                Progress::Done => done.push(Fetched { id, body: Ok(picture.take()), timing }),
                Progress::Failed(message) => done.push(Fetched { id, body: Err(message.clone()), timing }),
                _ => self.request(id, request, guard), // JS がやめたので、自分で取る
            }
        }
        let mut i = 0;
        while i < self.jobs.len() {
            let Some(result) = self.jobs[i].job.advance(false, &mut self.buf, &mut |_| {}) else {
                i += 1;
                continue;
            };
            let Reading { id, job, sheet } = self.jobs.remove(i);
            let tainting = job.tainting();
            let head = job.loader.response().filter(|_| sheet.is_some()).map(|response| (response.status, String::from(response.reason()), header_list(response), response.content_type()));
            let owner = job.guard.as_ref().map_or(String::new(), |guard| guard.borrow().origin().into());
            let (loaded, timing) = job.finish(result);
            let body = loaded.and_then(|(_, body, _, _, status)| match (sheet, head) {
                (Some(sheet), Some((status, reason, headers, kind))) => {
                    let mime = headers.iter().find(|(name, _)| name == "content-type").map_or("", |(_, value)| value.as_str());
                    let nosniff = security::nosniff(&headers);
                    if status >= 400 || (nosniff || tainting == Tainting::Opaque) && !web::net::sheet_type_ok(mime, nosniff) {
                        return Err(format!("HTTP {status}"));
                    }
                    let body = verified(&sheet, tainting, body)?;
                    if sheet.cors.is_none() {
                        KeptSheet { js: false, ahead: self.ahead, owner, tainting, url: sent(sheet.url.as_str()), status, reason, headers, body: body.clone() }.keep();
                    }
                    Ok(decode(body, kind.as_ref()))
                }
                _ if status >= 400 => Err(format!("HTTP {status}")),
                _ => Ok(body),
            });
            done.push(Fetched { id, body, timing });
        }
        done
    }
}

// integrity の指定に合う中身か
fn verified(sheet: &Sheet, tainting: Tainting, body: Vec<u8>) -> Result<Vec<u8>, String> {
    let known = tainting != Tainting::Opaque || !security::has_integrity(&sheet.integrity);
    if known && security::integrity_ok(&sheet.integrity, core::iter::once(body.as_slice())) { Ok(body) } else { Err("integrity".into()) }
}

// スタイルシートを UTF-8 にする
fn decode(body: Vec<u8>, kind: Option<&fetch::http::ContentType>) -> Vec<u8> {
    let mut decoder = fetch::encoding::TextDecoder::new(kind.and_then(|kind| kind.charset.as_deref()).map(str::as_bytes), false);
    decoder.set_fallback(pool().encoding);
    let mut text = Vec::with_capacity(body.len());
    decoder.feed(&body, &mut |part| text.extend_from_slice(part.as_bytes()));
    decoder.finish(&mut |part| text.extend_from_slice(part.as_bytes()));
    text
}

// 読んだスタイルシート。描く側と JS の <link> の両方が使うので、先に取った側が、もう一方のために置いておく
struct KeptSheet {
    js: bool, // JS が取った
    owner: String, // 取った文書の出どころ
    tainting: Tainting,
    ahead: bool, // 文書を出す前に取った（出すまでは forget_sheets で捨てない）
    url: String,
    status: u16,
    reason: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

// JS が取り終えたスタイルシートの中身（UTF-8 のときだけ。描く側が使う）。owner は使う文書の出どころ
pub fn js_sheet(sheet: &Sheet, owner: &str) -> Option<Result<Vec<u8>, String>> {
    if sheet.cors.is_some() {
        return None;
    }
    let kept = KeptSheet::take(true, sheet.url.as_str(), owner)?;
    if kept.utf8() {
        return Some(verified(sheet, kept.tainting, kept.body));
    }
    kept.keep();
    None
}

// 覚えておくスタイルシートの量
const MAX_SHEETS: usize = 8 << 20;

impl KeptSheet {
    fn keep(self) {
        let sheets = &mut pool().sheets;
        sheets.retain(|old| old.js != self.js || old.url != self.url || old.owner != self.owner);
        sheets.push(self);
        let mut total: usize = sheets.iter().map(|sheet| sheet.body.len()).sum();
        while total > MAX_SHEETS {
            total -= sheets.remove(0).body.len();
        }
    }

    fn take(js: bool, url: &str, owner: &str) -> Option<KeptSheet> {
        let (sheets, url) = (&mut pool().sheets, sent(url));
        let at = sheets.iter().position(|sheet| sheet.js == js && sent(&sheet.url) == url && sheet.owner == owner)?;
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
pub(crate) fn header_list(response: &HttpResponse) -> Vec<(String, String)> {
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
    reader: Option<String>, // CORS で取ったときの、要求元の出どころ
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

// 取りに行く URL（HSTS で変わった後のもの）。断片は外す。取っている間に HSTS を覚えることもあるので、保存した URL も比べるときに通す
fn sent(url: &str) -> String {
    match Url::parse(url, None) {
        Ok(mut url) if url.scheme() == "http" => {
            hsts::upgrade(&mut url);
            bare(url.as_str()).into()
        }
        _ => bare(url).into(),
    }
}

impl Picture {
    fn find(url: &str) -> Option<Rc<Picture>> {
        let url = sent(url);
        pool().pictures.iter().find(|picture| sent(&picture.url) == url).cloned()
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
    fn new(request: &Request, guard: &Guard) -> Option<Feed> {
        let image = request.method == "GET" && (request.headers.get_str("Accept").is_some_and(|accept| accept.starts_with("image/")) || guard.key().0 == "font");
        if !image {
            return None;
        }
        if let Some(old) = Picture::find(request.url.as_str()) {
            if !matches!(*old.progress.borrow(), Progress::Failed(_)) {
                return None;
            }
            pool().pictures.retain(|kept| !Rc::ptr_eq(kept, &old));
        }
        let picture = Rc::new(Picture { url: bare(request.url.as_str()).into(), reader: guard.cors().then(|| guard.origin().into()), wanted: Cell::new(false), early: Cell::new(false), body: RefCell::default(), progress: RefCell::new(Progress::Loading) });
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
    Head { status: u16, text: String, headers: Vec<(String, String)>, url: String, tainting: Tainting, space: Option<Space> },
    Data(Vec<u8>),
    Done(Option<String>),
}

struct Streaming {
    id: u32,
    job: Job,
    head: bool, // Head を渡した
    feed: Option<Feed>,
    sheet: Option<KeptSheet>,
}

struct Waiting {
    id: u32,
    low: bool, // ほかの通信のあとでよい
    request: Request,
    guard: Guard,
    follow: bool, // リダイレクトを追う。追わないなら 3xx をそのまま渡す（fetch() と XMLHttpRequest。追うのはエンジン）
    feed: Option<Feed>,
}

// URL・何に使うか・mode・cookie を送るか
type KeptKey = (String, &'static str, &'static str, bool);

// 先読み（link rel=preload）の結果。同じものを取る次の通信に渡す
struct Kept {
    id: u32,
    key: KeptKey,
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

    // 始める。low は急がない。keep なら、結果を次の同じ通信のために覚えておく
    pub fn start(&mut self, id: u32, mut request: Request, mut guard: Guard, low: bool, keep: bool) {
        if let Err(message) = guard.admit(&mut request) {
            self.ready.push((id, Delivery::Done(Some(message))));
            return;
        }
        let tainting = guard.tainting;
        let follow = guard.follows();
        if request.url.scheme() == "file" {
            let url = String::from(request.url.as_str());
            match local(&request.url) {
                Ok(response) => {
                    let kind = local_type(request.url.path());
                    let headers = vec![(String::from("content-type"), String::from(kind)), (String::from("content-length"), format!("{}", response.body.len()))];
                    self.ready.push((id, Delivery::Head { status: 200, text: String::from("OK"), headers, url, tainting, space: None }));
                    for part in response.body.chunks(STREAM_CHUNK) {
                        self.ready.push((id, Delivery::Data(part.to_vec())));
                    }
                    self.ready.push((id, Delivery::Done(None)));
                }
                Err(_) => {
                    self.ready.push((id, Delivery::Head { status: 404, text: String::from("Not Found"), headers: Vec::new(), url, tainting, space: None }));
                    self.ready.push((id, Delivery::Done(None)));
                }
            }
            return;
        }
        let (dest, mode) = guard.key();
        let key: KeptKey = (String::from(bare(request.url.as_str())), dest, mode, guard.cookies(&request).is_some());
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
        let feed = Feed::new(&request, &guard);
        self.waiting.push_back(Waiting { id, low, request, guard, follow, feed });
    }

    // 文書の中のスクリプトや画像を、ページが頼む前に読み始める。ページが同じものを頼んだら、その結果を渡す
    pub fn prefetch(&mut self, id: u32, request: Request, guard: Guard, low: bool) {
        self.silent.push(id);
        self.start(id, request, guard, low, true);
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

    // 次に poll が要るまでの時間（ms）
    pub fn rest(&self) -> f64 {
        match self.busy() {
            _ if !self.ready.is_empty() => 0.0,
            true => REST_MS,
            false => f64::INFINITY,
        }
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

    // 待たずに進めて、届いたものを返す（送るときは待つ）
    pub fn poll(&mut self) -> Vec<(u32, Delivery)> {
        while self.jobs.len() < MAX_STREAMS - pool().held {
            let free = |request: &Request| {
                let to = target(&request.url);
                to.is_none() || self.jobs.iter().filter(|s| target(&s.job.at) == to).count() < MAX_PER_HOST
            };
            // 描く側が待っている画像が先
            let wanted = |w: &Waiting| w.feed.as_ref().is_some_and(|feed| feed.0.wanted.get());
            let at = self.waiting.iter().position(|w| wanted(w) && free(&w.request))
                .or_else(|| self.waiting.iter().position(|w| !w.low && free(&w.request)))
                .or_else(|| self.waiting.iter().position(|w| w.low && free(&w.request)));
            let Some(Waiting { id, request, guard, follow, feed, .. }) = at.and_then(|at| self.waiting.remove(at)) else { break };
            let style = request.method == "GET" && guard.key() == ("style", "no-cors");
            if style && let Some(sheet) = KeptSheet::take(false, request.url.as_str(), guard.origin()) {
                let url = String::from(request.url.as_str());
                self.ready.push((id, Delivery::Head { status: sheet.status, text: sheet.reason, headers: sheet.headers, url, tainting: sheet.tainting, space: None }));
                self.ready.push((id, Delivery::Data(sheet.body)));
                self.ready.push((id, Delivery::Done(None)));
                continue;
            }
            let sheet = style.then(|| KeptSheet { js: true, ahead: false, owner: guard.origin().into(), tainting: guard.tainting, url: bare(request.url.as_str()).into(), status: 0, reason: String::new(), headers: Vec::new(), body: Vec::new() });
            let mut job = Job::new(request, true, Some(guard));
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
                    sheet.tainting = s.job.tainting();
                }
                out.push((s.id, Delivery::Head { status, text, headers, url, tainting: s.job.tainting(), space: s.job.space() }));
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
