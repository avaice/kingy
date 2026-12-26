// カーネルの代わりにシステムコールを受ける（apps/kingy の host 機能から呼ばれる）
use crate::script::Step;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{ErrorKind, Read as _, Seek as _, Write as _};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

const ERROR: u64 = u64::MAX;
const EXIT: u64 = u64::MAX - 1;
const STEP_NS: u64 = 10_000_000; // アプリが入力を待つたびに進める時間
const SETTLE_MS: u64 = 100; // 入力のあと、次の手順までに待つ時間
const FIRST_MS: u64 = 500; // 開いてから最初の手順までの時間
const LAST_MS: u64 = 1100; // 最後に待つ時間（console.txt は 1 秒ごとに書かれる）
const TEST_NETWORK_TIME: u64 = 1_783_168_496_000; // 2026年7月4日 12:34:56 UTC
// test.json を流すときの FIND_SERVICES の返事。192.0.2.10（説明用のアドレス）の「Test Printer」
const TEST_SERVICE: &[u8] = b"\xC0\x00\x02\x0A\x7B\x00\
    \x00\x00\x84\x00\x00\x00\x00\x01\x00\x00\x00\x03\
    \x04_ipp\x04_tcp\x05local\x00\x00\x0C\x00\x01\x00\x00\x00\x0A\x00\x0F\x0CTest Printer\xC0\x0C\
    \xC0\x27\x00\x21\x80\x01\x00\x00\x00\x0A\x00\x10\x00\x00\x00\x00\x02\x77\x07printer\xC0\x16\
    \xC0\x27\x00\x10\x80\x01\x00\x00\x00\x0A\x00\x0D\x0Crp=ipp/print\
    \xC0\x48\x00\x01\x80\x01\x00\x00\x00\x0A\x00\x04\xC0\x00\x02\x0A";
const TOTAL_MEMORY: u64 = 512 << 20;
const TEST_MEMORY: u64 = 64 << 20; // test.json を流すときの使用量
const USB_SIZE: u64 = 64 << 20; // 外部の USB メモリの大きさ
const NOT_YET: u64 = ERROR - 1; // TCP_RECV: まだ届いていない

#[derive(Clone, Copy, PartialEq)]
pub enum Wifi {
    None,
    NoFirmware,
    Ready,
}

pub struct Setup {
    pub wifi: Wifi,
    pub touchpad: bool,
    pub battery: bool,
    pub connections: bool,
    pub root: PathBuf,
    pub out: PathBuf,
    pub disk: PathBuf,
    pub usb: Option<PathBuf>,
    pub name: String,
    pub package: Vec<u8>,
    pub size: (usize, usize),
    pub scale: u64, // 倍率（%）
    pub lang: u64,
    pub steps: Vec<Step>,
    pub timeout: u64,
    pub window: bool,
    pub test: bool, // test.json を流す（手順は webview::test が渡す）
    pub browser: bool,
    pub block: Vec<String>, // 名前を引かないホスト（サブドメインも）
    pub disk_size: u64,     // ユーザー領域の大きさ（バイト）。使っている分は <out>/disk の中身
}

struct Host {
    setup: Setup,
    pixels: Vec<u32>,
    retired: Vec<Vec<u32>>, // 前の大きさの画面。アプリが借り直すまで書くかもしれないので、捨てない
    clock: u64, // ns
    until: u64,
    steps: VecDeque<Step>,
    keys: VecDeque<u8>,
    pointers: VecDeque<u64>,
    fonts: HashMap<String, &'static [u8]>,
    epoch: u64,
    rng: u64,
    entropy: Option<std::fs::File>,
    log: String,
    clipboard: [Vec<u8>; 2], // 形式（文字、PNG）ごとの中身
    view: Option<crate::window::View>,
    started: Instant,
    sockets: HashMap<u64, TcpStream>,
    next_socket: u64,
    timezone: String,
    clock_changes: u64,         // SET_TIME と SET_TIMEZONE の回数
    time_asked: Option<u64>,    // NETWORK_TIME で聞き始めた時刻
    finding: Option<Finding>,   // FIND_SERVICES で探しているもの
    wifi_scan: Option<u64>, // 探し始めた時刻
    wifi_connect: u64,      // つなぎ始めた時刻
    wifi: (String, String), // SET_WIFI で渡された名前とパスワード
    windows: Vec<Window>,   // 起動したことにしたアプリの窓（奥から手前）。シェルの確認用
    next_task: u64,
    usb_label: String,
    kept: u8, // DROP_PERMISSIONS で残した権限
}

// 仮の窓。LAUNCH で開いたことにして、WINDOWS・WINDOW で見せる
struct Window {
    task: u64,
    app: String,
    minimized: bool,
}

// 時間切れ・パニックのときに、別の流れから報告するために持っておく
struct Shared {
    out: PathBuf,
    disk: PathBuf,
    pixels: usize, // 画面の画素の番地
    size: (usize, usize),
    started: Instant,
    clock: u64,
    unsupported: BTreeMap<String, usize>,
    shots: Vec<String>,
    console: Option<String>, // test.json を流したときの console（console.txt の代わり）
}

static SHARED: Mutex<Option<Shared>> = Mutex::new(None);
static DONE: AtomicBool = AtomicBool::new(false);
static mut HOST: Option<Host> = None;

fn host() -> &'static mut Host {
    unsafe { (*(&raw mut HOST)).as_mut().unwrap() }
}

fn shared<R>(f: impl FnOnce(&mut Shared) -> R) -> R {
    let mut guard = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.as_mut().unwrap())
}

pub fn start(mut setup: Setup) {
    let (width, height) = setup.size;
    let pixels = vec![0xFFFFFF; width * height];
    // test.json を流すときは、決まった時刻から始める（./dev.sh check と同じ）
    let epoch = if setup.test { webview::test::EPOCH } else { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) };
    let timeout = setup.timeout;
    let window = setup.window;
    let browser = setup.browser;
    let entropy = browser.then(|| std::fs::File::open("/dev/urandom").expect("open /dev/urandom"));
    let view = window.then(|| crate::window::View::open(&setup.name, setup.size).unwrap_or_else(|e| {
        eprintln!("window: {e}");
        std::process::exit(1);
    }));
    let mut steps: VecDeque<Step> = std::mem::take(&mut setup.steps).into();
    if !setup.test {
        steps.push_back(Step::Wait(LAST_MS));
    }
    *SHARED.lock().unwrap() = Some(Shared {
        out: setup.out.clone(),
        disk: setup.disk.clone(),
        pixels: pixels.as_ptr() as usize,
        size: setup.size,
        started: Instant::now(),
        clock: 0,
        unsupported: BTreeMap::new(),
        shots: Vec::new(),
        console: None,
    });
    unsafe {
        *(&raw mut HOST) = Some(Host {
            setup: Setup { steps: Vec::new(), ..setup },
            pixels,
            retired: Vec::new(),
            clock: 0,
            until: FIRST_MS * 1_000_000,
            steps,
            keys: VecDeque::new(),
            pointers: VecDeque::new(),
            fonts: HashMap::new(),
            epoch,
            rng: 0x9E37_79B9_7F4A_7C15,
            entropy,
            log: String::new(),
            clipboard: Default::default(),
            view,
            started: Instant::now(),
            sockets: HashMap::new(),
            next_socket: 1,
            timezone: String::new(),
            clock_changes: 0,
            time_asked: None,
            finding: None,
            wifi_scan: None,
            wifi_connect: 0,
            wifi: (String::new(), String::new()),
            windows: Vec::new(),
            next_task: 2,
            usb_label: "APPRUN".into(),
            kept: u8::MAX,
        });
        host().load_timezone();
        if host().setup.test {
            host().timezone = "UTC".into(); // Kingy のまっさらなディスクと同じ
        }
    }
    if browser {
        return;
    }
    std::panic::set_hook(Box::new(|info| {
        let place = info.location().map(|l| format!("{}:{}: ", l.file(), l.line())).unwrap_or_default();
        let message = info.payload().downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| info.payload().downcast_ref::<String>().cloned()).unwrap_or_default();
        finish(&format!("panic: {place}{message}"), 101);
    }));
    if !window {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(timeout));
            finish(&format!("timeout: {timeout}s"), 124);
        });
    }
}

fn png(path: &Path, pixels: &[u32], (width, height): (usize, usize)) -> String {
    let _ = std::fs::write(path, canvas::encode_png(width, height, pixels));
    path.display().to_string()
}

// 画面を書いて、報告を出して終わる
pub fn finish(status: &str, code: i32) -> ! {
    if DONE.swap(true, Relaxed) {
        loop {
            std::thread::park();
        }
    }
    let mut report = String::new();
    shared(|s| {
        if s.console.is_none() {
            let pixels = unsafe { std::slice::from_raw_parts(s.pixels as *const u32, s.size.0 * s.size.1) };
            let last = png(&s.out.join("last.png"), pixels, s.size);
            s.shots.push(last);
        }
        let memory = crate::resident() as f64 / 1048576.0;
        let _ = writeln!(report, "status: {status}");
        let _ = writeln!(report, "time: {}ms real, {}ms virtual", s.started.elapsed().as_millis(), s.clock / 1_000_000);
        let _ = writeln!(report, "memory: {memory:.1}MB");
        let _ = writeln!(report, "shots: {}", s.shots.join(" "));
        if !s.unsupported.is_empty() {
            let list: Vec<String> = s.unsupported.iter().map(|(n, c)| format!("{n} x{c}")).collect();
            let _ = writeln!(report, "unsupported: {}", list.join(", "));
        }
        let console = s.console.clone().unwrap_or_else(|| std::fs::read_to_string(s.disk.join("console.txt")).unwrap_or_default());
        if !console.is_empty() {
            let _ = write!(report, "console:\n{console}");
        }
    });
    print!("{report}");
    std::process::exit(code);
}

// ポインタのイベントを届ける
pub fn point(events: impl IntoIterator<Item = u64>) {
    host().pointers.extend(events);
}

// test.json を流した結果を、finish の報告に入れる。shots は (名前, 画素の幅・高さ・中身)
pub fn test_result(shots: &[(String, (usize, usize), &[u32])], console: String) {
    shared(|s| {
        for (name, size, pixels) in shots {
            let path = png(&s.out.join(format!("{name}.png")), pixels, *size);
            s.shots.push(path);
        }
        s.console = Some(console);
    });
}

// NTP サーバーに今の時刻（1970年からの ms）を聞く
fn network_time(server: &str) -> Option<u64> {
    const UNIX_EPOCH: u64 = 2_208_988_800; // 1900年1月1日から1970年1月1日までの秒数
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    socket.connect((server, 123)).ok()?;
    let mut msg = [0; 48];
    msg[0] = 4 << 3 | 3;
    socket.send(&msg).ok()?;
    socket.recv(&mut msg).ok().filter(|&len| len == msg.len())?;
    let word = |at: usize| u32::from_be_bytes(msg[at..at + 4].try_into().unwrap()) as u64;
    Some(word(40).checked_sub(UNIX_EPOCH)? * 1000 + (word(44) * 1000 >> 32))
}

// LAN のサービスを探している途中（kernel/src/net/mdns.rs）
struct Finding {
    socket: Option<UdpSocket>, // test.json を流すときは None
    started: u64,
    found: Vec<u8>,
}

impl Finding {
    fn start(name: &str, test: bool, now: u64) -> Option<Finding> {
        if test {
            return Some(Finding { socket: None, started: now, found: TEST_SERVICE.to_vec() });
        }
        let mut msg = vec![0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        for label in name.split('.') {
            msg.push(u8::try_from(label.len()).ok().filter(|len| (1..64).contains(len))?);
            msg.extend_from_slice(label.as_bytes());
        }
        msg.extend_from_slice(&[0, 0, 12, 0, 1]);
        let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
        socket.set_nonblocking(true).ok()?;
        socket.set_multicast_ttl_v4(255).ok()?;
        socket.send_to(&msg, ("224.0.0.251", 5353)).ok()?;
        Some(Finding { socket: Some(socket), started: now, found: Vec::new() })
    }

    fn collect(&mut self) {
        let mut msg = [0; 1500];
        while let Some((size, SocketAddr::V4(from))) = self.socket.as_ref().and_then(|socket| socket.recv_from(&mut msg).ok()) {
            self.found.extend_from_slice(&from.ip().octets());
            self.found.extend_from_slice(&(size as u16).to_le_bytes());
            self.found.extend_from_slice(&msg[..size]);
        }
    }
}

// dir の中のファイルの大きさの合計
fn used(dir: &Path) -> u64 {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| match e.metadata() {
        Ok(m) if m.is_dir() => used(&e.path()),
        Ok(m) => m.len(),
        Err(_) => 0,
    }).sum()
}

fn unsupported(name: String) -> u64 {
    if host().setup.browser {
        return ERROR;
    }
    shared(|s| *s.unsupported.entry(name).or_default() += 1);
    ERROR
}

impl Host {
    // app.json の ((min_width, min_height), (max_width, max_height))。0 は決めていない（kernel/src/user.rs の size_limits）
    fn size_limits(&self) -> ((usize, usize), (usize, usize)) {
        const SIZE_LIMITS: usize = 744;
        let at = |i: usize| self.setup.package.get(SIZE_LIMITS + 2 * i..SIZE_LIMITS + 2 * i + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as usize);
        ((at(0), at(1)), (at(2), at(3)))
    }

    fn set_size(&mut self, (width, height): (usize, usize)) {
        if (width, height) == self.setup.size {
            return;
        }
        let old = std::mem::replace(&mut self.pixels, vec![0xFFFFFF; width * height]);
        self.retired.push(old);
        self.setup.size = (width, height);
        let pixels = self.pixels.as_ptr() as usize;
        shared(|s| (s.pixels, s.size) = (pixels, (width, height)));
        if let Some(view) = &mut self.view {
            view.resize(&self.setup.name, (width, height));
        }
    }

    // 枠は AppKit が持つ（ファイルもフォントも使わない）
    fn bare(&self) -> bool {
        self.setup.browser && self.setup.disk.as_os_str().is_empty()
    }

    fn ticks(&self) -> u64 {
        if self.setup.browser || self.view.is_some() { self.started.elapsed().as_nanos() as u64 } else { self.clock }
    }

    // アプリが入力を待っている: 時間を進めて、手順を進める
    fn idle(&mut self) {
        if let Some(view) = &mut self.view {
            view.idle(&self.pixels, &mut self.keys, &mut self.pointers);
            self.clock = self.started.elapsed().as_nanos() as u64;
            shared(|s| s.clock = self.clock);
            return;
        }
        if !self.sockets.is_empty() {
            std::thread::sleep(Duration::from_nanos(STEP_NS)); // 通信のあいだは実際の時間に合わせる
        }
        self.clock += STEP_NS;
        shared(|s| s.clock = self.clock);
        while self.clock >= self.until {
            match self.steps.pop_front() {
                None if self.setup.test => self.until = u64::MAX, // webview::test が進める
                None => finish("ok", 0),
                Some(Step::Wait(ms)) => self.until = self.clock + ms * 1_000_000,
                Some(Step::Keys(codes)) => {
                    self.keys.extend(codes);
                    self.until = self.clock + SETTLE_MS * 1_000_000;
                }
                Some(Step::Pointer(events)) => {
                    self.pointers.extend(events);
                    self.until = self.clock + SETTLE_MS * 1_000_000;
                }
                Some(Step::Press(..)) => finish("error: click <selector> needs --test", 2),
                Some(Step::Shot(name)) => {
                    let path = png(&self.setup.out.join(format!("{name}.png")), &self.pixels, self.setup.size);
                    shared(|s| s.shots.push(path));
                }
            }
        }
    }

    // "usb1:" で始まれば --usb のフォルダ、ほかは <out>/disk
    // 仮の無線LAN。kingy と cafe につながる（kingy のパスワードは password）
    fn wifi_status(&self) -> String {
        const SCAN: u64 = 1_500_000_000;
        const CONNECT: u64 = 2_000_000_000;
        if self.setup.wifi == Wifi::None {
            return "none\n\n\n\n\n".into();
        }
        let (ssid, password) = &self.wifi;
        let firmware = self.setup.wifi != Wifi::NoFirmware;
        let (state, error) = match ssid.as_str() {
            "" => ("off", ""),
            _ if !firmware => ("failed", "firmware"),
            _ if self.ticks() < self.wifi_connect + CONNECT => ("connecting", ""),
            "kingy" if password != "password" => ("failed", "password"),
            "kingy" | "cafe" => ("connected", ""),
            _ => ("failed", "notFound"),
        };
        let scanning = firmware && self.wifi_scan.is_some_and(|start| self.ticks() < start + SCAN);
        let scan_error = if self.wifi_scan.is_some() && !firmware { "firmware" } else { "" };
        let networks = if firmware && self.wifi_scan.is_some() && !scanning { "42\tpassword\tkingy\n60\topen\tcafe\n71\tunsupported\toffice\n" } else { "" };
        format!("{state}\n{error}\n{ssid}\n{}\n{scan_error}\n{networks}", if scanning { "1" } else { "" })
    }

    // Mac のタイムゾーン（TZ か /etc/localtime）。SET_TIMEZONE で渡されたら、そちらを使う
    fn load_timezone(&mut self) {
        let mac = std::env::var("TZ").ok().map(|z| z.trim_start_matches(':').to_string()).filter(|z| !z.is_empty()).or_else(|| {
            let link = std::fs::read_link("/etc/localtime").ok()?;
            Some(link.to_string_lossy().split("zoneinfo/").nth(1)?.to_string())
        });
        self.timezone = mac.unwrap_or_else(|| "UTC".into());
    }

    fn on_disk(&self, path: &str) -> PathBuf {
        match (path.strip_prefix("usb1:"), &self.setup.usb) {
            (Some(rest), Some(usb)) => usb.join(rest.trim_start_matches('/')),
            (Some(_), None) => PathBuf::from("/nonexistent"),
            _ => self.setup.disk.join(path),
        }
    }

    // CALL: コネクタを別のプロセス（main.rs の --connector）で動かし、返事を待つ
    fn call(&self, name: &str, request: &[u8]) -> Option<Vec<u8>> {
        let (app, connector) = name.split_once('.')?;
        let package = self.read(&format!("apps/{app}"))?;
        let permissions = package::Package::open(&package)?.connector_permissions(connector)?;
        if permissions & !package::app_permissions(&self.setup.package) != 0 {
            return None;
        }
        let file = self.setup.out.join(format!("{app}.app"));
        std::fs::write(&file, package).ok()?;
        let mut child = Command::new(std::env::current_exe().ok()?)
            .arg("--connector").args([app, connector]).args([&file, &self.setup.disk]).args([self.setup.lang.to_string(), self.setup.disk_size.to_string(), self.setup.block.join(",")]).args(&self.setup.usb)
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().ok()?;
        child.stdin.take()?.write_all(request).ok()?;
        let output = child.wait_with_output().ok()?;
        output.status.success().then_some(output.stdout)
    }

    // アプリが書いてよい場所か。カーネルと同じく、apps/ は INSTALL_APP と REMOVE_APP だけが書く
    fn writable(&self, path: &str) -> Option<PathBuf> {
        if !path.starts_with("usb1:") {
            let mut parts = Vec::new();
            for name in path.split('/').filter(|name| !name.is_empty() && *name != ".") {
                if name == ".." {
                    parts.pop();
                } else {
                    parts.push(name);
                }
            }
            if parts.first().is_some_and(|dir| dir.eq_ignore_ascii_case("apps")) {
                return None;
            }
        }
        Some(self.on_disk(path))
    }

    // apps/<名前> はパッケージ、system/ の焼いたものは build/ から読む。ほかは <out>/disk
    fn source(&self, path: &str) -> Option<PathBuf> {
        let disk = self.on_disk(path);
        if disk.exists() {
            return Some(disk);
        }
        let root = &self.setup.root;
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        let path = match dir {
            "system/fonts" if name.ends_with(".ttf") => root.join("build/fonts").join(name),
            "system/fonts" | "system" => root.join("build").join(name),
            "system/media" => root.join("assets/kingygm").join(name),
            _ => return None,
        };
        path.exists().then_some(path)
    }

    fn read(&self, path: &str) -> Option<Vec<u8>> {
        if path == format!("apps/{}", self.setup.name) {
            return Some(self.setup.package.clone());
        }
        let source = self.source(path)?;
        if source.is_dir() {
            return None;
        }
        std::fs::read(source).ok()
    }

    fn read_at(&self, path: &str, offset: u64, buf: &mut [u8]) -> Option<usize> {
        let source = self.source(path).filter(|source| source.is_file());
        let Some(source) = source else {
            // パッケージ
            let data = self.read(path)?;
            let data = data.get(offset as usize..).unwrap_or(&[]);
            return Some(copy_out(data, buf).min(buf.len() as u64) as usize);
        };
        let mut file = std::fs::File::open(source).ok()?;
        file.seek(std::io::SeekFrom::Start(offset)).ok()?;
        let mut done = 0;
        while done < buf.len() {
            match file.read(&mut buf[done..]).ok()? {
                0 => break,
                n => done += n,
            }
        }
        Some(done)
    }

    fn list(&self, path: &str) -> Option<Vec<String>> {
        let mut names = Vec::new();
        let disk = self.on_disk(path);
        if !disk.is_dir() {
            return None;
        }
        for e in std::fs::read_dir(disk).ok()? {
            let e = e.ok()?;
            let dir = e.path().is_dir();
            names.push(format!("{}{}", e.file_name().to_string_lossy(), if dir { "/" } else { "" }));
        }
        if path == "apps" {
            names.push(self.setup.name.clone());
        }
        names.sort();
        Some(names)
    }

    // 辞書など、一度だけ読んで持っておくシステムのファイル
    fn shared(&mut self, path: &str) -> Option<&'static [u8]> {
        if let Some(data) = self.fonts.get(path) {
            return Some(data);
        }
        let data: &'static [u8] = Vec::leak(self.read(path)?);
        self.fonts.insert(path.to_string(), data);
        Some(data)
    }

    fn font(&mut self, name: &str) -> Option<&'static [u8]> {
        if let Some(data) = self.fonts.get(name) {
            return Some(data);
        }
        if self.bare() {
            return None; // WebTraveler uses Core Text directly.
        }
        let data = self.read(&format!("system/fonts/{name}"))?;
        let data: &'static [u8] = Vec::leak(data);
        self.fonts.insert(name.to_string(), data);
        Some(data)
    }
}

unsafe fn bytes<'a>(addr: u64, len: u64) -> &'a [u8] {
    if len == 0 { &[] } else { unsafe { std::slice::from_raw_parts(addr as *const u8, len as usize) } }
}

unsafe fn bytes_mut<'a>(addr: u64, len: u64) -> &'a mut [u8] {
    if len == 0 { &mut [] } else { unsafe { std::slice::from_raw_parts_mut(addr as *mut u8, len as usize) } }
}

unsafe fn path<'a>(addr: u64, len: u64) -> Option<&'a str> {
    let path = std::str::from_utf8(unsafe { bytes(addr, len) }).ok()?.trim_start_matches('/');
    (!path.split('/').any(|p| p == ".." || p == ".")).then_some(path)
}

fn copy_out(data: &[u8], buf: &mut [u8]) -> u64 {
    let n = data.len().min(buf.len());
    buf[..n].copy_from_slice(&data[..n]);
    data.len() as u64
}

#[unsafe(no_mangle)]
fn kingy_host_ticks() -> u64 {
    host().ticks()
}

#[unsafe(no_mangle)]
fn kingy_host_heap() -> (usize, usize) {
    // 空いた分は Mac に返っているので、伸ばした量も同じにする
    let used = crate::CUR.load(Relaxed);
    (used, used)
}

static VOLUME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(8);
static KEYBOARD: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static TOUCHPAD: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(5 | 1 << 16);
static REVISION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[unsafe(no_mangle)]
fn kingy_host_syscall(number: u64, a: [u64; 6]) -> u64 {
    let h = host();
    let (width, height) = h.setup.size;
    if matches!(number, 22 | 23 | 25 | 69 | 106 | 113) {
        REVISION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    unsafe {
        match number {
            86 => REVISION.load(std::sync::atomic::Ordering::Relaxed),
            88 => 0, // OVERLAY（ウィンドウがないので何もしない）
            89 => 1, // FOCUSED
            // アプリの起動はしないで、何を起動しようとしたかを報告に残す
            87 => {
                let name = String::from_utf8_lossy(bytes(a[0], a[1])).to_string();
                unsupported(format!("launch {name} {}", String::from_utf8_lossy(bytes(a[2], a[3]))));
                // 窓を開いたことにする（シェルのバーに出す）
                let task = h.next_task;
                h.next_task += 1;
                h.windows.push(Window { task, app: name, minimized: false });
                0
            }
            // RUN_FOLDER: LAUNCH と同じく、起動はしないで報告に残す
            107 => {
                unsupported(format!("run-folder {} permissions={}", String::from_utf8_lossy(bytes(a[0], a[1])), a[2]));
                0
            }
            93 => {
                // WINDOWS: いちばん手前の最小化していない窓が前面
                let top = h.windows.iter().rev().find(|w| !w.minimized).map(|w| w.task);
                let mut text = String::new();
                for w in &h.windows {
                    let flags = [(top == Some(w.task), "ft"), (w.minimized, "m")].iter().filter(|(on, _)| *on).map(|(_, f)| *f).collect::<String>();
                    text.push_str(&format!("{}\t{}\t{flags}\t{}\n", w.task, w.app, h.setup.size.0 * 4 / 5));
                }
                copy_out(text.as_bytes(), bytes_mut(a[0], a[1]))
            }
            100 | 101 => {
                // FRAME・FRAME_STYLE: 渡された絵を、デスクトップの色に重ねて出力フォルダに残す
                let (data, width) = (bytes(a[1], a[2]), a[3] as usize);
                if width == 0 || data.len() % (4 * width) != 0 {
                    return ERROR;
                }
                let pixels: Vec<u32> = data
                    .chunks_exact(4)
                    .map(|p| {
                        let mix = |c: u8, under: u32| (u32::from(c) * u32::from(p[3]) + under * (255 - u32::from(p[3]))) / 255;
                        mix(p[0], 0x3A) << 16 | mix(p[1], 0x6E) << 8 | mix(p[2], 0xA5)
                    })
                    .collect();
                let name = if number == 100 { format!("frame-{}.png", a[0]) } else { String::from("buttons.png") };
                png(&h.setup.out.join(name), &pixels, (width, data.len() / 4 / width));
                0
            }
            94 => {
                // WINDOW: 0 前に出す、1 最小化、2 閉じる
                let Some(i) = h.windows.iter().position(|w| w.task == a[0]) else { return if a[1] == 0 { 0 } else { ERROR } };
                match a[1] {
                    0 => {
                        let mut w = h.windows.remove(i);
                        w.minimized = false;
                        h.windows.push(w);
                    }
                    1 => h.windows[i].minimized = true,
                    2 => {
                        h.windows.remove(i);
                    }
                    _ => return ERROR,
                }
                0
            }
            95 | 111 => {
                // APPS・OPENERS: webapps/ のアプリ
                let (extension, addr, len) = if number == 111 { (bytes(a[0], a[1]), a[2], a[3]) } else { (&[][..], a[0], a[1]) };
                let mut text = String::new();
                let mut names: Vec<_> = std::fs::read_dir(h.setup.root.join("webapps")).into_iter().flatten().flatten().map(|e| e.path()).collect();
                names.sort();
                for dir in names {
                    let Ok(json) = std::fs::read_to_string(dir.join("app.json")) else { continue };
                    let listed = if number == 111 {
                        let types = package::json::parse(&json).ok();
                        let types = types.as_ref().and_then(|json| json.get("file_types"));
                        matches!(types, Some(package::json::Json::Arr(list)) if list.iter().any(|v| v.as_str().is_some_and(|v| v.as_bytes() == extension)))
                    } else {
                        !json.contains("\"visible\": false")
                    };
                    if !listed {
                        continue;
                    }
                    let lang = if h.setup.lang == 1 { "\"ja\"" } else { "\"en\"" };
                    let title = json.split(lang).nth(1).and_then(|rest| rest.split('"').nth(1)).unwrap_or("");
                    let name = dir.file_name().unwrap().to_string_lossy().to_string();
                    text.push_str(&format!("{name}\t{title}\n"));
                }
                copy_out(text.as_bytes(), bytes_mut(addr, len))
            }
            96 | 110 => 0, // RESERVE_AREA, SCREENSHOT
            97 if h.setup.connections => 1 | 2 << 2 | 1 << 4, // NET_LIGHTS（3 本。1 本は送受信中）
            97 => 0,
            122 if h.setup.connections => copy_out(b"webtraveler\t49153\t93.184.215.14\t443\nwebtraveler\t49154\t151.101.1.140\t443\nchat\t49160\t160.79.104.10\t443\n", bytes_mut(a[0], a[1])), // CONNECTIONS
            122 => 0,
            98 if h.setup.battery => 204 << 16 | 1 << 9 | 62, // BATTERY（62%、残り 204 分）
            98 => 0,
            59 => unsupported(format!("power {}", a[0])),
            105 => 0,                                   // APPEARANCE: default theme without a running desktop
            104 => unsupported("restart shell".into()), // RESTART_SHELL
            1 => {
                if !h.setup.browser {
                    h.log.push_str(&String::from_utf8_lossy(bytes(a[0], a[1])));
                }
                0
            }
            6 => match h.keys.pop_front() {
                Some(code) => code as u64,
                None => {
                    if !h.setup.browser && h.pointers.is_empty() {
                        h.idle();
                    }
                    ERROR
                }
            },
            8 => {
                let Ok(name) = std::str::from_utf8(bytes(a[0], a[1])) else { return ERROR };
                if h.setup.block.iter().any(|b| name.strip_suffix(b.as_str()).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))) {
                    return 0x1_0000_0008;
                }
                let ip = (name, 0).to_socket_addrs().ok().and_then(|mut addrs| addrs.find_map(|a| match a.ip() {
                    std::net::IpAddr::V4(ip) => Some(ip),
                    _ => None,
                }));
                ip.map_or(0x1_0000_0008, |ip| u32::from(ip) as u64)
            }
            9 => {
                let addr = (std::net::Ipv4Addr::from(a[0] as u32), a[1] as u16).into();
                match TcpStream::connect_timeout(&addr, Duration::from_secs(10)) {
                    Ok(stream) => {
                        if h.setup.browser {
                            let timeout = Some(Duration::from_secs(10));
                            if stream.set_read_timeout(timeout).and_then(|()| stream.set_write_timeout(timeout)).is_err() {
                                return ERROR;
                            }
                        }
                        let _ = stream.set_nodelay(true);
                        let handle = h.next_socket;
                        h.next_socket += 1;
                        h.sockets.insert(handle, stream);
                        handle
                    }
                    Err(_) => ERROR,
                }
            }
            10 => match h.sockets.get_mut(&a[0]) {
                Some(stream) if a[3] != 0 => match stream.set_nonblocking(true).and_then(|()| stream.write(bytes(a[1], a[2]))) {
                    Ok(n) => n as u64,
                    Err(e) if e.kind() == ErrorKind::WouldBlock => 0,
                    Err(_) => ERROR,
                },
                Some(stream) => stream.set_nonblocking(false).and_then(|()| stream.write_all(bytes(a[1], a[2]))).map_or(ERROR, |()| a[2]),
                None => ERROR,
            },
            11 => match h.sockets.get_mut(&a[0]) {
                Some(stream) => {
                    let _ = stream.set_nonblocking(a[3] != 0);
                    match stream.read(bytes_mut(a[1], a[2])) {
                        Ok(n) => n as u64,
                        Err(e) if a[3] != 0 && e.kind() == ErrorKind::WouldBlock => NOT_YET,
                        Err(_) => ERROR,
                    }
                }
                None => ERROR,
            },
            12 => {
                h.sockets.remove(&a[0]);
                0
            }
            13 => (width as u64) << 32 | height as u64,
            14 if a[0] != 0 => h.clock_changes,
            14 => h.epoch.wrapping_add(h.ticks() / 1_000_000_000),
            118 => {
                // SET_TIME。このアプリの時計だけを変える
                if !(946_684_800..4_102_444_800).contains(&a[0]) {
                    return ERROR;
                }
                h.epoch = a[0].wrapping_sub(h.ticks() / 1_000_000_000);
                h.clock_changes += 1;
                0
            }
            121 if h.setup.test => {
                // NETWORK_TIME。test.json を流すときは、決まった時刻を返す
                const WAIT: u64 = 200_000_000;
                let now = h.ticks();
                if now < *h.time_asked.get_or_insert(now) + WAIT {
                    return NOT_YET;
                }
                h.time_asked = None;
                TEST_NETWORK_TIME
            }
            129 => {
                // FIND_SERVICES
                const LISTEN: u64 = 3_000_000_000;
                const KEEP: u64 = 1_000_000_000;
                let now = h.ticks();
                if h.finding.as_ref().is_none_or(|finding| now >= finding.started + LISTEN + KEEP) {
                    h.finding = std::str::from_utf8(bytes(a[0], a[1])).ok().and_then(|name| Finding::start(name, h.setup.test, now));
                }
                let Some(finding) = &mut h.finding else { return ERROR };
                if now < finding.started + LISTEN {
                    finding.collect();
                    return NOT_YET;
                }
                match bytes_mut(a[2], a[3]).get_mut(..finding.found.len()) {
                    Some(buf) => {
                        buf.copy_from_slice(&finding.found);
                        finding.found.len() as u64
                    }
                    None => ERROR,
                }
            }
            121 => std::str::from_utf8(bytes(a[0], a[1])).ok().and_then(network_time).unwrap_or(ERROR),
            15 => {
                if let Some(entropy) = &mut h.entropy {
                    return entropy.read_exact(bytes_mut(a[0], a[1])).map_or(ERROR, |()| 0);
                }
                for b in bytes_mut(a[0], a[1]) {
                    h.rng ^= h.rng << 13;
                    h.rng ^= h.rng >> 7;
                    h.rng ^= h.rng << 17;
                    *b = h.rng as u8;
                }
                0
            }
            18 | 19 | 39 => 0, // BEGIN_FRAME, PRESENT_FRAME, PRESENT
            21..=25 | 38 if h.bare() => ERROR,
            // 大きさだけを聞かれたら、中身は読まない
            21 if a[3] == 0 && let Some(size) = path(a[0], a[1]).and_then(|p| h.source(p)).and_then(|p| p.metadata().ok()).filter(|m| m.is_file()) => size.len(),
            21 => match path(a[0], a[1]).and_then(|p| h.read(p)) {
                Some(data) => copy_out(&data, bytes_mut(a[2], a[3])),
                None => ERROR,
            },
            74 => path(a[0], a[1]).and_then(|p| h.read_at(p, a[4], bytes_mut(a[2], a[3]))).map_or(ERROR, |size| size as u64),
            22 => {
                let Some(target) = path(a[0], a[1]).and_then(|p| h.writable(p)) else { return ERROR };
                if !target.parent().is_some_and(Path::is_dir) || target.is_dir() {
                    return ERROR;
                }
                std::fs::write(target, bytes(a[2], a[3])).map_or(ERROR, |()| 0)
            }
            // ファイルの後ろに書き足す。ファイルはあること
            106 if h.bare() => ERROR,
            106 => {
                let Some(target) = path(a[0], a[1]).and_then(|p| h.writable(p)) else { return ERROR };
                if !target.is_file() {
                    return ERROR;
                }
                std::fs::OpenOptions::new().append(true).open(target).and_then(|mut f| std::io::Write::write_all(&mut f, bytes(a[2], a[3]))).map_or(ERROR, |()| 0)
            }
            // ファイルか、空のディレクトリを消す
            23 => path(a[0], a[1]).and_then(|p| h.writable(p)).and_then(|p| std::fs::remove_file(&p).or_else(|_| std::fs::remove_dir(&p)).ok()).map_or(ERROR, |()| 0),
            // ファイルを移す。同じ USB メモリの中だけ
            113 => {
                let (Some(from), Some(to)) = (path(a[0], a[1]), path(a[2], a[3])) else { return ERROR };
                if from.split_once(':').map(|p| p.0) != to.split_once(':').map(|p| p.0) || from == to {
                    return ERROR;
                }
                let (Some(from), Some(to)) = (h.writable(from), h.writable(to)) else { return ERROR };
                if !from.is_file() || to.is_dir() {
                    return ERROR;
                }
                std::fs::rename(from, to).map_or(ERROR, |()| 0)
            }
            24 => match path(a[0], a[1]).and_then(|p| h.list(p)) {
                Some(names) => {
                    let buf = bytes_mut(a[2], a[3]);
                    let mut used = 0;
                    for name in names {
                        let end = used + name.len() + 1;
                        if end > buf.len() {
                            break;
                        }
                        buf[used..end - 1].copy_from_slice(name.as_bytes());
                        buf[end - 1] = b'\n';
                        used = end;
                    }
                    used as u64
                }
                None => ERROR,
            },
            25 => path(a[0], a[1]).and_then(|p| h.writable(p)).and_then(|p| std::fs::create_dir(p).ok()).map_or(ERROR, |()| 0),
            28 => h.setup.scale << 32 | (width as u64) << 16 | height as u64,
            32 => {
                // MEMORY: ページ数で返す。test.json を流すときは、時刻と同じく決まった量にする
                let used = if h.setup.test { TEST_MEMORY } else { (crate::resident() as u64).min(TOTAL_MEMORY) };
                (used / crate::PAGE as u64) << 32 | TOTAL_MEMORY / crate::PAGE as u64
            }
            70 => crate::reserve(a[0] as usize).map_or(ERROR, |addr| addr as u64), // RESERVE（文の変換の作業領域）
            72 => if crate::discard(a[0] as usize, a[1] as usize) { 0 } else { ERROR },
            33 => h.setup.lang,
            35 => 1_000_000_000,
            38 => {
                let info = bytes_mut(a[0], 40);
                let values = [h.pixels.as_mut_ptr() as u64, width as u64, height as u64, h.setup.scale, width as u64];
                for (slot, v) in info.chunks_exact_mut(8).zip(values) {
                    slot.copy_from_slice(&v.to_le_bytes());
                }
                0
            }
            40..=42 => ERROR, // 音はない
            63 => {
                // RESIZE_WINDOW: 枠はないので、窓の大きさがそのまま画面の大きさ。app.json の min・max に収める
                let ((min_w, min_h), (max_w, max_h)) = h.size_limits();
                let fit = |v: u64, min: usize, max: usize| (v.min(u32::MAX as u64) as usize).max(min.max(1)).min(if max == 0 { usize::MAX } else { max });
                let size = (fit(a[0], min_w, max_w), fit(a[1], min_h, max_h));
                h.set_size(size);
                (size.0 as u64) << 32 | size.1 as u64
            }
            75 | 79 | 80 => ERROR, // 子のタスクは作れない（webview は同じプロセスでページを動かす）
            62 => (width as u64) << 32 | height as u64,
            29 => {
                // RESOLUTIONS: 今の大きさと、よくある大きさ
                let list = [(1920, 1080), (1280, 800), (1024, 768), (800, 600), (width as u16, height as u16)];
                let mut out = Vec::new();
                for (w, h) in list {
                    if !out.contains(&(w, h)) {
                        out.push((w, h));
                    }
                }
                let buf = bytes_mut(a[0], a[1]);
                let mut count = 0;
                for ((w, h), slot) in out.into_iter().zip(buf.chunks_exact_mut(4)) {
                    slot[..2].copy_from_slice(&w.to_le_bytes());
                    slot[2..].copy_from_slice(&h.to_le_bytes());
                    count += 1;
                }
                count
            }
            81 => copy_out(h.timezone.as_bytes(), bytes_mut(a[0], a[1])), // TIMEZONE
            82 => {
                // SET_TIMEZONE
                match std::str::from_utf8(bytes(a[0], a[1])) {
                    Ok("") => h.load_timezone(),
                    Ok(name) => h.timezone = name.to_string(),
                    Err(_) => return ERROR,
                }
                h.clock_changes += 1;
                0
            }
            83 => copy_out(h.wifi_status().as_bytes(), bytes_mut(a[0], a[1])), // WIFI_STATUS
            84 | 85 if h.setup.wifi == Wifi::None => ERROR,
            84 => {
                h.wifi_scan = Some(h.ticks()); // WIFI_SCAN
                0
            }
            85 => {
                // SET_WIFI
                h.wifi = (String::from_utf8_lossy(bytes(a[0], a[1])).into(), String::from_utf8_lossy(bytes(a[2], a[3])).into());
                h.wifi_connect = h.ticks();
                0
            }
            34 if a[0] > 1 => ERROR,
            34 => {
                h.setup.lang = a[0]; // SET_LANGUAGE
                0
            }
            30 | 48 | 69 => 0, // SET_DISPLAY, SET_IME, APPLY_WALLPAPER（画面と背景は変えない）
            44 => VOLUME.load(Relaxed) | 16 << 8,
            45 => {
                VOLUME.store(a[0].min(16), Relaxed);
                0
            }
            115 if !h.setup.touchpad => 0, // TOUCHPAD
            115 => TOUCHPAD.load(Relaxed) | 9 << 8 | 1 << 17,
            116 => {
                // SET_TOUCHPAD
                TOUCHPAD.store(a[0].clamp(1, 9) | u64::from(a[1] != 0) << 16, Relaxed);
                0
            }
            119 => KEYBOARD.load(Relaxed), // KEYBOARD
            120 => {
                KEYBOARD.store(u64::from(a[1] != 0) << 1 | u64::from(a[0] != 0), Relaxed); // SET_KEYBOARD
                0
            }
            46 => (used(&h.setup.disk) / 512) << 32 | h.setup.disk_size / 512, // DISK_USAGE
            54 => h.view.as_ref().is_some_and(|v| !v.is_open()) as u64, // POLL_CLOSE_REQUEST
            55 => 0, // POLL_CLICK
            56 => h.pointers.pop_front().unwrap_or(0),
            57 => copy_out(h.setup.name.as_bytes(), bytes_mut(a[0], a[1])),
            65 => {
                // SYSTEM_INFO。バージョンは環境変数 KINGY_VERSION（なければリリース以外）
                let version = std::env::var("KINGY_VERSION").unwrap_or_default();
                let info = format!("apprun CPU\nxHCI (USB 3.0)\napprun sound\napprun network\n10.0.2.15\n2612151200\n{version}");
                copy_out(info.as_bytes(), bytes_mut(a[0], a[1]))
            }
            58 => copy_out(&h.setup.package, bytes_mut(a[0], a[1])),
            66 => {
                if a[3] == 0 {
                    h.clipboard = Default::default();
                }
                h.clipboard[a[2] as usize] = bytes(a[0], a[1]).to_vec();
                0
            }
            67 => copy_out(&h.clipboard[a[2] as usize], bytes_mut(a[0], a[1])),
            68 => {
                // DRIVES
                let line = match (&h.setup.usb, a[2]) {
                    (None, _) => String::new(),
                    (Some(_), 0) => format!("usb1:\t{}\n", h.usb_label),
                    (Some(_), _) => format!("usb1:\t{}\tapprun USB\t{USB_SIZE}\n", h.usb_label),
                };
                copy_out(line.as_bytes(), bytes_mut(a[0], a[1]))
            }
            112 => {
                // FORMAT_DRIVE。ユーザーが許したものとして、test.json の USB メモリだけを空にする（--usb のフォルダは消さない）
                let label = String::from_utf8_lossy(bytes(a[2], a[3]));
                let Some(usb) = h.setup.usb.as_ref().filter(|_| bytes(a[0], a[1]) == b"usb1:") else { return ERROR };
                if label.len() > 11 || label.starts_with(' ') || !label.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'_' | b'-')) {
                    return ERROR;
                }
                if !h.setup.test {
                    return 2;
                }
                if std::fs::remove_dir_all(usb).and_then(|()| std::fs::create_dir(usb)).is_err() {
                    return 3;
                }
                h.usb_label = label.to_ascii_uppercase();
                0
            }
            60 if h.bare() => (kingy::Permission::External as u8 & h.kept) as u64,
            60 if h.setup.browser => (0x87 & h.kept) as u64,
            60 => {
                let update = if h.setup.name == "sysinfo" { 8 } else { 0 }; // 更新アプリ
                ((h.setup.package.get(16).copied().unwrap_or(0) & 7 | 0x80 | update) & h.kept) as u64
            }
            // LOG: システムログの代わりに標準エラーに出す
            109 => {
                eprintln!("{}: {}", h.setup.name, String::from_utf8_lossy(bytes(a[0], a[1])).lines().next().unwrap_or(""));
                0
            }
            // DROP_PERMISSIONS
            108 => {
                h.kept &= a[0] as u8;
                kingy_host_syscall(60, a)
            }
            53 => unsupported(String::from("apply_update")),
            114 => unsupported(String::from("restart_installer")),
            // INSTALL_APP・REMOVE_APP は、ユーザーが許したものとして <out>/disk/apps/ に書く
            102 => {
                let (name, data) = (String::from_utf8_lossy(bytes(a[0], a[1])), bytes(a[2], a[3]));
                if !data.starts_with(b"KNGY") || name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')) {
                    return ERROR;
                }
                std::fs::write(h.setup.disk.join("apps").join(&*name), data).map_or(ERROR, |()| 0)
            }
            103 => std::fs::remove_file(h.setup.disk.join("apps").join(&*String::from_utf8_lossy(bytes(a[0], a[1])))).map_or(ERROR, |()| 0),
            47 => {
                // DICTIONARY（kind 0 は語の辞書、1 は文の変換の辞書、2 は言語モデル）。フォントと同じく一度だけ読んで持っておく
                let name = match a[0] { 0 => "system/dict.txt", 1 => "system/sentdict.bin", 2 => "system/lm.bin", _ => return ERROR };
                match h.shared(name) {
                    Some(data) => {
                        bytes_mut(a[1], 8).copy_from_slice(&(data.len() as u64).to_le_bytes());
                        data.as_ptr() as u64
                    }
                    None => ERROR,
                }
            }
            99 => copy_out(&h.read("system/config/userdict.txt").unwrap_or_default(), bytes_mut(a[0], a[1])), // USER_DICTIONARY
            61 => {
                let Ok(name) = std::str::from_utf8(bytes(a[0], a[1])) else { return ERROR };
                match h.font(name) {
                    Some(data) => {
                        bytes_mut(a[2], 8).copy_from_slice(&(data.len() as u64).to_le_bytes());
                        data.as_ptr() as u64
                    }
                    None => ERROR,
                }
            }
            EXIT if h.setup.browser => std::process::exit(a[0] as i32),
            EXIT => finish(&format!("exit {}", a[0]), if a[0] == 0 { 0 } else { 1 }),
            26 => {
                let name = String::from_utf8_lossy(bytes(a[0], a[1]));
                match h.call(&name, bytes(a[2], a[3])) {
                    Some(reply) => copy_out(&reply, bytes_mut(a[4], a[5])),
                    None => unsupported(format!("call {name}")),
                }
            }
            _ => unsupported(format!("syscall {number}")),
        }
    }
}
