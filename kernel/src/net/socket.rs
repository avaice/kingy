// アプリからネットワークを使うための入口（システムコールから呼ばれる）
//   システムコールは割り込みを止めた状態で来るが、時計も受信もタイマー割り込みで進む。
//   そこで、ネットワークを使う間だけ割り込みを受け付ける。その間も他のアプリは動ける
//   DHCP は UDP の窓口（1つしかない）を使うので、BUSY で順番待ちする。
//   DNS の問い合わせは同時に進む。TCP の接続は番号ごとに持ち主（OWNERS）のタスクだけが使う
use super::{Ip, dhcp, dns, mdns, ntp, tcp};
use crate::{lock, process, timer};
pub use tcp::Recv;

pub const TIMEOUT: u64 = 10_000; // 受信や、送信バッファの空きを待つ時間（ms）

const RESOLVE_TIMEOUT: u64 = 12_000; // 名前を調べ終わるのを待つ時間の上限（ms）。ふつうは dns.rs が先に諦める
const KEEP_FAILED: u64 = 3000; // DHCP の失敗を、待たずに聞いた側へ伝えられるように覚えておく時間（ms）

#[derive(Clone, Copy)]
#[repr(u64)]
pub enum ResolveError {
    NoDevice = 0x1_0000_0000,
    LinkDown,
    DhcpFailed,
    NoDnsServer,
    DhcpSend,
    DhcpNoOffer,
    DhcpNoAck,
    DhcpRejected,
    DnsFailed,
    DhcpNoEthernetTx,
    DhcpNoEthernetRx,
    DhcpInvalidOffer,
    DhcpTrafficWithoutOffer,
}

impl ResolveError {
    pub fn code(self, detail: u64, frame_diagnostics: bool) -> u64 {
        let error = match self {
            Self::DhcpNoEthernetTx | Self::DhcpNoEthernetRx | Self::DhcpInvalidOffer | Self::DhcpTrafficWithoutOffer
                if !frame_diagnostics || detail != 2 => Self::DhcpNoOffer,
            _ => self,
        };
        match detail {
            1 => match error {
                Self::DhcpSend | Self::DhcpNoOffer | Self::DhcpNoAck | Self::DhcpRejected => Self::DhcpFailed as u64,
                Self::DnsFailed => u64::MAX,
                _ => error as u64,
            },
            2 => error as u64,
            _ => u64::MAX,
        }
    }
}

impl From<dhcp::Error> for ResolveError {
    fn from(error: dhcp::Error) -> Self {
        match error {
            dhcp::Error::Send => Self::DhcpSend,
            dhcp::Error::NoOffer => Self::DhcpNoOffer,
            dhcp::Error::NoAck => Self::DhcpNoAck,
            dhcp::Error::Rejected => Self::DhcpRejected,
            dhcp::Error::NoEthernetTx => Self::DhcpNoEthernetTx,
            dhcp::Error::NoEthernetRx => Self::DhcpNoEthernetRx,
            dhcp::Error::InvalidOffer => Self::DhcpInvalidOffer,
            dhcp::Error::TrafficWithoutOffer => Self::DhcpTrafficWithoutOffer,
        }
    }
}

static mut BUSY: bool = false; // DHCP のやりとりの途中
static mut JOINING: bool = false; // 待たない呼び出しのために、IPアドレスをもらっている途中（join）
static mut JOIN_FAILED: Option<(dhcp::Error, u64)> = None; // もらえなかった理由と、それを忘れる時刻
static mut NETWORK: u32 = 0; // 別のネットワークに移るたびに変わる番号
static mut OWNERS: [Option<usize>; tcp::MAX] = [None; tcp::MAX]; // TCP の接続ごとの、使っているタスク
static mut APPS: [usize; tcp::MAX] = [0; tcp::MAX]; // TCP の接続ごとの、つないだアプリ（launcher の何番目か）。閉じた後、残りを送っている間も使う

fn owners() -> &'static mut [Option<usize>; tcp::MAX] {
    unsafe { &mut *(&raw mut OWNERS) }
}

fn locked<T>(f: impl FnOnce() -> T) -> T {
    unsafe {
        while BUSY {
            lock::leave_and_halt(); // 使っているタスクに順番を譲る
            lock::enter();
        }
        BUSY = true;
        let result = lock::without(f);
        BUSY = false;
        result
    }
}

// IPアドレスがまだなければ DHCP でもらう
fn up() -> Result<(), dhcp::Error> {
    if super::config().ip == [0; 4] {
        dhcp::run()?;
    }
    Ok(())
}

// IPアドレスがまだなければ、別のタスクでもらい始める（待たない）。もう使えるなら true
fn join() -> Result<bool, dhcp::Error> {
    unsafe {
        if super::config().ip != [0; 4] {
            return Ok(true);
        }
        if JOINING {
            return Ok(false);
        }
        if let Some((error, _)) = JOIN_FAILED.filter(|(_, until)| timer::ticks() < *until) {
            return Err(error);
        }
        JOIN_FAILED = None;
        JOINING = process::spawn_worker(run_join);
        Ok(false)
    }
}

extern "C" fn run_join() {
    unsafe {
        let network = NETWORK;
        let result = locked(up);
        if network == NETWORK {
            JOIN_FAILED = result.err().map(|error| (error, timer::ticks() + KEEP_FAILED));
        }
        JOINING = false;
        process::wake_all();
    }
}

// 別のネットワークに移ったら、前のネットワークでの失敗を忘れる（割り込みを止めた状態で呼ぶ）
pub fn forget() {
    unsafe {
        JOIN_FAILED = None;
        NETWORK = NETWORK.wrapping_add(1);
    }
}

pub fn joining() -> bool {
    unsafe { JOINING }
}

fn link() -> Result<(), ResolveError> {
    if super::link_up().ok_or(ResolveError::NoDevice)? { Ok(()) } else { Err(ResolveError::LinkDown) }
}

// id の接続に動きがあった（割り込みを止めた状態で呼ぶ）
pub fn wake(id: usize) {
    if let Some(task) = owners()[id] {
        process::wake(task);
    }
}

fn owns(task: usize, id: usize) -> bool {
    owners().get(id) == Some(&Some(task))
}

// 名前からIPアドレスを調べる。wait でなければ待たず、まだ分からなければ None（呼び直すと続きを見る）
pub fn resolve(name: &[u8], wait: bool) -> Option<Result<Ip, ResolveError>> {
    let ready = link().and_then(|()| match wait {
        true => Ok(locked(up).map(|()| true)?),
        false => Ok(join()?),
    });
    match ready {
        Ok(true) => {}
        Ok(false) => return None,
        Err(error) => return Some(Err(error)),
    }
    if super::config().dns == [0; 4] {
        return Some(Err(ResolveError::NoDnsServer));
    }
    let mut answer = dns::ask(name);
    if wait && answer == dns::Answer::Waiting {
        lock::without(|| super::wait(RESOLVE_TIMEOUT, || {
            answer = dns::ask(name);
            answer != dns::Answer::Waiting
        }));
    }
    match answer {
        dns::Answer::Found(ip) => Some(Ok(ip)),
        dns::Answer::Waiting if !wait => None,
        _ => Some(Err(ResolveError::DnsFailed)),
    }
}

// NTP サーバーに今の時刻（1970年からの ms）を聞く。待たず、まだ分からなければ None（呼び直すと続きを見る）
pub fn network_time(server: &[u8]) -> Option<Result<u64, ()>> {
    match resolve(server, false)? {
        Ok(ip) => ntp::ask(ip),
        Err(_) => Some(Err(())),
    }
}

// LAN のサービスを探し、届いた返事（mdns.rs）を buf に写す。待たず、まだ探していれば None（呼び直すと続きを見る）
pub fn find(questions: &[u8], buf: &mut [u8]) -> Option<Result<usize, ()>> {
    match link().and_then(|()| Ok(join()?)) {
        Ok(true) => mdns::find(questions, buf),
        Ok(false) => None,
        Err(_) => Some(Err(())),
    }
}

// つないで、接続の番号を返す。wait でなければ、つながるのを待たない（connected で確かめる）
pub fn connect(task: usize, ip: Ip, port: u16, wait: bool) -> Option<usize> {
    if wait { locked(up).ok()? } else { join().map(|_| ()).ok()? };
    let id = tcp::start(ip, port)?;
    owners()[id] = Some(task);
    unsafe { APPS[id] = process::app(task) };
    if wait {
        lock::without(|| super::wait(TIMEOUT, || tcp::connected(id).is_some()));
        if tcp::connected(id) != Some(true) {
            tcp::abort(id);
            owners()[id] = None;
            return None;
        }
    }
    Some(id)
}

// 使っている接続の (つないだアプリ, こちら側のポート, 相手, 相手のポート)（割り込みを止めた状態で呼ぶ）
pub fn connections() -> impl Iterator<Item = (usize, u16, Ip, u16)> {
    (0..tcp::MAX).filter_map(|id| tcp::ends(id).map(|(local, ip, port)| (unsafe { APPS[id] }, local, ip, port)))
}

// つながったか。まだなら None
pub fn connected(task: usize, id: usize) -> Option<bool> {
    if owns(task, id) { tcp::connected(id) } else { Some(false) }
}

// 送信バッファに入れた量を返す。wait なら全部入るまで待つ
pub fn send(task: usize, id: usize, data: &[u8], wait: bool) -> Option<usize> {
    if !owns(task, id) {
        return None;
    }
    lock::without(|| tcp::send(id, data, wait))
}

// 届いた分を buf に移す。wait なら届くまで待つ（時間切れは Empty）
pub fn recv(task: usize, id: usize, buf: &mut [u8], wait: bool) -> Recv {
    if !owns(task, id) {
        return Recv::Closed;
    }
    lock::without(|| tcp::recv(id, buf, if wait { TIMEOUT } else { 0 }))
}

pub fn close(task: usize, id: usize) {
    if owns(task, id) {
        lock::without(|| tcp::close(id));
        owners()[id] = None;
    }
}

// アプリが終わるときに呼ばれる。閉じ忘れた接続を切る
pub fn release(task: usize) {
    for id in 0..tcp::MAX {
        if owns(task, id) {
            tcp::abort(id);
            owners()[id] = None;
        }
    }
}
