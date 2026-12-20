// 無線LAN。USB メモリの system/config/wifi.ini に書かれたネットワークにつなぐ
//
//   ssid=kingy
//   password=...
//
// 探すのもつなぐのも時間がかかるので、専用のタスク（process::spawn_worker）でする。アプリは頼んで、様子を見にくる
use crate::{config, disk, launcher, log, process, timer};
use driver::abi::WifiOps;
pub use driver::{Network, Security, WifiError as Error};

const CONFIG: &[u8] = b"system/config/wifi.ini";
const MAX_NETWORKS: usize = 32;
const RETRY: u64 = 30_000; // つなげなかったとき、次に試すまでの時間（ms）

#[derive(Clone, Copy, PartialEq)]
enum State {
    Off, // 設定がない
    Connecting,
    Connected,
    Failed(Error),
}

static mut DEVICE: Option<&'static WifiOps> = None;
static mut NAME: &[u8] = b"";
static mut STATE: State = State::Off;
static mut RETRY_AT: u64 = 0;
static mut SSID: [u8; 32] = [0; 32]; // 設定にある名前
static mut SSID_LEN: usize = 0;
static mut NETWORKS: [Network; MAX_NETWORKS] = [Network::EMPTY; MAX_NETWORKS];
static mut COUNT: usize = 0;
static mut FOUND: [Network; MAX_NETWORKS] = [Network::EMPTY; MAX_NETWORKS]; // 探している途中のもの
static mut FOUND_COUNT: usize = 0;
static mut SCAN_ERROR: Option<Error> = None;

// 頼まれていること
static mut CONNECT: bool = false;
static mut SCAN: bool = false;
static mut JOINED: bool = false; // 今の設定でつながったことがある
static mut WORKING: bool = false; // 専用のタスクが動いている

pub fn register(device: &'static WifiOps, name: &'static [u8]) {
    unsafe {
        DEVICE = Some(device);
        NAME = name;
    }
}

fn device() -> Option<&'static WifiOps> {
    unsafe { DEVICE }
}

// wifi.ini を読み直して、そのとおりにつなぐ（設定がなければ切る）。機器がなければ false
pub fn connect() -> bool {
    if device().is_none() {
        return false;
    }
    unsafe { JOINED = false };
    reconnect();
    true
}

fn reconnect() {
    unsafe {
        CONNECT = true;
        STATE = State::Connecting;
    }
}

// まわりのネットワークを探す。機器がなければ false
pub fn scan() -> bool {
    if device().is_none() {
        return false;
    }
    unsafe { SCAN = true };
    true
}

// ホームの繰り返しから呼ばれる。頼まれたことがあれば専用のタスクを動かす（割り込みを止めた状態で呼ぶ）
pub fn poll() {
    unsafe {
        if WORKING {
            return;
        }
        let Some(device) = device() else {
            return;
        };
        match STATE {
            State::Connected if !device.net().link_up() => {
                reconnect(); // 切れた
            }
            // パスワードは、一度つながっていれば合っているはずなので試し直す
            State::Failed(error) if error != Error::NoFirmware && (error != Error::Password || JOINED) && timer::ticks() >= RETRY_AT => {
                reconnect();
            }
            _ => {}
        }
        if CONNECT || SCAN {
            WORKING = process::spawn_worker(work);
        }
    }
}

extern "C" fn work() {
    unsafe {
        while CONNECT || SCAN {
            if core::mem::take(&mut *(&raw mut CONNECT)) {
                apply();
            } else {
                search();
                SCAN = false;
            }
        }
        WORKING = false;
    }
}

fn apply() {
    let Some(device) = device() else {
        return;
    };
    super::detach_wifi();
    let mut text = [0u8; 256];
    let text = launcher::fs().and_then(|fs| disk::locked(|| config::read(fs, CONFIG, &mut text))).unwrap_or(b"");
    let ssid = config::exact(text, b"ssid").filter(|ssid| ssid.len() <= 32).unwrap_or(b"");
    let password = config::exact(text, b"password").unwrap_or(b"");
    unsafe {
        SSID[..ssid.len()].copy_from_slice(ssid);
        SSID_LEN = ssid.len();
    }
    if ssid.is_empty() {
        device.disconnect();
        unsafe { STATE = State::Off };
        return;
    }
    unsafe { STATE = State::Connecting };
    let result = device.connect(ssid, password);
    if let Err(error) = result {
        write_log(b"connect", error);
    }
    unsafe {
        STATE = match result {
            Ok(()) => State::Connected,
            Err(error) => State::Failed(error),
        };
        RETRY_AT = timer::ticks() + RETRY;
        if result.is_ok() {
            JOINED = true;
            super::attach_wifi(device.net(), NAME);
        }
    }
}

fn search() {
    let Some(device) = device() else {
        return;
    };
    unsafe { FOUND_COUNT = 0 };
    let result = device.scan();
    if let Err(error) = result {
        write_log(b"scan", error);
    }
    unsafe {
        NETWORKS = FOUND;
        COUNT = FOUND_COUNT;
        SCAN_ERROR = result.err();
    }
}

// 探している間に見つけるたびに、機器が呼ぶ。強い順に並べて、同じ名前のアクセスポイントは一番強いものだけを残す
pub fn found(network: Network) {
    if core::str::from_utf8(network.ssid()).map_or(true, |ssid| ssid.is_empty() || ssid.chars().any(char::is_control)) {
        return; // 名前を隠しているか、画面に出せない
    }
    unsafe {
        let list = &mut *(&raw mut FOUND);
        let mut at = match list[..FOUND_COUNT].iter().position(|known| known.ssid() == network.ssid()) {
            Some(known) if list[known].signal < network.signal => known,
            None if FOUND_COUNT < MAX_NETWORKS => {
                FOUND_COUNT += 1;
                FOUND_COUNT - 1
            }
            _ => return,
        };
        while at > 0 && list[at - 1].signal < network.signal {
            list[at] = list[at - 1];
            at -= 1;
        }
        list[at] = network;
    }
}

fn write_log(what: &[u8], error: Error) {
    let reason = if let Error::Device(reason) = error { reason } else { code(error) };
    log::line(&[log::Part::Text(b"wifi: "), log::Part::Text(what), log::Part::Text(b" failed: "), log::Part::Text(reason)]);
}

fn code(error: Error) -> &'static [u8] {
    match error {
        Error::NoFirmware => b"firmware",
        Error::NotFound => b"notFound",
        Error::Password => b"password",
        Error::Device(_) => b"device",
    }
}

// 今の様子を out に1行ずつ渡す
//   状態（none off connecting connected failed） / つなげなかった理由 / 設定にある名前 / 探しているか（1 か空） / 探せなかった理由
//   そのあとに、見つけたネットワーク: 強さ（dBm）の絶対値 TAB 暗号（open password unsupported） TAB 名前
pub fn status(mut out: impl FnMut(&[u8])) {
    unsafe {
        if device().is_none() {
            return out(b"none\n\n\n\n\n");
        }
        let (state, error): (&[u8], &[u8]) = match STATE {
            State::Off => (b"off", b""),
            State::Connecting => (b"connecting", b""),
            State::Connected => (b"connected", b""),
            State::Failed(error) => (b"failed", code(error)),
        };
        let scanning: &[u8] = if SCAN { b"1" } else { b"" };
        let scan_error = SCAN_ERROR.map_or(&b""[..], code);
        for part in [state, b"\n", error, b"\n", &(&*(&raw const SSID))[..SSID_LEN], b"\n", scanning, b"\n", scan_error, b"\n"] {
            out(part);
        }
        for network in &(&*(&raw const NETWORKS))[..COUNT] {
            let signal = network.signal.unsigned_abs().min(99) as u8;
            let security: &[u8] = match network.security {
                Security::Open => b"\topen\t",
                Security::Password => b"\tpassword\t",
                Security::Unsupported => b"\tunsupported\t",
            };
            for part in [&[b'0' + signal / 10, b'0' + signal % 10], security, network.ssid(), b"\n"] {
                out(part);
            }
        }
    }
}
