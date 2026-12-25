// DNS: 名前（example.com）からIPアドレスを、DNSサーバーに聞く
use super::{Ip, udp};
use crate::timer;

const SERVER_PORT: u16 = 53;
const FIRST_PORT: u16 = 1024; // こちら側のポートは、ここから上の中から毎回選ぶ
const TIMEOUT: u64 = 2000;    // 返事を待つ時間（ms）。過ぎたら聞き直す
const HEADER_SIZE: usize = 12;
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
    // 問い合わせ番号とポートは毎回変える
    let random = super::random();
    let id = random as u16;
    let port = FIRST_PORT + ((random >> 16) % (0x10000 - FIRST_PORT as u32)) as u16;
    let mut query = [0u8; 300];
    super::put16(&mut query[0..], id);
    super::put16(&mut query[2..], 0x0100); // 再帰的に調べて
    super::put16(&mut query[4..], 1);      // 質問は1つ
    // example.com → 7 example 3 com 0
    let mut i = HEADER_SIZE;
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
    let server = super::config().dns;
    udp::listen(port, Some(server), SERVER_PORT);
    for _ in 0..3 {
        udp::send(port, server, SERVER_PORT, query);
        let end = timer::ticks() + TIMEOUT;
        while let Some(rest) = end.checked_sub(timer::ticks()).filter(|&ms| ms > 0) {
            let Some(len) = udp::recv(&mut buf, rest) else {
                break;
            };
            if answers(&buf[..len], query) {
                return parse(&buf[..len], query.len());
            }
        }
    }
    None
}

// query への返事か。番号と、書き写された質問（大文字と小文字は区別しない）が同じものだけ
fn answers(msg: &[u8], query: &[u8]) -> bool {
    const RESPONSE: u16 = 0xF800; // 返事の印と、問い合わせの種類
    msg.len() >= query.len()
        && msg[..2] == query[..2]
        && super::get16(&msg[2..]) & RESPONSE == 0x8000
        && super::get16(&msg[4..]) == 1
        && msg[HEADER_SIZE..query.len()].eq_ignore_ascii_case(&query[HEADER_SIZE..])
}

// 返事の中のIPアドレス。i は質問の次の位置
fn parse(msg: &[u8], mut i: usize) -> Option<Ip> {
    let answers = super::get16(&msg[6..]);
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
