// kingy.connect: サーバーと TCP か TLS で直接つなぐ（画面のあるときだけ。External が要る）
//
// socketOpen(host, port, tls, certificate, done) → 番号。done(理由, 証明書) はつながったら理由が null
// socketSecure(番号, host, certificate, done): つないだ後で TLS を始める（STARTTLS）
// socketRead(番号, done): done(理由, Uint8Array)。届いた分を渡す。相手が送り終わっていたら null
// socketWrite(番号, バイト列, done): カーネルに全部渡したら done(null)
// socketClose(番号): 渡し終えていないものを送ってから閉じる。待っている読み取りには null を渡す
//   理由は address（名前を引けない）・connection（つながらない、切れた）・certificate（証明書を確かめられない）・tls（TLS で話せない）。
//   certificate のときは、証明書の SHA-256（16 進）も渡す。それを certificate に渡してつなぐと、その証明書を受け入れる
//   どれも待たずに少しずつ進める
use crate::api::{Static, require, usize_arg};
use crate::live::now_ms;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::net::Ipv4Addr;
use i3engine_js::{R, Value, Vm, builtins};
use tls::TlsStream;
use web::binding::str_arg;

const CHUNK: usize = 256 << 10; // 1 回の読み取りで渡す最大
const STEP_MS: f64 = 8.0; // 1 回の pump で 1 つの接続を進める時間（画面を止めないため）
const SHAKE_MS: f64 = 20_000.0; // TLS の握手を待つ時間
const CLOSE_MS: f64 = 10_000.0; // 閉じるときに、残りを送れないまま待つ時間
const LINGER_MS: f64 = 2_000.0; // TLS で、送り終えてから相手が閉じるのを待つ時間

pub(crate) enum Conn {
    None,
    Tcp(u64),
    Tls(TlsStream),
}

pub(crate) struct Trouble {
    pub(crate) reason: &'static str,
    certificate: Option<[u8; 32]>,
}

struct Socket {
    id: usize,
    page: usize, // つないだページ（page_of）
    conn: Conn,
    opening: Option<Opening>,
    shaking: Option<(usize, f64)>, // done と、始めた時刻
    reading: Option<usize>,
    writing: VecDeque<(Vec<u8>, usize, usize)>, // データ、渡し終えた量、done
    closing: Option<f64>, // 最後に進んだ時刻
    finished: bool, // TLS のお別れを送った
}

struct Opening {
    host: String,
    port: u16,
    tls: bool,
    certificate: Option<[u8; 32]>,
    done: usize,
    tcp: bool, // つなぎ始めた（socket.conn に入れた）。false なら、まだ名前を調べている
}

// JS に渡す結果
enum Report {
    Plain(usize),
    Failed(usize, Trouble),
    Data(usize, Option<Vec<u8>>),
}

#[derive(Default)]
struct Sockets {
    list: Vec<Socket>,
    last: usize,
}

static SOCKETS: Static<Option<Sockets>> = Static(UnsafeCell::new(None));

// ページの見分け。iframe のページも同じプロセスで動くので、結果はつないだページにだけ渡す
fn page_of(vm: &Vm) -> usize {
    web::page(vm) as *const web::Page as usize
}

// ページがなくなる。そのページの接続を閉じる
pub fn leave(vm: &Vm) {
    if let Some(sockets) = SOCKETS.get() {
        sockets.list.retain(|socket| socket.page != page_of(vm));
    }
}

fn sockets() -> &'static mut Sockets {
    SOCKETS.get().get_or_insert_default()
}

fn trouble(reason: &'static str) -> Trouble {
    Trouble { reason, certificate: None }
}

impl From<tls::Error> for Trouble {
    fn from(error: tls::Error) -> Trouble {
        match error {
            tls::Error::Connect | tls::Error::Io => trouble("connection"),
            tls::Error::Tls(_) => trouble("tls"),
            tls::Error::Certificate(hash) => Trouble { reason: "certificate", certificate: Some(hash) },
        }
    }
}

impl Conn {
    // つなぎ始める。まだ名前を調べているなら None
    pub(crate) fn open(host: &str, port: u16) -> Result<Option<Conn>, Trouble> {
        let ip = match host.parse::<Ipv4Addr>() {
            Ok(ip) => ip.octets(),
            Err(_) => match kingy::dns_try_resolve(host.as_bytes()) {
                Some(answer) => answer.map_err(|_| trouble("address"))?,
                None => return Ok(None),
            },
        };
        kingy::tcp_start(ip, port).map(|tcp| Some(Conn::Tcp(tcp))).ok_or(trouble("connection"))
    }

    // つながったか
    pub(crate) fn connected(&self) -> Result<bool, Trouble> {
        match self {
            Conn::Tcp(tcp) => match kingy::tcp_connected(*tcp) {
                Some(false) => Err(trouble("connection")),
                connected => Ok(connected.is_some()),
            },
            _ => Ok(false),
        }
    }

    // TLS を始める。つないである TCP を使う
    pub(crate) fn secure(&mut self, host: &str, certificate: Option<[u8; 32]>) -> Result<(), Trouble> {
        let Conn::Tcp(tcp) = *self else { return Err(trouble("tls")) };
        core::mem::forget(core::mem::replace(self, Conn::None)); // tcp は、この後 TlsStream が閉じる
        *self = Conn::Tls(TlsStream::start_accepting(host, tcp, certificate)?);
        Ok(())
    }

    // TLS の握手を進める。使えるようになったら true
    pub(crate) fn shake(&mut self) -> Result<bool, Trouble> {
        match self {
            Conn::Tls(stream) => Ok(stream.shake(false)?),
            _ => Ok(true),
        }
    }

    // 渡せた量。今は渡せなければ 0
    pub(crate) fn write(&mut self, data: &[u8]) -> Result<usize, Trouble> {
        match self {
            Conn::Tcp(tcp) => kingy::tcp_try_send(*tcp, data).ok_or(trouble("connection")),
            Conn::Tls(stream) => Ok(stream.try_write(data)?),
            Conn::None => Err(trouble("connection")),
        }
    }

    // 渡したものを、カーネルに全部渡せたか
    pub(crate) fn flush(&mut self) -> Result<bool, Trouble> {
        match self {
            Conn::Tls(stream) => Ok(stream.flush()?),
            _ => Ok(true),
        }
    }

    // 届いた量。まだなら None、相手が送り終わっていたら 0
    pub(crate) fn read(&mut self, buf: &mut [u8]) -> Result<Option<usize>, Trouble> {
        match self {
            Conn::Tcp(tcp) => match kingy::tcp_try_recv(*tcp, buf) {
                kingy::TcpRecv::Data(n) => Ok(Some(n)),
                kingy::TcpRecv::NotYet => Ok(None),
                kingy::TcpRecv::End => Ok(Some(0)),
                kingy::TcpRecv::Closed => Err(trouble("connection")),
            },
            Conn::Tls(stream) => Ok(stream.try_read(buf)?),
            Conn::None => Err(trouble("connection")),
        }
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        match self {
            Conn::Tcp(tcp) => kingy::tcp_close(*tcp),
            Conn::Tls(stream) => stream.abandon(),
            Conn::None => {}
        }
    }
}

impl Socket {
    // TLS を始める。つないである TCP を使う
    fn secure(&mut self, host: &str, certificate: Option<[u8; 32]>, done: usize) -> Result<(), Trouble> {
        self.conn.secure(host, certificate)?;
        self.shaking = Some((done, now_ms()));
        Ok(())
    }

    // つなぐのを進める。つながったら true
    fn open(&mut self, mut opening: Opening) -> Result<bool, Trouble> {
        if self.closing.is_some() {
            return Err(trouble("connection"));
        }
        if !opening.tcp && let Some(conn) = Conn::open(&opening.host, opening.port)? {
            (self.conn, opening.tcp) = (conn, true);
        }
        if !self.conn.connected()? {
            self.opening = Some(opening);
            return Ok(false);
        }
        if opening.tls {
            self.secure(&opening.host, opening.certificate, opening.done)?;
        }
        Ok(true)
    }

    // 進められるだけ進める。片付いて、もういらなければ false
    fn advance(&mut self, reports: &mut Vec<Report>) -> bool {
        if let Some(opening) = self.opening.take() {
            let done = opening.done;
            match self.open(opening) {
                Err(error) => {
                    reports.push(Report::Failed(done, error));
                    return false;
                }
                Ok(false) => return true,
                Ok(true) if self.shaking.is_some() => {}
                Ok(true) => reports.push(Report::Plain(done)),
            }
        }
        if let Some((done, since)) = self.shaking {
            let shaken = match self.conn.shake() {
                Ok(false) if now_ms() - since >= SHAKE_MS || self.closing.is_some() => Err(trouble("connection")),
                shaken => shaken,
            };
            match shaken {
                Ok(false) => return true,
                Ok(true) => reports.push(Report::Plain(done)),
                Err(error) => {
                    reports.push(Report::Failed(done, error));
                    return false;
                }
            }
            self.shaking = None;
        }
        let start = now_ms();
        self.write(start, reports);
        self.read(start, reports);
        match self.closing {
            None => true,
            Some(_) => self.finish(start).unwrap_or(false),
        }
    }

    fn write(&mut self, start: f64, reports: &mut Vec<Report>) {
        while let Some((data, at, done)) = self.writing.front_mut() {
            let result = if *at < data.len() { self.conn.write(&data[*at..]) } else { Ok(0) }.and_then(|n| {
                *at += n;
                Ok((n, *at == data.len() && self.conn.flush()?)) // 暗号化したものの残りがあれば、まだ終わりではない
            });
            match result {
                Ok((n, finished)) => {
                    if finished {
                        reports.push(Report::Plain(*done));
                        self.writing.pop_front();
                    } else if n == 0 {
                        return;
                    }
                    if n > 0 && let Some(moved) = &mut self.closing {
                        *moved = now_ms();
                    }
                }
                Err(error) => {
                    let reason = error.reason;
                    reports.extend(self.writing.drain(..).map(|(_, _, done)| Report::Failed(done, trouble(reason))));
                    return;
                }
            }
            if now_ms() - start >= STEP_MS {
                return;
            }
        }
    }

    fn read(&mut self, start: f64, reports: &mut Vec<Report>) {
        let Some(done) = self.reading else {
            if let Conn::Tls(stream) = &mut self.conn {
                // 切れていたら、次の読み書きで分かる。送れなくなった後でも、切れる前に届いたチケットは受け取る
                let _ = stream.flush();
                let _ = stream.absorb();
            }
            return;
        };
        if self.closing.is_some() {
            reports.push(Report::Data(done, None));
            self.reading = None;
            return;
        }
        let mut data = vec![0; CHUNK];
        let mut len = 0;
        // 届いているだけ集める。終わりと失敗は、集めた分を渡した次に伝える
        let end = loop {
            match self.conn.read(&mut data[len..]) {
                Ok(Some(0)) => break Some(Ok(())),
                Ok(Some(n)) => len += n,
                Ok(None) => break None,
                Err(error) => break Some(Err(error)),
            }
            if len == CHUNK || now_ms() - start >= STEP_MS * 2.0 {
                break None;
            }
        };
        let report = match end {
            _ if len > 0 => {
                data.truncate(len);
                Report::Data(done, Some(data))
            }
            None => return,
            Some(Ok(())) => Report::Data(done, None),
            Some(Err(error)) => Report::Failed(done, error),
        };
        self.reading = None;
        reports.push(report);
    }

    // 閉じる前に、残りを送る。まだ残すなら true
    fn finish(&mut self, now: f64) -> Result<bool, Trouble> {
        let since = self.closing.unwrap_or(now);
        if !self.writing.is_empty() || !self.conn.flush()? {
            return Ok(now - since < CLOSE_MS);
        }
        // TLS では、お別れを送って、相手が閉じるのを少し待つ。その間に、次の接続でセッションを再開するためのチケットを受け取る
        let Conn::Tls(stream) = &mut self.conn else { return Ok(false) };
        if !self.finished {
            stream.finish()?;
            (self.finished, self.closing) = (true, Some(now));
            return Ok(true);
        }
        while stream.absorb()? {
            // 相手が送り続けていても、画面を止めず、待つ時間も延ばさない
            if now_ms() - now >= STEP_MS || now - since >= LINGER_MS {
                return Ok(now - since < LINGER_MS);
            }
            let mut rest = [0; 4096];
            if stream.try_read(&mut rest)?.is_none() {
                return Ok(now - since < LINGER_MS);
            }
        }
        Ok(false)
    }

    // 待っているもの全部に、切れたと伝える
    fn give_up(&mut self, reports: &mut Vec<Report>) {
        if let Some(done) = self.reading.take() {
            reports.push(Report::Failed(done, trouble("connection")));
        }
        reports.extend(self.writing.drain(..).map(|(_, _, done)| Report::Failed(done, trouble("connection"))));
    }
}

// 結果を受け取った JS が続けて頼んだことも、画面を止めない間は、そのまま進める
pub fn pump(vm: &mut Vm) {
    let start = now_ms();
    let page = page_of(vm);
    while SOCKETS.get().as_ref().is_some_and(|sockets| sockets.list.iter().any(|socket| socket.page == page)) && step(vm) && now_ms() - start < STEP_MS {}
}

// ページの接続を進めて、結果を JS に渡す。渡すものがなければ false
fn step(vm: &mut Vm) -> bool {
    let mut reports = Vec::new();
    let page = page_of(vm);
    sockets().list.retain_mut(|socket| {
        if socket.page != page {
            return true;
        }
        let keep = socket.advance(&mut reports);
        if !keep {
            socket.give_up(&mut reports);
        }
        keep
    });
    let progressed = !reports.is_empty();
    for report in reports {
        let (done, first, second) = match report {
            Report::Plain(done) => (done, Value::NULL, Value::NULL),
            Report::Failed(done, Trouble { reason, certificate }) => {
                let reason = vm.new_str(reason);
                vm.roots.push(reason);
                let certificate = certificate.map_or(Value::NULL, |hash| vm.new_str(&hash.iter().map(|b| format!("{b:02x}")).collect::<String>()));
                vm.roots.pop();
                (done, reason, certificate)
            }
            Report::Data(done, None) => (done, Value::NULL, Value::NULL),
            Report::Data(done, Some(data)) => match builtins::typed::new_uint8(vm, data.len()) {
                Ok((array, at)) => {
                    builtins::typed::mem_mut(at, data.len()).copy_from_slice(&data);
                    (done, Value::NULL, array)
                }
                Err(_) => (done, vm.new_str("connection"), Value::NULL),
            },
        };
        let f = vm.persistent[done];
        vm.release(done);
        vm.roots.push(f);
        vm.roots.push(first);
        vm.roots.push(second);
        web::window::call_callback(vm, f, &[first, second]);
        vm.roots.truncate(vm.roots.len() - 3);
    }
    progressed
}

fn callback(vm: &mut Vm, args: &[Value], at: usize) -> R<Value> {
    let done = builtins::arg(args, at);
    if vm.is_callable(done) { Ok(done) } else { Err(vm.type_error("kingy.connect: the callback must be a function")) }
}

// 16 進 64 桁。空なら None
fn certificate(vm: &mut Vm, args: &[Value], at: usize) -> R<Option<[u8; 32]>> {
    let text = str_arg(vm, args, at)?;
    if text.is_empty() {
        return Ok(None);
    }
    let mut hash = [0; 32];
    let digits = text.as_bytes();
    let good = digits.len() == 64 && hash.iter_mut().zip(digits.chunks(2)).all(|(byte, pair)| {
        let value = core::str::from_utf8(pair).ok().filter(|_| pair.iter().all(u8::is_ascii_hexdigit)).and_then(|pair| u8::from_str_radix(pair, 16).ok());
        value.map(|value| *byte = value).is_some()
    });
    if good { Ok(Some(hash)) } else { Err(vm.type_error("kingy.connect: certificate must be a SHA-256 in hexadecimal")) }
}

fn find(vm: &mut Vm, args: &[Value]) -> R<&'static mut Socket> {
    let id = usize_arg(vm, args, 0)?;
    let page = page_of(vm);
    match sockets().list.iter_mut().find(|socket| socket.id == id && socket.page == page && socket.closing.is_none()) {
        Some(socket) => Ok(socket),
        None => {
            let proto = vm.intr.error_proto;
            Err(vm.make_error(proto, "connection"))
        }
    }
}

fn open(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    require(vm, kingy::Permission::External)?;
    let host = str_arg(vm, args, 0)?;
    let port = usize_arg(vm, args, 1)?;
    let tls = builtins::arg(args, 2) == Value::TRUE;
    let certificate = certificate(vm, args, 3)?;
    let done = callback(vm, args, 4)?;
    let Some(port) = u16::try_from(port).ok().filter(|&port| port > 0) else {
        return Err(vm.type_error("kingy.connect: port must be from 1 to 65535"));
    };
    let done = vm.persist(done);
    let sockets = sockets();
    sockets.last += 1;
    let id = sockets.last;
    let opening = Some(Opening { host, port, tls, certificate, done, tcp: false });
    sockets.list.push(Socket { id, page: page_of(vm), conn: Conn::None, opening, shaking: None, reading: None, writing: VecDeque::new(), closing: None, finished: false });
    Ok(vm.number(id as f64))
}

fn secure(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let host = str_arg(vm, args, 1)?;
    let certificate = certificate(vm, args, 2)?;
    let done = callback(vm, args, 3)?;
    let socket = find(vm, args)?;
    if !matches!(socket.conn, Conn::Tcp(_)) || socket.opening.is_some() || socket.reading.is_some() || !socket.writing.is_empty() {
        return Err(vm.type_error("kingy.connect: cannot start TLS now"));
    }
    let done = vm.persist(done);
    if socket.secure(&host, certificate, done).is_err() {
        vm.release(done);
        let id = socket.id;
        sockets().list.retain(|socket| socket.id != id);
        let proto = vm.intr.error_proto;
        return Err(vm.make_error(proto, "tls"));
    }
    Ok(Value::UNDEFINED)
}

fn read(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let done = callback(vm, args, 1)?;
    let socket = find(vm, args)?;
    if socket.reading.is_some() {
        return Err(vm.type_error("kingy.connect: already reading"));
    }
    socket.reading = Some(vm.persist(done));
    Ok(Value::UNDEFINED)
}

fn write(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let done = callback(vm, args, 2)?;
    let socket = find(vm, args)?;
    let Some((at, len)) = builtins::typed::bytes_ptr(vm, builtins::arg(args, 1)) else {
        return Err(vm.type_error("kingy.connect: data must be an ArrayBuffer or a view"));
    };
    let data = builtins::typed::mem(at, len).to_vec();
    socket.writing.push_back((data, 0, vm.persist(done)));
    Ok(Value::UNDEFINED)
}

fn close(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let id = usize_arg(vm, args, 0)?;
    if let Some(socket) = sockets().list.iter_mut().find(|socket| socket.id == id && socket.page == page_of(vm)) {
        socket.closing.get_or_insert_with(now_ms);
    }
    Ok(Value::UNDEFINED)
}

pub fn install(vm: &mut Vm, natives: Value) {
    builtins::method(vm, natives, "socketOpen", 5, open);
    builtins::method(vm, natives, "socketSecure", 4, secure);
    builtins::method(vm, natives, "socketRead", 2, read);
    builtins::method(vm, natives, "socketWrite", 3, write);
    builtins::method(vm, natives, "socketClose", 1, close);
}
