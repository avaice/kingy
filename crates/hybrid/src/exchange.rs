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
