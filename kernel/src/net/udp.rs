// UDP: 1回送って1回返事をもらう、短いやりとり用（DHCP・DNS）
// 返事を待てるのは一度に1つのポートだけ
use super::{Ip, ipv4};

const HEADER_SIZE: usize = 8;

static mut PORT: u16 = 0;    // 返事を待っているポート
static mut PEER: (Option<Ip>, u16) = (None, 0); // 返事をくれる相手とそのポート（None なら、どの相手でもいい）
static mut INBOX: [u8; ipv4::MAX_PAYLOAD] = [0; ipv4::MAX_PAYLOAD];
static mut INBOX_LEN: usize = 0;
static mut ARRIVED: bool = false;

pub fn send(src_port: u16, dst: Ip, dst_port: u16, data: &[u8]) -> bool {
    let mut header = [0u8; HEADER_SIZE];
    super::put16(&mut header[0..], src_port);
    super::put16(&mut header[2..], dst_port);
    super::put16(&mut header[4..], (HEADER_SIZE + data.len()) as u16);
    // チェックサムは 0（計算しない）でもいい決まり
    ipv4::send(dst, ipv4::UDP, &[&header, data])
}

pub fn receive(src: Ip, packet: &[u8]) {
    if packet.len() < HEADER_SIZE {
        return;
    }
    let len = (super::get16(&packet[4..]) as usize).min(packet.len());
    if super::get16(&packet[2..]) != unsafe { PORT } || unsafe { ARRIVED } || len < HEADER_SIZE {
        return;
    }
    let (peer, peer_port) = unsafe { PEER };
    if super::get16(packet) != peer_port || peer.is_some_and(|peer| peer != src) {
        return; // 聞いた相手からではない
    }
    let data = &packet[HEADER_SIZE..len];
    let inbox = unsafe { &mut *(&raw mut INBOX) };
    inbox[..data.len()].copy_from_slice(data);
    unsafe {
        INBOX_LEN = data.len();
        ARRIVED = true;
    }
}

// 相手の peer_port から port に届くものを待ち始める（前に届いていたものは捨てる）
pub fn listen(port: u16, peer: Option<Ip>, peer_port: u16) {
    super::critical(|| unsafe {
        PORT = port;
        PEER = (peer, peer_port);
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
