// ICMP: ping に返事をする
use super::{Ip, ipv4};

const ECHO_REPLY: u8 = 0;
const ECHO_REQUEST: u8 = 8;

pub fn receive(src: Ip, packet: &[u8]) {
    if packet.len() < 8 || packet[0] != ECHO_REQUEST {
        return;
    }
    let mut header = [0u8; 8];
    header.copy_from_slice(&packet[..8]);
    header[0] = ECHO_REPLY;
    header[2..4].copy_from_slice(&[0, 0]);
    let data = &packet[8..];
    let checksum = super::checksum(super::sum(data, super::sum(&header, 0)));
    super::put16(&mut header[2..], checksum);
    ipv4::reply(src, ipv4::ICMP, &[&header, data]);
}
