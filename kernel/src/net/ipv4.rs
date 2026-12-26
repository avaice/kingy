// IPv4: 宛先のIPアドレスまで届ける。同じLANにいなければルーター（gateway）に渡す
use super::{ETHERTYPE_IPV4, Ip, Mac, arp, icmp, tcp, udp};

pub const ICMP: u8 = 1;
pub const TCP: u8 = 6;
pub const UDP: u8 = 17;
const HEADER_SIZE: usize = 20;
pub const MAX_PAYLOAD: usize = 1500 - HEADER_SIZE;

static mut ID: u16 = 0; // パケットの通し番号

pub fn same_network(a: Ip, b: Ip, mask: Ip) -> bool {
    (0..4).all(|i| a[i] & mask[i] == b[i] & mask[i])
}

// 宛先に届けるために、次に渡す相手（同じLANなら本人、ちがえばルーター）
fn next_hop(dst: Ip) -> Ip {
    let config = super::config();
    if dst == [255; 4] || same_network(dst, config.ip, config.mask) { dst } else { config.gateway }
}

// 次に渡す相手のMACアドレス。覚えていなければ、1秒おきに聞く。asked は最後に聞いた時刻（まだなら 0）
pub fn find_route(dst: Ip, asked: &mut u64) -> Option<Mac> {
    let hop = next_hop(dst);
    let mac = arp::lookup(hop);
    let now = crate::timer::ticks();
    if mac.is_none() && (*asked == 0 || now - *asked >= 1000) {
        *asked = now;
        arp::ask(hop);
    }
    mac
}

// parts をつなげた中身を送る。宛先のMACアドレスをまだ覚えていなければ、送らずに false
pub fn send(dst: Ip, protocol: u8, parts: &[&[u8]]) -> bool {
    arp::lookup(next_hop(dst)).is_some_and(|mac| send_to(mac, dst, protocol, parts))
}

// 次に渡す相手が分かっているときに送る
pub fn send_to(mac: Mac, dst: Ip, protocol: u8, parts: &[&[u8]]) -> bool {
    let config = super::config();
    let len: usize = parts.iter().map(|part| part.len()).sum();
    if len > MAX_PAYLOAD {
        return false;
    }

    let mut header = [0u8; HEADER_SIZE];
    header[0] = 0x45; // IPv4, ヘッダは 5 × 4 = 20byte
    super::put16(&mut header[2..], (HEADER_SIZE + len) as u16);
    let id = super::critical(|| unsafe {
        ID = ID.wrapping_add(1);
        ID
    });
    super::put16(&mut header[4..], id);
    header[6] = 0x40; // 分割しないで（DF）
    header[8] = if dst[0] >> 4 == 14 { 255 } else { 64 }; // TTL: ルーターを64回越えたら捨てられる。マルチキャストは mDNS だけで、255 にする決まり（RFC 6762 の 11）
    header[9] = protocol;
    header[12..16].copy_from_slice(&config.ip);
    header[16..20].copy_from_slice(&dst);
    let checksum = super::checksum(super::sum(&header, 0));
    super::put16(&mut header[10..], checksum);

    let mut all: [&[u8]; 4] = [&[]; 4];
    all[0] = &header;
    all[1..1 + parts.len()].copy_from_slice(parts);
    super::send(mac, ETHERTYPE_IPV4, &all[..1 + parts.len()])
}

pub fn receive(packet: &[u8]) {
    if packet.len() < HEADER_SIZE || packet[0] >> 4 != 4 {
        return;
    }
    let header_len = (packet[0] & 0xF) as usize * 4;
    let total = super::get16(&packet[2..]) as usize;
    if header_len < HEADER_SIZE || total < header_len || total > packet.len() {
        return;
    }
    if super::get16(&packet[6..]) & 0x3FFF != 0 {
        return; // 分割されたパケットは扱わない
    }
    let my_ip = super::config().ip;
    let dst: Ip = packet[16..20].try_into().unwrap();
    if dst != my_ip && dst != [255; 4] && my_ip != [0; 4] {
        return; // 自分宛てではない（IPが決まる前は全部受け取る）
    }
    let src: Ip = packet[12..16].try_into().unwrap();
    let payload = &packet[header_len..total];
    match packet[9] {
        ICMP => icmp::receive(src, payload),
        TCP => tcp::receive(src, payload),
        UDP => udp::receive(src, payload),
        _ => {}
    }
}

// TCPとUDPのチェックサムに含める、IPの情報（疑似ヘッダ）
pub fn pseudo_sum(src: Ip, dst: Ip, protocol: u8, len: usize) -> u32 {
    let mut acc = super::sum(&src, 0);
    acc = super::sum(&dst, acc);
    acc + protocol as u32 + len as u32
}
