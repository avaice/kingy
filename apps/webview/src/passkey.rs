// 近くのスマートフォンのパスキーを使う。手順は crates/hybrid が受け持ち、ここは BLE の広告を受け取って中継サーバーにつなぐ
//   QR コードと進み具合は、アプリが <k-webview> の属性から読んで見せる。同時に使うのは、タスクの中で 1 つだけ。待たずに少しずつ進める
use crate::api::Static;
use crate::live::now_ms;
use crate::net::Slot;
use crate::socket::{Conn, Trouble};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use hybrid::ctap;
use hybrid::{Exchange, Progress, Session, Tunnel};
use web::credentials::{Answer, Refusal, Request, Verification};

const SCAN_MS: f64 = 200.0; // 広告をたずねる間隔
const WIRE_MS: f64 = 50.0; // つないでいる間に、届いたか調べる間隔
const OPEN_MS: f64 = 30_000.0; // つなぎ始めてから、スマートフォンに頼めるまでを待つ時間
const CHUNK: usize = 16 << 10; // 1 回に受け取る最大
const STEP_MS: f64 = 8.0; // 1 回の poll で受け取る時間（ページを止めないため）
const PORT: u16 = 443;

// アプリに見せるもの。phase は docs/web-app-ui.html の passkey
#[derive(Clone, PartialEq, Default)]
pub struct Shown {
    pub phase: &'static str,
    pub site: String,
    pub code: String, // QR コード。1 行に 1 段ずつの、1（黒）と 0
    pub id: u64,      // 要求の番号。ほかのタスクのものとも重ならない
    pub acted: u64,   // 頼まれる前に、利用者が最後にページを操作した時刻（kingy::ticks）。なければ 0
}

enum Stage {
    Scanning { session: Session, request: ctap::Request },
    Connecting { link: Link, secured: bool },
    Talking(Link),
    Failed, // アプリが閉じるのを待っている
}

// 中継サーバーとの接続
struct Link {
    host: String,
    conn: Conn,
    exchange: Exchange,
    since: f64,
    _slot: Slot,
}

struct Asking {
    owner: usize,
    id: u32,
    stage: Stage,
    shown: Shown,
    next: f64, // 次に進める時刻
}

#[derive(Default)]
struct Passkeys {
    asking: Option<Asking>,
    done: Vec<(usize, u32, Result<Answer, Refusal>)>, // まだページに渡していない答え
    acted: u64,
}

static PASSKEYS: Static<Option<Passkeys>> = Static(UnsafeCell::new(None));

fn passkeys() -> &'static mut Passkeys {
    PASSKEYS.get().get_or_insert_default()
}

fn code(session: &Session) -> Option<String> {
    let (size, cells) = hybrid::qr::encode(&session.url(kingy::time()))?;
    let rows: Vec<String> = cells.chunks(size).map(|row| row.iter().map(|&black| if black { '1' } else { '0' }).collect()).collect();
    Some(rows.join("\n"))
}

// owner のページが頼んだ。ほかで使っていれば断る
pub fn start(owner: usize, id: u32, request: Request) {
    let passkeys = passkeys();
    let session = Session::new(&mut tls::random::fill, request.create.is_some());
    let Some(code) = code(&session).filter(|_| passkeys.asking.is_none()) else {
        passkeys.done.push((owner, id, Err(Refusal::Declined)));
        return;
    };
    let mut number = [0; 8];
    tls::random::fill(&mut number);
    let shown = Shown { phase: "scan", site: request.rp_id.clone(), code, id: u64::from_le_bytes(number), acted: passkeys.acted };
    passkeys.asking = Some(Asking { owner, id, stage: Stage::Scanning { session, request: convert(request) }, shown, next: 0.0 });
}

fn convert(request: Request) -> ctap::Request {
    ctap::Request {
        rp_id: request.rp_id,
        client_data_hash: request.client_data_hash,
        credentials: request.credentials,
        verify: request.verification != Verification::Discouraged,
        must_verify: request.verification == Verification::Required,
        create: request.create.map(|create| ctap::Create {
            rp_name: create.rp_name,
            user: ctap::User { id: create.user_id, name: create.user_name, display_name: create.user_display_name },
            algorithms: create.algorithms.into_iter().map(i64::from).collect(),
            discoverable: create.discoverable,
        }),
    }
}

// ページがやめた
pub fn abort(owner: usize, id: u32) {
    let passkeys = passkeys();
    passkeys.asking.take_if(|asking| (asking.owner, asking.id) == (owner, id));
    passkeys.done.retain(|done| (done.0, done.1) != (owner, id));
}

// ページがなくなる
pub fn leave(owner: usize) {
    let passkeys = passkeys();
    passkeys.asking.take_if(|asking| asking.owner == owner);
    passkeys.done.retain(|done| done.0 != owner);
}

// 利用者がページを操作した
pub fn acted() {
    passkeys().acted = kingy::ticks();
}

// 利用者が id（Shown::id）の要求をやめた
pub fn cancel(id: u64) {
    let passkeys = passkeys();
    if let Some(asking) = passkeys.asking.take_if(|asking| asking.shown.id == id) {
        passkeys.done.push((asking.owner, asking.id, Err(Refusal::Declined)));
    }
}

pub fn shown() -> Shown {
    passkeys().asking.as_ref().map(|asking| asking.shown.clone()).unwrap_or_default()
}

// owner のページの分を少し進めて、終わったものを返す
pub fn poll(owner: usize) -> Vec<(u32, Result<Answer, Refusal>)> {
    let passkeys = passkeys();
    if let Some(asking) = passkeys.asking.as_mut().filter(|asking| asking.owner == owner && asking.next <= now_ms())
        && let Some(result) = asking.step()
    {
        passkeys.done.push((owner, asking.id, result));
        passkeys.asking = None;
    }
    passkeys.done.extract_if(.., |done| done.0 == owner).map(|(_, id, result)| (id, result)).collect()
}

// 次に poll が要るまでの時間（ms）
pub fn rest(owner: usize) -> f64 {
    let passkeys = passkeys();
    if passkeys.done.iter().any(|done| done.0 == owner) {
        return 0.0;
    }
    passkeys.asking.as_ref().filter(|asking| asking.owner == owner).map_or(f64::INFINITY, |asking| asking.next - now_ms())
}

impl Asking {
    fn step(&mut self) -> Option<Result<Answer, Refusal>> {
        let (stage, result) = match core::mem::replace(&mut self.stage, Stage::Failed) {
            Stage::Scanning { session, request } => (self.scan(session, request), None),
            Stage::Connecting { link, secured } => (link.connect(secured).unwrap_or(Stage::Failed), None),
            Stage::Talking(mut link) => match link.talk() {
                Ok(Progress::Done(result)) => (Stage::Failed, Some(result)),
                Ok(Progress::Asking) => {
                    self.shown.phase = "confirm";
                    (Stage::Talking(link), None)
                }
                Ok(Progress::Waiting) if self.shown.phase == "confirm" || now_ms() - link.since < OPEN_MS => (Stage::Talking(link), None),
                _ => (Stage::Failed, None),
            },
            Stage::Failed => (Stage::Failed, None),
        };
        match result {
            Some(Ok(answer)) => return Some(Ok(accept(answer))),
            Some(Err(ctap::Refusal::Excluded)) => return Some(Err(Refusal::Excluded)),
            Some(Err(ctap::Refusal::Unsupported)) => return Some(Err(Refusal::Unsupported)),
            Some(Err(ctap::Refusal::Declined)) => return Some(Err(Refusal::Declined)),
            Some(Err(ctap::Refusal::Broken)) | None => {}
        }
        self.stage = stage;
        let wait = match self.stage {
            Stage::Scanning { .. } => SCAN_MS,
            Stage::Connecting { .. } | Stage::Talking(_) => WIRE_MS,
            Stage::Failed => {
                self.shown.phase = "failed";
                f64::INFINITY
            }
        };
        self.next = now_ms() + wait;
        None
    }

    fn scan(&mut self, session: Session, request: ctap::Request) -> Stage {
        let mut adverts = [[0; kingy::ADVERT]; 16];
        let count = kingy::scan_passkeys(&mut adverts);
        self.shown.phase = if count.is_some() { "scan" } else { "unavailable" };
        let Some(tunnel) = adverts[..count.unwrap_or(0)].iter().find_map(|advert| session.open(advert)) else {
            return Stage::Scanning { session, request };
        };
        self.shown.phase = "connect";
        self.shown.code = String::new();
        Stage::Connecting { link: Link::new(session, tunnel, request), secured: false }
    }
}

fn accept(answer: ctap::Answer) -> Answer {
    match answer {
        ctap::Answer::Created { format, data, statement } => Answer::Created { format, authenticator_data: data, statement },
        ctap::Answer::Used { credential, data, signature, user } => Answer::Used { credential, authenticator_data: data, signature, user },
    }
}

impl Link {
    fn new(session: Session, tunnel: Tunnel, request: ctap::Request) -> Link {
        let exchange = Exchange::new(session, &tunnel, request, &mut tls::random::fill);
        Link { host: tunnel.host, conn: Conn::None, exchange, since: now_ms(), _slot: Slot::new() }
    }

    // つなぐのを進める。secured なら、TLS を始めてある
    fn connect(mut self, mut secured: bool) -> Result<Stage, Trouble> {
        if now_ms() - self.since >= OPEN_MS {
            return Ok(Stage::Failed);
        }
        if let Conn::None = self.conn {
            if let Some(conn) = Conn::open(&self.host, PORT)? {
                self.conn = conn;
            }
        } else if !secured {
            if self.conn.connected()? {
                self.conn.secure(&self.host, None)?;
                secured = true;
            }
        } else if self.conn.shake()? {
            return Ok(Stage::Talking(self));
        }
        Ok(Stage::Connecting { link: self, secured })
    }

    // 送れるだけ送って、届いたものを渡す
    fn talk(&mut self) -> Result<Progress, Trouble> {
        self.send()?;
        let mut progress = Progress::Waiting;
        let mut buf = vec![0; CHUNK];
        let start = now_ms();
        // 返事を送り終えるまで次を受け取らない（受け取らない相手への返事をため続けないように）
        while self.exchange.output.is_empty()
            && now_ms() - start < STEP_MS
            && let Some(n) = self.conn.read(&mut buf)? {
            if n == 0 {
                return Ok(Progress::Done(Err(ctap::Refusal::Broken)));
            }
            match self.exchange.receive(&buf[..n], &mut tls::random::fill) {
                Progress::Waiting => {}
                Progress::Asking => progress = Progress::Asking,
                done => {
                    let _ = self.send(); // 終わりの知らせ。相手が先に閉じていても、答えは使う
                    return Ok(done);
                }
            }
            self.send()?;
        }
        Ok(progress)
    }

    fn send(&mut self) -> Result<(), Trouble> {
        while !self.exchange.output.is_empty() {
            let n = self.conn.write(&self.exchange.output)?;
            if n == 0 {
                break;
            }
            self.exchange.output.drain(..n);
        }
        self.conn.flush().map(drop)
    }
}
