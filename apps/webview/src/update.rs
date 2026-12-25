// kingy.update: 配信サーバーから Kingy の更新（カーネルとユーザー領域）を取ってきて入れる
//
// update(server, onDone, onProgress): server は配信サーバーのアドレスか、gzip で圧縮したパッケージの URL（GitHub のリリース）。入れられたら再起動するので onDone は呼ばれない。入れられなければ、
//   onDone に理由を渡す: unavailable・address・connection・response・memory・verification・cancelled・write
//   onProgress には、受け取ったバイト数と全体のバイト数を渡す
// cancelUpdate(): ダウンロードをやめる
// updateServer(): 前に使った配信サーバー
// restartInstaller(): インストーラーで再起動する。戻るのは再起動できなかったときで、理由 unavailable・missing・write を返す
// 更新の権限は、カーネルが署名の合う更新アプリ（remote_update::UPDATER）にだけ付ける
use crate::api::Static;
use crate::live::now_ms;
use crate::net;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::net::Ipv4Addr;
use fetch::inflate::{Format, Inflate};
use i3engine_js::{R, Value, Vm, builtins};
use kingy::remote_update::{HEADER_SIZE, Header, PACKAGE_LIMIT, PREFIX_SIZE, UPDATE_PERMISSION};
use kingy::{TcpRecv, dns_resolve, tcp_close, tcp_connect, tcp_recv, tcp_send, tcp_try_recv};
use web::binding::str_arg;

const SETTINGS: &str = "system/config/update.ini";
const DEFAULT_PORT: u16 = 8080;
const MAX_HEADERS: usize = 4096;

const RECEIVE_MS: f64 = 16.0; // 1 回の pump で受け取り続ける時間（画面を止めないため）
const REPORT_MS: f64 = 100.0; // 進み具合を伝える間隔
const STALL_MS: f64 = 10_000.0; // 何も届かないまま待つ時間

struct Pending {
    step: Step,
    done: usize, // persistent の番号
    progress: usize,
    cancelled: bool,
}

// 画面を描いてから次に進めるように、時間のかかる段の前には一回おく
enum Step {
    Asked(String),
    Connecting(String),
    Receiving(Download),
    Fetching(Release),
    Received(Vec<u8>),
    Ready(Vec<u8>),
}

enum Report {
    Nothing,
    Progress(usize, usize),
    Done(&'static str),
}

static PENDING: Static<Option<Pending>> = Static(UnsafeCell::new(None));

fn update(vm: &mut Vm, _this: Value, args: &[Value]) -> R<Value> {
    let server = str_arg(vm, args, 0)?;
    let (done, progress) = (builtins::arg(args, 1), builtins::arg(args, 2));
    if !vm.is_callable(done) || !vm.is_callable(progress) {
        return Err(vm.type_error("kingy.update: onDone and onProgress must be functions"));
    }
    if PENDING.get().is_some() {
        return Err(vm.type_error("kingy.update: already updating"));
    }
    let (done, progress) = (vm.persist(done), vm.persist(progress));
    *PENDING.get() = Some(Pending { step: Step::Asked(server), done, progress, cancelled: false });
    Ok(Value::UNDEFINED)
}

fn cancel_update(_vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    if let Some(pending) = PENDING.get() {
        pending.cancelled = true;
    }
    Ok(Value::UNDEFINED)
}

fn restart_installer(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let reason = if kingy::permissions() & UPDATE_PERMISSION == 0 {
        "unavailable"
    } else {
        match kingy::restart_installer() {
            1 => "missing",
            2 => "write",
            _ => "unavailable",
        }
    };
    Ok(vm.new_str(reason))
}

fn update_server(vm: &mut Vm, _this: Value, _args: &[Value]) -> R<Value> {
    let mut ini = [0; 320];
    let server = kingy::read_file(SETTINGS, &mut ini)
        .filter(|&len| len <= ini.len())
        .and_then(|len| core::str::from_utf8(&ini[..len]).ok())
        .and_then(|text| kingy::config_value(text, "server"))
        .unwrap_or("");
    Ok(vm.new_str(server))
}

// 頼まれた更新を進める
pub fn pump(vm: &mut Vm) {
    let Some(pending) = PENDING.get() else { return };
    let report = if pending.cancelled { Report::Done("cancelled") } else { pending.advance() };
    match report {
        Report::Nothing => {}
        Report::Progress(received, total) => {
            let f = vm.persistent[pending.progress];
            web::window::call_callback(vm, f, &[Value::smi(received as i32), Value::smi(total as i32)]);
        }
        Report::Done(reason) => {
            let (done, progress) = (pending.done, pending.progress);
            *PENDING.get() = None;
            let f = vm.persistent[done];
            vm.roots.push(f);
            let s = vm.new_str(reason);
            web::window::call_callback(vm, f, &[s]);
            vm.roots.pop();
            vm.release(done);
            vm.release(progress);
        }
    }
}

// 次に pump が要るまでの時間（ms）
pub fn rest() -> f64 {
    match PENDING.get().as_ref().map(|pending| &pending.step) {
        Some(Step::Receiving(_) | Step::Fetching(_)) => net::REST_MS,
        Some(Step::Asked(_) | Step::Connecting(_) | Step::Received(_)) => 0.0,
        Some(Step::Ready(_)) | None => f64::INFINITY, // 前のウィンドウに戻ったら、カーネルが起こす
    }
}

impl Pending {
    fn advance(&mut self) -> Report {
        match self.try_advance() {
            Ok(report) => report,
            Err(reason) => Report::Done(reason),
        }
    }

    fn try_advance(&mut self) -> Result<Report, &'static str> {
        match &mut self.step {
            Step::Asked(server) => self.step = Step::Connecting(core::mem::take(server)),
            Step::Connecting(server) if server.contains("://") => self.step = Step::Fetching(Release::start(server)?),
            Step::Connecting(server) => {
                let download = connect(server.trim())?;
                let report = Report::Progress(download.received, download.package.len());
                self.step = Step::Receiving(download);
                return Ok(report);
            }
            Step::Receiving(download) => {
                let report = download.receive()?;
                if download.received == download.package.len() {
                    self.step = Step::Received(core::mem::take(&mut download.package));
                }
                return Ok(report);
            }
            Step::Fetching(release) => {
                let done = release.receive()?;
                let report = release.report(done);
                if done {
                    self.step = Step::Received(core::mem::take(&mut release.package));
                }
                return Ok(report);
            }
            Step::Received(package) => self.step = Step::Ready(core::mem::take(package)),
            // カーネルは前のウィンドウからしか確認を出さないので、前に戻るまで待つ
            Step::Ready(package) if kingy::focused() => {
                return Err(match kingy::apply_update(package) {
                    1 => "verification",
                    2 => "cancelled",
                    _ => "write",
                });
            }
            Step::Ready(_) => {}
        }
        Ok(Report::Nothing)
    }
}

fn connect(server: &str) -> Result<Download, &'static str> {
    if kingy::permissions() & UPDATE_PERMISSION == 0 {
        return Err("unavailable");
    }
    let address = Address::parse(server).ok_or("address")?;
    kingy::create_dir("system/config");
    let _ = kingy::write_file(SETTINGS, format!("server={server}\n").as_bytes());
    Download::start(&address)
}

struct Address<'a> {
    host: &'a str,
    port: u16,
}

impl<'a> Address<'a> {
    fn parse(address: &'a str) -> Option<Self> {
        let (host, port) = match address.split_once(':') {
            Some((host, port)) => (host, port.parse().ok()?),
            None => (address, DEFAULT_PORT),
        };
        let label = |label: &str| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        };
        (port != 0 && host.len() <= 253 && !host.ends_with("..") && host.trim_end_matches('.').split('.').all(label))
            .then_some(Self { host, port })
    }

    fn ip(&self) -> Option<[u8; 4]> {
        match self.host.parse::<Ipv4Addr>() {
            Ok(ip) => Some(ip.octets()),
            Err(_) => dns_resolve(self.host.trim_end_matches('.').as_bytes()),
        }
    }
}

struct Connection(u64);

impl Drop for Connection {
    fn drop(&mut self) {
        tcp_close(self.0);
    }
}

impl Connection {
    fn send(&self, mut data: &[u8]) -> Result<(), &'static str> {
        while !data.is_empty() {
            let written = tcp_send(self.0, data).filter(|&len| len > 0 && len <= data.len()).ok_or("connection")?;
            data = &data[written..];
        }
        Ok(())
    }

    fn receive(&self, buf: &mut [u8]) -> Result<usize, &'static str> {
        tcp_recv(self.0, buf).ok_or("connection")
    }

    fn receive_exact(&self, mut buf: &mut [u8]) -> Result<(), &'static str> {
        while !buf.is_empty() {
            let received = self.receive(buf)?;
            if received == 0 {
                return Err("response");
            }
            buf = &mut buf[received..];
        }
        Ok(())
    }
}

fn response_length(headers: &[u8]) -> Option<usize> {
    let headers = core::str::from_utf8(headers).ok()?;
    let mut lines = headers.split("\r\n");
    let mut status = lines.next()?.split_ascii_whitespace();
    if !matches!(status.next()?, "HTTP/1.0" | "HTTP/1.1") || status.next()? != "200" {
        return None;
    }
    let mut length = None;
    for line in lines.filter(|line| !line.is_empty()) {
        let (name, value) = line.split_once(':')?;
        if name.eq_ignore_ascii_case("Transfer-Encoding") || name.eq_ignore_ascii_case("Content-Encoding") {
            return None;
        }
        if name.eq_ignore_ascii_case("Content-Length") {
            if length.is_some() {
                return None;
            }
            length = Some(value.trim().parse().ok()?);
        }
    }
    length
}

struct Download {
    socket: Connection,
    package: Vec<u8>, // 中身の大きさぶんだけ確保しておく
    received: usize,
    arrived: f64, // 最後に届いた時刻
    reported: f64,
}

impl Download {
    // パッケージの先頭までを受け取って確かめる
    fn start(address: &Address) -> Result<Self, &'static str> {
        let ip = address.ip().ok_or("connection")?;
        let socket = Connection(tcp_connect(ip, address.port).ok_or("connection")?);
        socket.send(format!("GET /system.upd HTTP/1.0\r\nHost: {}:{}\r\nConnection: close\r\n\r\n", address.host, address.port).as_bytes())?;

        let mut start = [0; MAX_HEADERS];
        let mut received = 0;
        let body_at = loop {
            if let Some(end) = start[..received].windows(4).position(|window| window == b"\r\n\r\n") {
                break end + 4;
            }
            if received == start.len() {
                return Err("response");
            }
            let count = socket.receive(&mut start[received..])?;
            if count == 0 {
                return Err("response");
            }
            received += count;
        };
        let size = response_length(&start[..body_at]).ok_or("response")?;
        let initial = &start[body_at..received];
        if !(PREFIX_SIZE..=PREFIX_SIZE + PACKAGE_LIMIT).contains(&size) || initial.len() > size {
            return Err("response");
        }

        let mut header = [0; HEADER_SIZE];
        let copied = initial.len().min(header.len());
        header[..copied].copy_from_slice(&initial[..copied]);
        socket.receive_exact(&mut header[copied..])?;
        if Header::parse(&header).ok_or("response")?.size != size - PREFIX_SIZE {
            return Err("response");
        }

        let mut package = Vec::new();
        package.try_reserve_exact(size).map_err(|_| "memory")?;
        package.resize(size, 0);
        let offset = initial.len().max(header.len());
        package[..initial.len()].copy_from_slice(initial);
        package[..header.len()].copy_from_slice(&header);
        let now = now_ms();
        Ok(Self { socket, package, received: offset, arrived: now, reported: now })
    }

    // 届いている分を受け取る
    fn receive(&mut self) -> Result<Report, &'static str> {
        let start = now_ms();
        while self.received < self.package.len() && now_ms() - start < RECEIVE_MS {
            match tcp_try_recv(self.socket.0, &mut self.package[self.received..]) {
                TcpRecv::Data(count) => {
                    self.received += count;
                    self.arrived = now_ms();
                }
                TcpRecv::NotYet if now_ms() - self.arrived < STALL_MS => break,
                TcpRecv::NotYet | TcpRecv::Closed => return Err("connection"),
                TcpRecv::End => return Err("response"),
            }
        }
        if self.received < self.package.len() && now_ms() - self.reported < REPORT_MS {
            return Ok(Report::Nothing);
        }
        self.reported = now_ms();
        Ok(Report::Progress(self.received, self.package.len()))
    }
}

// GitHub のリリースに付いているパッケージ。受け取りながら展開する
struct Release {
    file: net::Download,
    buf: Vec<u8>,
    inflate: Inflate,
    package: Vec<u8>, // 先頭を展開したら、中身の大きさぶんを確保する
    size: Option<usize>, // 展開した後の大きさ
    received: usize,
    total: usize,
    arrived: f64,
    reported: f64,
}

impl Release {
    fn start(url: &str) -> Result<Self, &'static str> {
        if kingy::permissions() & UPDATE_PERMISSION == 0 {
            return Err("unavailable");
        }
        let url = net::parse(url).filter(|url| url.scheme() != "file").ok_or("address")?;
        let now = now_ms();
        Ok(Self {
            file: net::Download::start(url),
            buf: vec![0; 64 << 10],
            inflate: Inflate::new(Format::Gzip),
            package: Vec::new(),
            size: None,
            received: 0,
            total: 0,
            arrived: now,
            reported: now,
        })
    }

    // 届いている分を受け取る。全部そろったら true
    fn receive(&mut self) -> Result<bool, &'static str> {
        let start = now_ms();
        while now_ms() - start < RECEIVE_MS {
            let result = self.file.poll(&mut self.buf);
            let data = self.file.take();
            if !data.is_empty() {
                if self.received == 0 {
                    let Some((200, Some(total))) = self.file.response() else { return Err("response") };
                    self.total = usize::try_from(total).map_err(|_| "response")?;
                }
                self.received += data.len();
                self.arrived = now_ms();
                self.expand(&data)?;
            }
            match result {
                Some(Ok(())) if self.inflate.is_done() && self.size == Some(self.package.len()) => return Ok(true),
                Some(Ok(())) => return Err("response"),
                Some(Err(_)) => return Err("connection"),
                None if !data.is_empty() => {}
                None if now_ms() - self.arrived < STALL_MS => break,
                None => return Err("connection"),
            }
        }
        Ok(false)
    }

    fn expand(&mut self, mut data: &[u8]) -> Result<(), &'static str> {
        loop {
            let (used, out) = self.inflate.step(data).map_err(|_| "response")?;
            if used == 0 && out.is_empty() {
                return Ok(());
            }
            if self.size.is_some_and(|size| out.len() > size - self.package.len()) {
                return Err("response");
            }
            self.package.extend_from_slice(out);
            data = &data[used..];
            if self.size.is_none() && let Some(header) = self.package.get(..HEADER_SIZE) {
                let size = PREFIX_SIZE + Header::parse(header).ok_or("response")?.size;
                let rest = size.checked_sub(self.package.len()).ok_or("response")?;
                self.package.try_reserve_exact(rest).map_err(|_| "memory")?;
                self.size = Some(size);
            }
        }
    }

    fn report(&mut self, done: bool) -> Report {
        if self.received == 0 || !done && now_ms() - self.reported < REPORT_MS {
            return Report::Nothing;
        }
        self.reported = now_ms();
        Report::Progress(self.received, self.total)
    }
}

pub fn install(vm: &mut Vm, natives: Value) {
    builtins::method(vm, natives, "update", 3, update);
    builtins::method(vm, natives, "cancelUpdate", 0, cancel_update);
    builtins::method(vm, natives, "updateServer", 0, update_server);
    builtins::method(vm, natives, "restartInstaller", 0, restart_installer);
}
