// ARP: 「このIPアドレスの人、MACアドレスを教えて」と同じLANの全員に聞く
use super::{BROADCAST_MAC, ETHERTYPE_ARP, Ip, Mac};

const REQUEST: u16 = 1;
const REPLY: u16 = 2;
const SIZE: usize = 8; // 覚えておく数

static mut TABLE: [(Ip, Mac); SIZE] = [([0; 4], [0; 6]); SIZE];
static mut NEXT: usize = 0; // 次に上書きする行

// 覚えている中から探す（待たない）
pub fn lookup(ip: Ip) -> Option<Mac> {
    if ip == [255; 4] {
        return Some(BROADCAST_MAC);
    }
    super::critical(|| {
        let table = unsafe { &*(&raw const TABLE) };
        table.iter().find(|(known, _)| *known == ip).map(|(_, mac)| *mac)
    })
}

fn learn(ip: Ip, mac: Mac) {
    super::critical(|| {
        let table = unsafe { &mut *(&raw mut TABLE) };
        if let Some(entry) = table.iter_mut().find(|(known, _)| *known == ip) {
            entry.1 = mac;
            return;
        }
        unsafe {
            table[NEXT] = (ip, mac);
            NEXT = (NEXT + 1) % SIZE;
        }
    })
}

// 別のネットワークに移ったら、全部忘れる
pub fn forget() {
    super::critical(|| unsafe { TABLE = [([0; 4], [0; 6]); SIZE] });
}

// 同じLANにいる送り主なら覚える（ルーターの向こうの相手は、ルーターのMACアドレスで届くので覚えない）
pub fn learn_neighbor(ip: Ip, mac: Mac) {
    let config = super::config();
    if config.ip != [0; 4] && super::ipv4::same_network(ip, config.ip, config.mask) {
        learn(ip, mac);
    }
}

fn send(op: u16, target_mac: Mac, target_ip: Ip) {
    let Some(mac) = super::mac() else {
        return;
    };
    let mut packet = [0u8; 28];
    packet[0..8].copy_from_slice(&[0, 1, 0x08, 0x00, 6, 4, 0, op as u8]); // Ethernet, IPv4, MACは6byte, IPは4byte, 操作
    packet[8..14].copy_from_slice(&mac);
    packet[14..18].copy_from_slice(&super::config().ip);
    packet[18..24].copy_from_slice(&target_mac);
    packet[24..28].copy_from_slice(&target_ip);
    let dst = if op == REQUEST { BROADCAST_MAC } else { target_mac };
    super::send(dst, ETHERTYPE_ARP, &[&packet]);
}

pub fn receive(packet: &[u8]) {
    if packet.len() < 28 || packet[0..6] != [0, 1, 0x08, 0x00, 6, 4] {
        return;
    }
    let sender_mac: Mac = packet[8..14].try_into().unwrap();
    let sender_ip: Ip = packet[14..18].try_into().unwrap();
    let target_ip: Ip = packet[24..28].try_into().unwrap();
    let my_ip = super::config().ip;
    if target_ip != my_ip || my_ip == [0; 4] {
        return;
    }
    learn(sender_ip, sender_mac);
    if super::get16(&packet[6..]) == REQUEST {
        send(REPLY, sender_mac, sender_ip);
    }
}

// IPアドレスからMACアドレスを調べる。覚えていなければ、聞いて返事を待つ
pub fn resolve(ip: Ip) -> Option<Mac> {
    for _ in 0..3 {
        if let Some(mac) = lookup(ip) {
            return Some(mac);
        }
        send(REQUEST, [0; 6], ip);
        super::wait(1000, || lookup(ip).is_some());
    }
    lookup(ip)
}
