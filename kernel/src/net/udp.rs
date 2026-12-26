// UDP: 1回送って1回返事をもらう、短いやりとり用（DHCP・DNS・NTP・mDNS）
// DNS・NTP・mDNS の返事は dns.rs・ntp.rs・mdns.rs にすぐ渡す。それ以外で返事を待てるのは、一度に1つのポートだけ
use super::{Ip, Mac, dns, ipv4, mdns, ntp};

const HEADER_SIZE: usize = 8;

static mut PORT: u16 = 0;    // 返事を待っているポート
static mut PEER_PORT: u16 = 0; // 返事をくれる相手のポート
static mut INBOX: [u8; ipv4::MAX_PAYLOAD] = [0; ipv4::MAX_PAYLOAD];
static mut INBOX_LEN: usize = 0;
static mut ARRIVED: bool = false;

pub fn send(src_port: u16, dst: Ip, dst_port: u16, data: &[u8]) -> bool {
    ipv4::send(dst, ipv4::UDP, &[&header(src_port, dst_port, data), data])
}

// 次に渡す相手が分かっているときに送る
pub fn send_to(mac: Mac, src_port: u16, dst: Ip, dst_port: u16, data: &[u8]) -> bool {
    ipv4::send_to(mac, dst, ipv4::UDP, &[&header(src_port, dst_port, data), data])
}

fn header(src_port: u16, dst_port: u16, data: &[u8]) -> [u8; HEADER_SIZE] {
    let mut header = [0u8; HEADER_SIZE];
    super::put16(&mut header[0..], src_port);
    super::put16(&mut header[2..], dst_port);
    super::put16(&mut header[4..], (HEADER_SIZE + data.len()) as u16);
    // チェックサムは 0（計算しない）でもいい決まり
    header
}

pub fn receive(src: Ip, packet: &[u8]) {
    if packet.len() < HEADER_SIZE {
        return;
    }
    let len = (super::get16(&packet[4..]) as usize).min(packet.len());
    if len < HEADER_SIZE {
        return;
    }
    let (src_port, port, data) = (super::get16(packet), super::get16(&packet[2..]), &packet[HEADER_SIZE..len]);
    dns::receive(src, src_port, port, data);
    ntp::receive(src, src_port, port, data);
    mdns::receive(src, src_port, port, data);
    if port != unsafe { PORT } || src_port != unsafe { PEER_PORT } || unsafe { ARRIVED } {
        return;
    }
    let inbox = unsafe { &mut *(&raw mut INBOX) };
    inbox[..data.len()].copy_from_slice(data);
    unsafe {
        INBOX_LEN = data.len();
        ARRIVED = true;
    }
}

// 相手の peer_port から port に届くものを待ち始める（前に届いていたものは捨てる）
pub fn listen(port: u16, peer_port: u16) {
    super::critical(|| unsafe {
        PORT = port;
        PEER_PORT = peer_port;
        ARRIVED = false;
    })
}

// listen したポートに届いたものを buf に写す。時間切れなら None
pub fn recv(buf: &mut [u8], timeout_ms: u64) -> Option<usize> {
    if !super::wait(timeout_ms, || unsafe { ARRIVED }) {
        return None;
    }
    // ARRIVED が true の間は、割り込みが INBOX を書き換えない
    let len = unsafe { INBOX_LEN }.min(buf.len());
    buf[..len].copy_from_slice(unsafe { &(&*(&raw const INBOX))[..len] });
    unsafe { ARRIVED = false };
    Some(len)
}
