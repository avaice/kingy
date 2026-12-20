// DNS: 名前（example.com）からIPアドレスを、DNSサーバーに聞く
use super::{Ip, timer_seed, udp};

const SERVER_PORT: u16 = 53;
const CLIENT_PORT: u16 = 50053;
const TYPE_A: u16 = 1; // IPv4アドレス
const CLASS_IN: u16 = 1;

// 名前を飛ばして、その次の位置を返す
fn skip_name(msg: &[u8], mut i: usize) -> Option<usize> {
    loop {
        let len = *msg.get(i)? as usize;
        if len == 0 {
            return Some(i + 1);
        }
        if len & 0xC0 == 0xC0 {
            return Some(i + 2); // 前に出てきた名前を指している（圧縮）
        }
        i += 1 + len;
    }
}

pub fn resolve(name: &str) -> Option<Ip> {
    let id = timer_seed() as u16;
    let mut query = [0u8; 300];
    super::put16(&mut query[0..], id);
    super::put16(&mut query[2..], 0x0100); // 再帰的に調べて
    super::put16(&mut query[4..], 1);      // 質問は1つ
    // example.com → 7 example 3 com 0
    let mut i = 12;
    for label in name.split('.') {
        let label = label.as_bytes();
        if label.is_empty() || label.len() > 63 || i + 1 + label.len() + 5 > query.len() {
            return None;
        }
        query[i] = label.len() as u8;
        query[i + 1..i + 1 + label.len()].copy_from_slice(label);
        i += 1 + label.len();
    }
    query[i] = 0;
    super::put16(&mut query[i + 1..], TYPE_A);
    super::put16(&mut query[i + 3..], CLASS_IN);
    let query = &query[..i + 5];

    let mut buf = [0u8; 512];
    for _ in 0..3 {
        udp::listen(CLIENT_PORT);
        udp::send(CLIENT_PORT, super::config().dns, SERVER_PORT, query);
        while let Some(len) = udp::recv(&mut buf, 2000) {
            let msg = &buf[..len];
            if len < 12 || super::get16(msg) != id {
                continue; // 別の質問への返事
            }
            return parse(msg);
        }
    }
    None
}

fn parse(msg: &[u8]) -> Option<Ip> {
    let questions = super::get16(&msg[4..]);
    let answers = super::get16(&msg[6..]);
    let mut i = 12;
    for _ in 0..questions {
        i = skip_name(msg, i)? + 4;
    }
    for _ in 0..answers {
        i = skip_name(msg, i)?;
        let record = msg.get(i..i + 10)?;
        let len = super::get16(&record[8..]) as usize;
        let data = msg.get(i + 10..i + 10 + len)?;
        if super::get16(record) == TYPE_A && super::get16(&record[2..]) == CLASS_IN && len == 4 {
            return Some(data.try_into().unwrap());
        }
        i += 10 + len; // CNAME などは飛ばす
    }
    None
}
