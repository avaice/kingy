// 専用 Worker。スクリプトは別の Vm（文書のない Page）を別のスレッドで動かし、知らせは文字にして渡す
use crate::api::Static;
use crate::live::{now_ms, start_fetch};
use crate::net::{Delivery, REST_MS, Streams};
use crate::websocket::{Event, Held, Wires};
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use i3engine_js::Vm;
use kingy::thread::{self, JoinHandle, Mutex, Signal};
use web::frames::{PARENT, Packet};
use web::net::NetRequest;
use web::security::{Client, Context};

// 同時に動かす数（止めている途中のものも合わせる）と、JS のヒープの上限。番地だけなので、使うまでメモリは要らない。
// x86 で予約できる番地は 1GB なので、ページと iframe の分を残す
const MAX_WORKERS: usize = if cfg!(target_pointer_width = "64") { 16 } else { 8 };
const HEAP: usize = if cfg!(target_pointer_width = "64") { 128 << 20 } else { 64 << 20 };
const MAX_LIST: usize = 256; // 始まるのを待つものも合わせた数
const MAX_ENDING: usize = 2; // 止めている途中のものがこれだけあれば、次を始めずに START_MS まで待つ（番地を使い切らないように）
const START_MS: f64 = 5000.0;
const MAX_LOGS: usize = 256; // 親が読むまでに、ためておく console の数
const MAX_WAITING: usize = 4 << 20; // Worker が読むまでに、届いたものをためておく量。超えたら受け取らず、相手を待たせる

// 親から Worker への頼み
pub enum Op {
    Start { id: u32, url: String, module: bool, name: String, source: Option<String>, context: Context },
    Post(u32, String),
    End(u32),
    Packet(u32, Packet),
}

// 親から Worker に渡すもの
enum Down {
    Start { url: String, module: bool, name: String, source: Option<String>, context: Context },
    Post(String),
    Packet(Packet),
    Net(u32, Delivery),
    Socket(u32, Event),
}

fn headers_size(headers: &[(String, String)]) -> usize {
    headers.iter().map(|(name, value)| size_of::<(String, String)>() + name.len() + value.len()).sum()
}

impl Down {
    // 届いたものの大きさ
    fn size(&self) -> usize {
        size_of::<Down>() + match self {
            Down::Net(_, Delivery::Data(data)) | Down::Socket(_, Event::Data(data)) => data.len(),
            Down::Net(_, Delivery::Head { text, headers, url, .. }) => text.len() + url.len() + headers_size(headers),
            Down::Socket(_, Event::Open(headers)) => headers_size(headers),
            _ => 0,
        }
    }
}

// Worker から親に渡すもの。通信は親がする（最初のスレッドしか使えない）
enum Up {
    Post(String),
    Packet(Packet),
    Error(String, String, u32, u32),
    Log(u8, String),
    Fetch(u32, NetRequest),
    Abort(u32),
    Open(u32, web::url::Url, Client, Arc<Held>),
    Send(u32, Vec<u8>, Arc<Held>),
    Full(u32),
    Close(u32),
    Cookies(u32, Vec<String>),
    End,
}

#[derive(Default)]
struct Outbox {
    list: Vec<Up>,
    logs: usize, // list の中の Log の数
}

// 親と Worker で分け合うもの
struct Link {
    down: Mutex<Vec<Down>>,
    waiting: AtomicUsize, // Worker がまだ読んでいない Down の大きさ
    up: Mutex<Outbox>,
    signal: Signal, // down に入れたか、stop を立てた
    stop: Arc<AtomicBool>,
    closing: AtomicBool, // 中のスクリプトが close を呼んだ
}

impl Link {
    fn new() -> Arc<Link> {
        Arc::new(Link { down: Mutex::new(Vec::new()), waiting: AtomicUsize::new(0), up: Mutex::new(Outbox::default()), signal: Signal::new(), stop: Arc::default(), closing: AtomicBool::new(false) })
    }

    fn down(&self, down: Down) {
        self.waiting.fetch_add(down.size(), Relaxed);
        self.down.lock().push(down);
        self.signal.notify();
    }

    fn up(&self, up: Up) {
        let mut outbox = self.up.lock();
        match &up {
            Up::Log(..) if outbox.logs >= MAX_LOGS => return,
            Up::Log(..) => outbox.logs += 1,
            _ => {}
        }
        let first = outbox.list.is_empty();
        outbox.list.push(up);
        drop(outbox);
        if first {
            wake_parent();
        }
    }

    // 始められなかった
    fn fail(&self, why: &str) {
        self.up(Up::Error(String::from(why), String::new(), 0, 0));
        self.up(Up::End);
    }

    // 届いたものが多すぎて、これ以上受け取らない
    fn full(&self) -> bool {
        self.waiting.load(Relaxed) >= MAX_WAITING
    }

    // size のものを読み終えた
    fn read(&self, size: usize) {
        let before = self.waiting.fetch_sub(size, Relaxed);
        if before >= MAX_WAITING && before - size < MAX_WAITING {
            wake_parent();
        }
    }
}

fn wake_parent() {
    if !thread::is_first() {
        thread::wake();
    }
}

struct Host {
    link: Arc<Link>,
    sockets: BTreeMap<u32, Arc<Held>>,
}

impl web::Embedder for Host {
    fn code_cache(&mut self) -> Option<Arc<web::CodeCache>> {
        Some(crate::live::code_cache())
    }

    fn console(&mut self, level: u8, message: &str) {
        self.link.up(Up::Log(level, String::from(message)));
    }

    fn now(&mut self) -> f64 {
        now_ms()
    }

    fn fetch(&mut self, id: u32, req: &NetRequest) {
        self.link.up(Up::Fetch(id, req.clone()));
    }

    fn abort(&mut self, id: u32) {
        self.link.up(Up::Abort(id));
    }

    fn has_sockets(&mut self) -> bool {
        true
    }

    fn socket_open(&mut self, id: u32, url: &web::url::Url, client: &Client) -> bool {
        let valid = crate::websocket::address(url).is_some();
        if valid {
            let held = Held::new(client);
            self.sockets.retain(|_, held| Arc::strong_count(held) > 1); // 相手が閉じたもの
            self.sockets.insert(id, held.clone());
            self.link.up(Up::Open(id, url.clone(), client.clone(), held));
        }
        valid
    }

    fn socket_room(&mut self, id: u32, len: usize) -> bool {
        let room = self.sockets.get(&id).is_none_or(|held| held.room(len));
        if !room {
            self.link.up(Up::Full(id));
        }
        room
    }

    fn socket_send(&mut self, id: u32, data: Vec<u8>) {
        if let Some(held) = self.sockets.get(&id) {
            held.add(data.len());
            self.link.up(Up::Send(id, data, held.clone()));
        }
    }

    fn socket_close(&mut self, id: u32) {
        self.sockets.remove(&id);
        self.link.up(Up::Close(id));
    }

    fn socket_cookies(&mut self, id: u32, cookies: &[String]) {
        self.link.up(Up::Cookies(id, cookies.to_vec()));
    }

    fn environment(&mut self) -> web::location::Environment {
        web::location::Environment {
            language: String::from(if kingy::language() == kingy::Language::Japanese { "ja-JP" } else { "en-US" }),
            ..web::location::Environment::default()
        }
    }

    fn random(&mut self) -> u64 {
        crate::live::random_seed()
    }

    fn has_frames(&mut self) -> bool {
        false
    }

    fn frame_post(&mut self, to: u32, packet: Packet) {
        if to == PARENT {
            self.link.up(Up::Packet(packet));
        }
    }

    fn worker_up(&mut self, data: &str) {
        self.link.up(Up::Post(String::from(data)));
    }

    fn worker_error(&mut self, message: &str, file: &str, line: u32, col: u32) {
        self.link.up(Up::Error(String::from(message), String::from(file), line, col));
    }

    fn worker_close(&mut self) {
        self.link.closing.store(true, Relaxed);
    }
}

// スクリプトを動かす側
struct Body {
    vm: Box<Vm>, // page より先に捨てる
    _page: Box<web::Page>,
    link: Arc<Link>,
}

impl Body {
    // ヒープの番地が足りなければ None。Worker の error にする
    fn new(link: Arc<Link>) -> Option<Body> {
        let Some(mut vm) = Vm::try_new(HEAP) else {
            link.fail("Failed to start worker: out of memory");
            return None;
        };
        vm.set_discard(|p, n| {
            kingy::discard(p as usize, n);
        });
        vm.stop = Some(link.stop.clone());
        let page = web::Page::new(&mut vm, engine::parse(b""), Box::new(Host { link: link.clone(), sockets: BTreeMap::new() }));
        Some(Body { vm, _page: page, link })
    }

    // 届いたものを渡し、時間を進める
    fn step(&mut self) {
        let vm = &mut self.vm;
        let list = core::mem::take(&mut *self.link.down.lock()); // for に直接書くと、終わるまでロックを放さず、親が止まる
        for down in list {
            if self.link.stop.load(Relaxed) || self.link.closing.load(Relaxed) {
                break;
            }
            let size = down.size();
            match down {
                Down::Start { url, module, name, source, context } => {
                    web::Page::set_url(vm, &url);
                    web::Page::set_security(vm, context);
                    web::workers::enter(vm, &name, &url, module, source.as_deref());
                }
                Down::Post(data) => web::workers::deliver(vm, &data),
                Down::Packet(packet) => web::frames::message(vm, None, &packet),
                Down::Net(id, Delivery::Head { status, text, headers, url, tainting, .. }) => web::net::net_response(vm, id, status, &text, &headers, &url, tainting),
                Down::Net(id, Delivery::Data(bytes)) => web::net::net_data(vm, id, &bytes),
                Down::Net(id, Delivery::Done(error)) => web::net::net_done(vm, id, error.as_deref()),
                Down::Socket(id, event) => crate::websocket::deliver(vm, id, event),
            }
            self.link.read(size);
        }
        if !self.link.closing.load(Relaxed) {
            web::Page::run_timers(vm);
        }
        // close を呼んだスクリプトは、最後まで動く
        if self.link.closing.load(Relaxed) {
            self.link.up(Up::End);
        }
    }

    // 次に step が要るまでの時間（ms）
    fn rest(&self) -> f64 {
        web::Page::next_deadline(&self.vm).map_or(f64::INFINITY, |due| (due - now_ms()).max(0.0))
    }
}

fn run(link: Arc<Link>) {
    let Some(mut body) = Body::new(link.clone()) else { return };
    while !link.stop.load(Relaxed) && !link.closing.load(Relaxed) {
        body.step();
        let rest = body.rest();
        if rest > 0.0 && !link.closing.load(Relaxed) {
            link.signal.wait(rest.is_finite().then(|| rest as u64 + 1));
        }
    }
}

struct Worker {
    id: u32,
    link: Arc<Link>,
    since: f64, // 頼まれた時刻
    started: bool,
    body: Option<Body>, // スレッドを作れないときは、親と同じスレッドで動かす
    thread: Option<JoinHandle<()>>,
    streams: Option<Streams>,
    wires: Wires,
}

impl Worker {
    fn start(&mut self) {
        self.started = true;
        let link = self.link.clone();
        self.thread = thread::spawn(move || run(link));
        if self.thread.is_none() {
            self.body = Body::new(self.link.clone());
        }
    }

    fn poll_wires(&mut self) {
        for (id, event) in self.wires.poll() {
            self.link.down(Down::Socket(id, event));
        }
    }
}

static ENDING: Static<Vec<JoinHandle<()>>> = Static(UnsafeCell::new(Vec::new())); // 止めている途中のスレッド

impl Drop for Worker {
    fn drop(&mut self) {
        self.link.stop.store(true, Relaxed);
        self.link.signal.notify();
        ENDING.get().extend(self.thread.take()); // 組み込みの関数の途中だと、すぐには止まらない
    }
}

#[derive(Default)]
pub struct Workers {
    list: Vec<Worker>,
}

impl Workers {
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    fn send(&self, id: u32, down: Down) {
        if let Some(w) = self.list.iter().find(|w| w.id == id) {
            w.link.down(down);
        }
    }

    pub fn apply(&mut self, op: Op) {
        match op {
            Op::Start { id, url, module, name, source, context } => {
                if self.list.len() >= MAX_LIST {
                    return;
                }
                let link = Link::new();
                link.down(Down::Start { url, module, name, source, context });
                self.list.push(Worker { id, link, since: now_ms(), started: false, body: None, thread: None, streams: None, wires: Wires::default() });
            }
            Op::Post(id, data) => self.send(id, Down::Post(data)),
            Op::Packet(id, packet) => self.send(id, Down::Packet(packet)),
            Op::End(id) => self.list.retain(|w| w.id != id),
        }
    }

    // まだ始めていない Worker を、上限まで始める
    fn start(&mut self) {
        let ending = ENDING.get();
        ending.retain(|thread| !thread.is_finished());
        let mut alive = ending.len() + self.list.iter().filter(|w| w.started).count();
        for w in self.list.iter_mut().filter(|w| !w.started) {
            let waited = now_ms() - w.since >= START_MS;
            if alive < MAX_WORKERS && (waited || ending.len() < MAX_ENDING) {
                w.start();
                alive += 1;
            } else if waited {
                w.started = true;
                w.link.fail("Failed to start worker: too many workers");
            }
        }
    }

    // 次に tick が要るまでの時間（ms）。別のスレッドの Worker は、渡すものができると thread::wake で起こす
    pub fn rest(&self) -> f64 {
        self.list.iter().fold(f64::INFINITY, |rest, w| {
            if !w.link.up.lock().list.is_empty() || w.body.is_some() && !w.link.down.lock().is_empty() {
                return 0.0;
            }
            if !w.started {
                return rest.min(REST_MS); // 止めている途中のスレッドが終わるのを待つ
            }
            let own = w.body.as_ref().map_or(f64::INFINITY, Body::rest);
            let net = w.streams.as_ref().filter(|_| !w.link.full()).map_or(f64::INFINITY, Streams::rest);
            rest.min(own).min(net)
        })
    }

    // 時間を進める。親へ渡すもの（知らせ・エラー）は parent に渡し、console は返す
    pub fn tick(&mut self, parent: &mut Vm) -> Vec<(u8, String)> {
        let mut console = Vec::new();
        crate::live::wall_ms(); // 時計が変わったかは、最初のスレッドだけが調べる
        self.start();
        self.list.retain_mut(|w| {
            if !w.link.full() {
                for (id, delivery) in w.streams.as_mut().map(Streams::poll).unwrap_or_default() {
                    w.link.down(Down::Net(id, delivery));
                }
                w.poll_wires();
            }
            if let Some(body) = &mut w.body {
                body.step();
            }
            let ups = core::mem::take(&mut *w.link.up.lock());
            let (mut open, mut sent) = (true, false);
            for up in ups.list {
                match up {
                    Up::Post(data) => web::workers::message(parent, w.id, &data),
                    Up::Packet(packet) => web::frames::message_worker(parent, w.id, &packet),
                    Up::Error(message, file, line, col) => web::workers::error(parent, w.id, &message, &file, line, col),
                    Up::Log(level, message) => console.push((level, message)),
                    Up::Fetch(id, req) => start_fetch(w.streams.get_or_insert_with(Streams::new), id, &req),
                    Up::Abort(id) => {
                        if let Some(streams) = &mut w.streams {
                            streams.abort(id);
                        }
                    }
                    Up::Open(id, url, client, held) => sent |= w.wires.open(id, &url, &client, held),
                    Up::Send(id, data, held) => {
                        w.wires.send_held(id, data, &held);
                        sent = true;
                    }
                    Up::Full(id) => w.wires.overflow(id),
                    Up::Close(id) => w.wires.close(id),
                    Up::Cookies(id, cookies) => w.wires.store_cookies(id, &cookies),
                    Up::End => open = false,
                }
            }
            if sent && !w.link.full() {
                w.poll_wires(); // 次の tick を待たずに送る
            }
            open
        });
        console
    }
}
