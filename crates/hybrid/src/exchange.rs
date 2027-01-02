//! 中継サーバーにつないだ後のやりとり
use crate::cbor;
use crate::ctap::{Answer, Refusal, Request};
use crate::noise::{Channel, Handshake};
use crate::socket::{self, Event, Reader};
use crate::{Random, Session, Tunnel};
use alloc::vec::Vec;

// 暗号化した 1 通の種類（先頭の 1 バイト）
const SHUTDOWN: u8 = 0;
const CTAP: u8 = 1;

enum Stage {
    Opening,
    Shaking(Handshake),
    Greeting(Channel), // スマートフォンの情報を待っている
    Asking(Channel),   // 利用者がスマートフォンで答えるのを待っている
    Done,
}

/// 届いたものを読んだ結果
pub enum Progress {
    Waiting,
    Asking, // スマートフォンに頼んだ
    Done(Result<Answer, Refusal>),
}

pub struct Exchange {
    session: Session,
    request: Request,
    psk: [u8; 32],
    reader: Reader,
    stage: Stage,
    /// 送るもの。使う側が取り出す
    pub output: Vec<u8>,
}

impl Exchange {
    /// 中継サーバーと TLS でつないだ後に始める
    pub fn new(session: Session, tunnel: &Tunnel, request: Request, random: Random) -> Exchange {
        Exchange { session, request, psk: tunnel.psk, reader: Reader::default(), stage: Stage::Opening, output: socket::request(tunnel, random) }
    }

    pub fn receive(&mut self, data: &[u8], random: Random) -> Progress {
        self.reader.push(data);
        let mut progress = Progress::Waiting;
        while let Some(event) = self.reader.next(random) {
            let next = match event {
                Event::Reply(reply) => {
                    self.output.extend(reply);
                    continue;
                }
                Event::Open => self.open(random),
                Event::Message(message) => self.message(&message, random),
                Event::Closed => None,
            };
            match next {
                Some(Progress::Waiting) => {}
                Some(Progress::Asking) => progress = Progress::Asking,
                Some(done) => return done,
                None => {
                    self.stage = Stage::Done;
                    return Progress::Done(Err(Refusal::Broken));
                }
            }
        }
        progress
    }

    fn open(&mut self, random: Random) -> Option<Progress> {
        let (handshake, message) = Handshake::start(&self.session.identity, &self.psk, random);
        self.output.extend(socket::message(&message, random));
        self.stage = Stage::Shaking(handshake);
        Some(Progress::Waiting)
    }

    fn message(&mut self, message: &[u8], random: Random) -> Option<Progress> {
        match core::mem::replace(&mut self.stage, Stage::Done) {
            Stage::Shaking(handshake) => {
                self.stage = Stage::Greeting(handshake.finish(&self.session.identity, message)?);
                Some(Progress::Waiting)
            }
            Stage::Greeting(mut channel) => {
                cbor::read(&channel.open(message)?)?;
                let request = channel.seal(&[&[CTAP], &self.request.encode()[..]].concat())?;
                self.output.extend(socket::message(&request, random));
                self.stage = Stage::Asking(channel);
                Some(Progress::Asking)
            }
            Stage::Asking(mut channel) => {
                let message = channel.open(message)?;
                match message.split_first()? {
                    (&CTAP, answer) => {
                        let answer = self.request.decode(answer);
                        self.output.extend(socket::message(&channel.seal(&[SHUTDOWN])?, random));
                        self.output.extend(socket::close(random));
                        Some(Progress::Done(answer))
                    }
                    (&SHUTDOWN, _) => None,
                    _ => {
                        self.stage = Stage::Asking(channel); // 登録の知らせなどは使わない
                        Some(Progress::Waiting)
                    }
                }
            }
            Stage::Opening | Stage::Done => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctap::tests::{request, used};
    use crate::noise::answer;
    use alloc::string::String;
    use alloc::vec;

    fn random(buf: &mut [u8]) {
        buf.fill(3);
    }

    const PSK: [u8; 32] = [8; 32];

    fn frame(data: &[u8]) -> Vec<u8> {
        [&[0x82, 126][..], &(data.len() as u16).to_be_bytes(), data].concat()
    }

    /// 送るものから、1 通を取り出す
    fn sent(exchange: &mut Exchange) -> Vec<u8> {
        let (start, len) = match exchange.output[1] & 0x7F {
            126 => (4, u16::from_be_bytes([exchange.output[2], exchange.output[3]]) as usize),
            len => (2, len as usize),
        };
        let mut data: Vec<u8> = exchange.output.drain(..start + 4 + len).skip(start).collect();
        let mask = data.drain(..4).collect::<Vec<u8>>();
        data.iter().zip(mask.iter().cycle()).map(|(byte, mask)| byte ^ mask).collect()
    }

    /// 中継サーバーにつなぎ、最初の 1 通を送った所まで
    fn open() -> (Exchange, Vec<u8>) {
        let tunnel = Tunnel { host: "a.test".into(), path: "/p".into(), psk: PSK };
        let mut exchange = Exchange::new(Session::new(&mut random, false), &tunnel, request(false), &mut random);
        assert!(String::from_utf8(core::mem::take(&mut exchange.output)).unwrap().starts_with("GET /p HTTP/1.1\r\nHost: a.test\r\n"));
        assert!(matches!(exchange.receive(b"HTTP/1.1 101 Switching Protocols\r\n\r\n", &mut random), Progress::Waiting));
        let hello = sent(&mut exchange);
        (exchange, hello)
    }

    fn phone(exchange: &Exchange, psk: [u8; 32], hello: &[u8]) -> Option<(Channel, Vec<u8>)> {
        answer(&exchange.session.identity.public_key(), &psk, hello, &mut |buf| buf.fill(4))
    }

    /// スマートフォンに頼んだ所まで
    fn ask() -> (Exchange, Channel) {
        let (mut exchange, hello) = open();
        let (mut channel, reply) = phone(&exchange, PSK, &hello).unwrap();
        assert!(matches!(exchange.receive(&frame(&reply), &mut random), Progress::Waiting));
        assert!(matches!(exchange.receive(&frame(&channel.seal(&[0xA0]).unwrap()), &mut random), Progress::Asking));
        assert_eq!(channel.open(&sent(&mut exchange)).unwrap(), [&[CTAP], &request(false).encode()[..]].concat());
        (exchange, channel)
    }

    fn broken(progress: Progress) -> bool {
        matches!(progress, Progress::Done(Err(Refusal::Broken)))
    }

    #[test]
    fn asks_phone() {
        let (mut exchange, mut channel) = ask();
        // 答えの前に、ほかの知らせが届くことがある
        assert!(matches!(exchange.receive(&frame(&channel.seal(&[2, 0xA0]).unwrap()), &mut random), Progress::Waiting));
        let reply = channel.seal(&[&[CTAP], &used(5, &[5, 6])[..]].concat()).unwrap();
        assert!(matches!(exchange.receive(&frame(&reply), &mut random), Progress::Done(Ok(Answer::Used { .. }))));
        assert_eq!(channel.open(&sent(&mut exchange)).unwrap(), [SHUTDOWN]);
    }

    #[test]
    fn refuses_wrong_phone() {
        let (mut exchange, hello) = open();
        assert!(phone(&exchange, [7; 32], &hello).is_none(), "広告と違う鍵では、読めない");
        let (_, mut reply) = phone(&exchange, PSK, &hello).unwrap();
        *reply.last_mut().unwrap() ^= 1;
        assert!(broken(exchange.receive(&frame(&reply), &mut random)));
        for reply in [vec![], vec![4; 65], vec![0; 81]] {
            assert!(broken(open().0.receive(&frame(&reply), &mut random)));
        }
    }

    #[test]
    fn refuses_wrong_messages() {
        let reply = [&[CTAP], &used(5, &[5, 6])[..]].concat();
        let (mut exchange, mut channel) = ask();
        let mut changed = channel.seal(&reply).unwrap();
        changed[0] ^= 1;
        assert!(broken(exchange.receive(&frame(&changed), &mut random)));
        let (mut exchange, mut channel) = ask();
        channel.seal(&reply).unwrap();
        let late = channel.seal(&reply).unwrap();
        assert!(broken(exchange.receive(&frame(&late), &mut random)), "順番が違う");
        let (mut exchange, mut channel) = ask();
        assert!(broken(exchange.receive(&frame(&channel.seal(&[SHUTDOWN]).unwrap()), &mut random)));
    }
}
