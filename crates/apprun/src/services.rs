// FIND_SERVICES: LAN のサービスを探す。test.json を流すときは、決まった返事を渡す
use std::net::{SocketAddr, UdpSocket};

const PTR: u8 = 12;
const TXT: u8 = 16;
const SRV: u8 = 33;
const A: u8 = 1;
const KIND: &[u8] = b"\x04_ipp\x04_tcp\x05local\0";

pub struct Finding {
    pub questions: Vec<u8>,
    socket: Option<UdpSocket>, // test.json を流すときは None
    pub started: u64,
    pub found: Vec<u8>,
}

impl Finding {
    // questions は DNS の質問の並び。1つずつ送る
    pub fn start(mut questions: &[u8], test: bool, now: u64) -> Option<Finding> {
        if test {
            return Some(Finding { questions: questions.to_vec(), socket: None, started: now, found: if questions.starts_with(KIND) { first_replies() } else { more_replies() } });
        }
        let all = questions.to_vec();
        let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
        socket.set_nonblocking(true).ok()?;
        socket.set_multicast_ttl_v4(255).ok()?;
        while !questions.is_empty() {
            let mut at = 0;
            while questions[at] != 0 {
                at += 1 + questions[at] as usize;
            }
            let (question, rest) = questions.split_at(at + 5);
            let msg = [&[0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0], question].concat();
            socket.send_to(&msg, ("224.0.0.251", 5353)).ok()?;
            questions = rest;
        }
        Some(Finding { questions: all, socket: Some(socket), started: now, found: Vec::new() })
    }

    pub fn collect(&mut self) {
        let mut msg = [0; 1500];
        while let Some((size, SocketAddr::V4(from))) = self.socket.as_ref().and_then(|socket| socket.recv_from(&mut msg).ok()) {
            self.found.extend(reply(from.ip().octets(), &msg[..size]));
        }
    }
}

fn reply(src: [u8; 4], msg: &[u8]) -> Vec<u8> {
    [&src[..], &(msg.len() as u16).to_le_bytes(), msg].concat()
}

fn label(text: &[u8]) -> Vec<u8> {
    [&[text.len() as u8], text].concat()
}

fn record(name: &[u8], kind: u8, data: &[u8]) -> Vec<u8> {
    [name, &[0, kind, 0, 1, 0, 0, 0, 10], &(data.len() as u16).to_be_bytes(), data].concat()
}

// アドレスは説明用のもの（192.0.2.x、198.51.100.x）
fn message(host: u8, records: &[Vec<u8>]) -> Vec<u8> {
    let mut msg = vec![0, 0, 0x84, 0, 0, 0, 0, records.len() as u8, 0, 0, 0, 0];
    msg.extend(records.concat());
    reply([192, 0, 2, host], &msg)
}

fn pointer(name: &[u8]) -> Vec<u8> {
    record(KIND, PTR, &[label(name), KIND.to_vec()].concat())
}

fn server(name: &[u8], host: &[u8]) -> Vec<u8> {
    record(&[label(name), KIND.to_vec()].concat(), SRV, &[&[0, 0, 0, 0, 2, 0x77], &label(host)[..], b"\0"].concat())
}

fn text(name: &[u8]) -> Vec<u8> {
    record(&[label(name), KIND.to_vec()].concat(), TXT, &label(b"rp=ipp/print"))
}

fn address(host: &[u8], address: [u8; 4]) -> Vec<u8> {
    record(&[&label(host)[..], b"\0"].concat(), A, &address)
}

// 「Test Printer」「Split Printer」のほかは、一覧に出てはいけないもの
fn first_replies() -> Vec<u8> {
    let good = |name: &[u8]| [pointer(name), server(name, name), text(name)];
    let mut cut = message(12, &good(b"Cut"));
    cut.truncate(6 + 60); // SRV の途中まで
    cut[4] = 60;
    let long = [&label(&[b'a'; 63]).repeat(5)[..], b"\0"].concat();
    [
        message(10, &[pointer(b"Test Printer"), server(b"Test Printer", b"printer"), text(b"Test Printer"), address(b"printer", [192, 0, 2, 10])]),
        message(11, &[pointer(b"Split Printer")]),
        cut,
        message(13, &[record(b"\xC0\x0C", PTR, b"\0")]),      // 自分を指す名前
        message(13, &[record(b"\xC0\xFF", PTR, b"\0")]),      // 後ろを指す名前
        message(13, &[record(&long, PTR, b"\0")]),             // 長すぎる名前
        message(13, &[record(KIND, PTR, b"\0")]),              // 空の名前
        message(13, &[pointer(b"Short"), record(&[label(b"Short"), KIND.to_vec()].concat(), SRV, &[0, 0, 0])]),
        message(14, &[pointer(b"Bad Address"), record(b"\x03bad\0", A, &[1, 2, 3]), server(b"Bad Address", b"bad"), text(b"Bad Address")]),
        message(15, &[pointer(b"Outside"), server(b"Outside", b"outside"), text(b"Outside"), address(b"outside", [198, 51, 100, 1])]),
        reply([192, 0, 2, 16], &[0, 0]),
    ].concat()
}

// 聞き直した分の返事
fn more_replies() -> Vec<u8> {
    [message(11, &[server(b"Split Printer", b"split")]), message(11, &[text(b"Split Printer")])].concat()
}
