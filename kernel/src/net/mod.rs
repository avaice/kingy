// ネットワーク。LANの機器は、ドライバが届け出た関数表（NetOps）だけを通して使う
//   Ethernet ─┬─ ARP
//             └─ IPv4 ─┬─ ICMP
//                      ├─ UDP ─┬─ DHCP
//                      │       ├─ DNS
//                      │       └─ NTP
//                      └─ TCP
pub mod arp;
pub mod dhcp;
pub mod dns;
pub mod icmp;
pub mod ipv4;
pub mod ntp;
pub mod socket;
pub mod tcp;
pub mod udp;
pub mod wifi;

use crate::timer;
use driver::FrameCounts;
use driver::abi::NetOps;

pub type Mac = [u8; 6];
pub type Ip = [u8; 4];

pub const BROADCAST_MAC: Mac = [0xFF; 6];
const ETHERTYPE_IPV4: u16 = 0x0800;
const ETHERTYPE_ARP: u16 = 0x0806;
const FRAME_SIZE: usize = 1514; // Ethernetのヘッダ（14byte）+ 中身（最大1500byte）
const HEADER_SIZE: usize = 14;

#[derive(Clone, Copy)]
pub struct Config {
    pub ip: Ip,
    pub mask: Ip,
    pub gateway: Ip,
    pub dns: Ip,
}

static mut DEVICE: Option<&'static NetOps> = None;
static mut NAME: &[u8] = b""; // LAN の機器の名前（システム情報に出す）
static mut WIFI: Option<&'static NetOps> = None; // つながっている無線LAN
static mut WIFI_NAME: &[u8] = b"";
static mut CONFIG: Config = Config { ip: [0; 4], mask: [0; 4], gateway: [0; 4], dns: [0; 4] };
static mut TX_FRAME: [u8; FRAME_SIZE] = [0; FRAME_SIZE];
static mut RX_FRAME: [u8; FRAME_SIZE] = [0; FRAME_SIZE];

pub fn register(device: &'static NetOps, name: &'static [u8]) {
    unsafe {
        DEVICE = Some(device);
        NAME = name;
    }
}

// つながった無線LANを使う。切れるまでは、有線LANの機器より先に使う
fn attach_wifi(device: &'static NetOps, name: &'static [u8]) {
    unsafe {
        WIFI = Some(device);
        WIFI_NAME = name;
    }
    forget_addresses();
}

fn detach_wifi() {
    unsafe {
        if (*(&raw mut WIFI)).take().is_some() {
            forget_addresses();
        }
    }
}

// 別のネットワークに移ったので、IPアドレスをもらい直す
fn forget_addresses() {
    set_config(Config { ip: [0; 4], mask: [0; 4], gateway: [0; 4], dns: [0; 4] });
    arp::forget();
    critical(|| {
        dns::forget();
        socket::forget();
    });
}

// LAN の機器の名前。機器がなければ None
pub fn name() -> Option<&'static [u8]> {
    unsafe {
        if (*(&raw const WIFI)).is_some() {
            return Some(WIFI_NAME);
        }
    }
    device()?;
    Some(unsafe { NAME })
}

fn device() -> Option<&'static NetOps> {
    unsafe { WIFI.or(DEVICE) }
}

pub fn mac() -> Option<Mac> {
    device().map(|device| device.mac())
}

pub fn link_up() -> Option<bool> {
    device().map(|device| device.link_up())
}

fn take_frame_counts() -> Option<FrameCounts> {
    device().map(|device| device.take_frame_counts())
}

pub fn config() -> Config {
    unsafe { CONFIG }
}

pub fn set_config(config: Config) {
    critical(|| unsafe { CONFIG = config });
}

// 届いたフレームはタイマー割り込みの中で処理して、返事（ARP や TCP の ack）もそこから送る。
// だから LANの機器・TX_FRAME・RX_FRAME・各プロトコルの変数は、タスクと割り込みの両方が触る。
// 触っている途中で割り込まれないように、f の間だけ割り込みを止める（割り込みの中から呼んでもいい）
pub fn critical<T>(f: impl FnOnce() -> T) -> T {
    let flags = crate::io::save_and_disable_interrupts();
    let result = f();
    if flags & (1 << 9) != 0 {
        unsafe { core::arch::asm!("sti") }; // 元々割り込みを受け付けていたなら戻す
    }
    result
}

// parts をつなげた中身に Ethernet のヘッダを付けて送る
pub fn send(dst: Mac, ethertype: u16, parts: &[&[u8]]) -> bool {
    critical(|| {
        let Some(device) = device() else {
            return false;
        };
        let frame = unsafe { &mut *(&raw mut TX_FRAME) };
        frame[0..6].copy_from_slice(&dst);
        frame[6..12].copy_from_slice(&device.mac());
        put16(&mut frame[12..], ethertype);
        let mut len = HEADER_SIZE;
        for part in parts {
            if len + part.len() > FRAME_SIZE {
                return false;
            }
            frame[len..len + part.len()].copy_from_slice(part);
            len += part.len();
        }
        if !device.send(&frame[..len]) {
            return false;
        }
        true
    })
}

// 届いているフレームを1つ処理する。何か届いていたら true（割り込みを止めた状態で呼ぶ）
fn poll() -> bool {
    let Some(device) = device() else {
        return false;
    };
    let frame = unsafe { &mut *(&raw mut RX_FRAME) };
    let Some(len) = device.recv(frame) else {
        return false;
    };
    if frame[..6] == device.mac() { // 自分宛てのときだけ光らせる（LANの全員宛てのフレームは、通信していなくても流れてくる）
    }
    crate::entropy::add(crate::entropy::rdtsc() ^ len as u64); // パケットが届いたタイミングも混ぜる
    if len >= HEADER_SIZE {
        let src: Mac = frame[6..12].try_into().unwrap();
        let payload = &frame[HEADER_SIZE..len];
        match get16(&frame[12..]) {
            ETHERTYPE_ARP => arp::receive(payload),
            ETHERTYPE_IPV4 => {
                // 送り主のMACアドレスを覚えておくと、返事を送るときにARPで聞かなくて済む
                if payload.len() >= 20 {
                    arp::learn_neighbor(payload[12..16].try_into().unwrap(), src);
                }
                ipv4::receive(payload)
            }
            _ => {}
        }
    }
    true
}

// 届いているフレームをまとめて処理する（割り込みを止めた状態で呼ぶ）
fn drain() {
    const BATCH: usize = 128; // 1回に処理する数の上限（割り込みを長く止めすぎないように）
    for _ in 0..BATCH {
        if !poll() {
            break;
        }
    }
    dns::flush();
    ntp::flush();
    tcp::flush();
}

// タイマー割り込み（1ms ごと）から呼ばれる。アプリが計算している間に届いたフレームも、ここで取り込む
pub fn tick() {
    drain();
}

// 次のタイマー割り込みを待たずに、今届いている分を取り込む
pub fn poll_now() {
    critical(drain);
}

// done() が true になるまで待つ。時間切れなら false（割り込みを受け付けている状態で呼ぶ）
//   フレームはタイマー割り込みが取り込むので、待つ間は他のタスクに順番を譲る。done() は割り込みを止めた状態で呼ばれる
pub fn wait(timeout_ms: u64, mut done: impl FnMut() -> bool) -> bool {
    let end = timer::ticks() + timeout_ms;
    loop {
        unsafe { core::arch::asm!("cli") };
        drain();
        let finished = done();
        let now = timer::ticks();
        if finished || now >= end {
            unsafe { core::arch::asm!("sti") };
            return finished;
        }
        crate::process::schedule();
        if timer::ticks() == now {
            // 他のタスクにもやることがなかった。次の割り込みまで CPU を止める
            unsafe { core::arch::asm!("sti", "hlt") }; // sti の直後の hlt までは割り込まれないので、寝過ごさない
        }
    }
}

pub fn get16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

pub fn get32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

pub fn put16(b: &mut [u8], value: u16) {
    b[..2].copy_from_slice(&value.to_be_bytes());
}

pub fn put32(b: &mut [u8], value: u32) {
    b[..4].copy_from_slice(&value.to_be_bytes());
}

// インターネットチェックサム: 16bitずつ足して、あふれた分を戻して、最後に反転する
pub fn sum(data: &[u8], mut acc: u32) -> u32 {
    let mut chunks = data.chunks_exact(2);
    for pair in &mut chunks {
        acc += u16::from_be_bytes([pair[0], pair[1]]) as u32;
    }
    if let [last] = chunks.remainder() {
        acc += (*last as u32) << 8;
    }
    acc
}

pub fn checksum(acc: u32) -> u16 {
    let mut acc = acc;
    while acc >> 16 != 0 {
        acc = (acc & 0xFFFF) + (acc >> 16);
    }
    !(acc as u16)
}

// 外から予測できない番号（DHCPやDNSの問い合わせ番号、TCPの最初の番号）を作る
pub fn random() -> u32 {
    let [a, b, c, d, ..] = crate::entropy::random();
    u32::from_le_bytes([a, b, c, d])
}
