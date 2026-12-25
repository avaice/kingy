// アプリからネットワークを使うための入口（システムコールから呼ばれる）
//   システムコールは割り込みを止めた状態で来るが、時計も受信もタイマー割り込みで進む。
//   そこで、ネットワークを使う間だけ割り込みを受け付ける。その間も他のアプリは動ける
//   DHCP と DNS は UDP の窓口（1つしかない）を使うので、BUSY で順番待ちする。
//   TCP の接続は番号ごとに持ち主（OWNERS）のタスクだけが使うので、順番待ちはいらない
use super::{Ip, dhcp, dns, tcp};
pub use tcp::Recv;

pub const TIMEOUT: u64 = 10_000; // 受信や、送信バッファの空きを待つ時間（ms）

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

static mut BUSY: bool = false; // DHCP か DNS のやりとりの途中
static mut OWNERS: [Option<usize>; tcp::MAX] = [None; tcp::MAX]; // TCP の接続ごとの、使っているタスク

fn owners() -> &'static mut [Option<usize>; tcp::MAX] {
    unsafe { &mut *(&raw mut OWNERS) }
}

fn locked<T>(f: impl FnOnce() -> T) -> T {
    unsafe {
        while BUSY {
            core::arch::asm!("sti", "hlt", "cli"); // 使っているタスクに順番を譲る
        }
        BUSY = true;
        core::arch::asm!("sti");
        let result = f();
        core::arch::asm!("cli");
        BUSY = false;
        result
    }
}

// 割り込みを受け付けながら f を動かす（割り込みを止めた状態で呼ぶ）
fn unmasked<T>(f: impl FnOnce() -> T) -> T {
    unsafe {
        core::arch::asm!("sti");
        let result = f();
        core::arch::asm!("cli");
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

fn owns(task: usize, id: usize) -> bool {
    owners().get(id) == Some(&Some(task))
}

pub fn resolve(name: &[u8]) -> Result<Ip, ResolveError> {
    let name = core::str::from_utf8(name).map_err(|_| ResolveError::DnsFailed)?;
    locked(|| {
        if !super::link_up().ok_or(ResolveError::NoDevice)? {
            return Err(ResolveError::LinkDown);
        }
        up()?;
        if super::config().dns == [0; 4] {
            return Err(ResolveError::NoDnsServer);
        }
        dns::resolve(name).ok_or(ResolveError::DnsFailed)
    })
}

// つないで、接続の番号を返す
pub fn connect(task: usize, ip: Ip, port: u16) -> Option<usize> {
    if !locked(|| up().is_ok()) {
        return None;
    }
    let id = unmasked(|| tcp::connect(ip, port))?;
    owners()[id] = Some(task);
    Some(id)
}

// 送信バッファに入れた量を返す。wait なら全部入るまで待つ
pub fn send(task: usize, id: usize, data: &[u8], wait: bool) -> Option<usize> {
    if !owns(task, id) {
        return None;
    }
    unmasked(|| tcp::send(id, data, wait))
}

// 届いた分を buf に移す。wait なら届くまで待つ（時間切れは Empty）
pub fn recv(task: usize, id: usize, buf: &mut [u8], wait: bool) -> Recv {
    if !owns(task, id) {
        return Recv::Closed;
    }
    unmasked(|| tcp::recv(id, buf, if wait { TIMEOUT } else { 0 }))
}

pub fn close(task: usize, id: usize) {
    if owns(task, id) {
        unmasked(|| tcp::close(id));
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
