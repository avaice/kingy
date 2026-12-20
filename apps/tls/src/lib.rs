// TLS 1.3（相手が対応していなければ 1.2）でつなぐ（rustls を kingy の TCP の上で動かす）
//   rustls の「バッファを持たない API」は、process_tls_records を呼ぶたびに「次にやること」を返してくる
//     EncodeTlsData   … 送るデータを outgoing に書いて
//     TransmitTlsData … outgoing を TCP で送って
//     BlockedHandshake… 相手からのデータが足りないので、TCP で受け取って incoming に足して
//     WriteTraffic    … 準備完了。暗号化して送ってよい
//     ReadTraffic     … 復号できたデータがある
#![no_std]

extern crate alloc;

mod random;
mod sessions;

use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use rustls::client::UnbufferedClientConnection;
use rustls::pki_types::{ServerName, UnixTime};
use rustls::unbuffered::{
    AppDataRecord, ConnectionState, EncodeError, EncryptError, InsufficientSizeError, UnbufferedStatus,
};

const RECORD: usize = 16 * 1024 + 256; // TLS の1かたまりの最大（16KB + ヘッダなど）

pub enum Error {
    Connect,             // TCP でつながらなかった
    Io,                  // TCP が途中で切れた
    Tls(rustls::Error),  // 証明書がおかしい、など
}

impl Error {
    pub fn message(&self) -> String {
        match self {
            Error::Connect => "TCP connect failed".to_string(),
            Error::Io => "TCP error".to_string(),
            Error::Tls(error) => alloc::format!("TLS: {error}"),
        }
    }
}

impl From<rustls::Error> for Error {
    fn from(error: rustls::Error) -> Error {
        Error::Tls(error)
    }
}

// 今の時刻を rustls に教える（証明書の有効期限を確かめるのに使う）
#[derive(Debug)]
struct Clock;

impl rustls::time_provider::TimeProvider for Clock {
    fn current_time(&self) -> Option<UnixTime> {
        Some(UnixTime::since_unix_epoch(core::time::Duration::from_secs(kingy::time())))
    }
}

// どの接続も同じ設定を使う（前につないだ相手の覚え書きも、この中にある）
fn config() -> Result<Arc<rustls::ClientConfig>, Error> {
    static mut CONFIG: Option<Arc<rustls::ClientConfig>> = None;
    let slot = unsafe { &mut *(&raw mut CONFIG) }; // アプリは1つの流れでしか動かない
    if let Some(config) = slot {
        return Ok(config.clone());
    }
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    // AES 用の命令がない CPU では ChaCha20 の方が速いので、先に並べて相手に選んでもらう
    let mut provider = rustls_rustcrypto::provider();
    provider.cipher_suites.sort_by_key(|suite| !alloc::format!("{:?}", suite.suite()).contains("CHACHA20"));
    let mut config = rustls::ClientConfig::builder_with_details(Arc::new(provider), Arc::new(Clock))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.resumption = rustls::client::Resumption::store(Arc::new(sessions::Sessions::default()));
    Ok(slot.insert(Arc::new(config)).clone())
}

// process_tls_records を1回呼んだ結果
enum Event {
    Progress,  // 何かやった。もう一度呼んで
    NeedRead,  // 相手からのデータが要る
    Ready,     // 準備完了（送れる・受け取れる）
    Sent,      // 頼まれたデータを送った
    PeerClosed,
    Closed,
}

pub struct TlsStream {
    conn: UnbufferedClientConnection,
    tcp: u64,
    incoming: Vec<u8>, // TCP で受け取った、まだ復号していないデータ
    incoming_used: usize,
    outgoing: Vec<u8>, // これから TCP で送るデータ
    outgoing_used: usize,
    plaintext: Vec<u8>, // 復号できたが、まだ read で渡していないデータ
    peer_closed: bool,
}

impl TlsStream {
    // host の証明書を確かめながら、ip:port に TLS でつなぐ
    pub fn connect(host: &str, ip: [u8; 4], port: u16) -> Result<TlsStream, Error> {
        let tcp = kingy::tcp_connect(ip, port).ok_or(Error::Connect)?;
        TlsStream::handshake(host, tcp)
    }

    // つないだ TCP（tcp）の上で、host の証明書を確かめながら握手する。失敗したら tcp は閉じる
    pub fn handshake(host: &str, tcp: u64) -> Result<TlsStream, Error> {
        let mut stream = TlsStream::start(host, tcp)?;
        match stream.shake(true) {
            Ok(_) => Ok(stream),
            Err(error) => {
                kingy::tcp_close(tcp);
                Err(error)
            }
        }
    }

    // 握手の支度だけする。shake が true を返すまで、読み書きはできない。失敗したら tcp は閉じる
    pub fn start(host: &str, tcp: u64) -> Result<TlsStream, Error> {
        let conn = match TlsStream::client(host) {
            Ok(conn) => conn,
            Err(error) => {
                kingy::tcp_close(tcp);
                return Err(error);
            }
        };
        Ok(TlsStream {
            conn,
            tcp,
            incoming: vec![0; RECORD],
            incoming_used: 0,
            outgoing: vec![0; RECORD],
            outgoing_used: 0,
            plaintext: Vec::new(),
            peer_closed: false,
        })
    }

    // 握手（鍵の交換と証明書の確認）を進める。終わったら true。wait でなければ、相手からのデータを待たずに false
    pub fn shake(&mut self, wait: bool) -> Result<bool, Error> {
        loop {
            match self.step(None)? {
                Event::Ready => return Ok(true),
                Event::NeedRead => match if wait { self.fill().map(Some)? } else { self.try_fill()? } {
                    Some(true) => {}
                    Some(false) => return Err(Error::Io),
                    None => return Ok(false),
                },
                Event::Progress | Event::Sent => {}
                Event::PeerClosed | Event::Closed => return Err(Error::Io),
            }
        }
    }

    fn client(host: &str) -> Result<UnbufferedClientConnection, Error> {
        let name = ServerName::try_from(host.to_string()).map_err(|_| Error::Tls(rustls::Error::General("bad host name".into())))?;
        Ok(UnbufferedClientConnection::new(config()?, name)?)
    }

    // 暗号の名前（TLS13_CHACHA20_POLY1305_SHA256 など）
    pub fn cipher_suite(&self) -> String {
        self.conn
            .negotiated_cipher_suite()
            .map(|suite| alloc::format!("{:?}", suite.suite()))
            .unwrap_or_default()
    }

    pub fn write_all(&mut self, data: &[u8]) -> Result<(), Error> {
        loop {
            match self.step(Some(data))? {
                Event::Sent => return Ok(()),
                Event::NeedRead => {
                    if !self.fill()? {
                        return Err(Error::Io);
                    }
                }
                Event::Progress | Event::Ready => {}
                Event::PeerClosed | Event::Closed => return Err(Error::Io),
            }
        }
    }

    // 復号したデータを buf に渡す。0 は相手が送り終わった
    pub fn read(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        loop {
            if !self.plaintext.is_empty() {
                let n = buf.len().min(self.plaintext.len());
                buf[..n].copy_from_slice(&self.plaintext[..n]);
                self.plaintext.drain(..n);
                return Ok(n);
            }
            if self.peer_closed {
                return Ok(0);
            }
            match self.step(None)? {
                Event::Progress | Event::Sent | Event::PeerClosed => {}
                Event::NeedRead | Event::Ready => {
                    if !self.fill()? {
                        return Ok(0); // TLS のお別れ（close_notify）なしで TCP が閉じた
                    }
                }
                Event::Closed => return Ok(0),
            }
        }
    }

    // 待たない read。復号できたデータがあれば buf に渡す。まだなければ None
    pub fn try_read(&mut self, buf: &mut [u8]) -> Result<Option<usize>, Error> {
        loop {
            if !self.plaintext.is_empty() || self.peer_closed {
                return self.read(buf).map(Some); // 渡せるものがあるので、待たずに戻る
            }
            match self.step(None)? {
                Event::Progress | Event::Sent | Event::PeerClosed => {}
                Event::NeedRead | Event::Ready => match self.try_fill()? {
                    Some(true) => {}
                    Some(false) => return Ok(Some(0)), // TLS のお別れ（close_notify）なしで TCP が閉じた
                    None => return Ok(None),
                },
                Event::Closed => return Ok(Some(0)),
            }
        }
    }

    // お別れ（close_notify）を送って、TCP を閉じる
    pub fn close(mut self) {
        let UnbufferedStatus { state, .. } = self.conn.process_tls_records(&mut self.incoming[..self.incoming_used]);
        if let Ok(ConnectionState::WriteTraffic(mut state)) = state {
            if let Ok(n) = state.queue_close_notify(&mut self.outgoing) {
                kingy::tcp_send(self.tcp, &self.outgoing[..n]);
            }
        }
        kingy::tcp_close(self.tcp);
    }

    // TCP で受け取って incoming に足す。相手が閉じていたら false
    fn fill(&mut self) -> Result<bool, Error> {
        if self.incoming.len() - self.incoming_used < RECORD {
            self.incoming.resize(self.incoming_used + RECORD, 0);
        }
        match kingy::tcp_recv(self.tcp, &mut self.incoming[self.incoming_used..]) {
            Some(0) => Ok(false),
            Some(n) => {
                self.incoming_used += n;
                Ok(true)
            }
            None => Err(Error::Io),
        }
    }

    // 待たない fill。TCP に届いている分だけ incoming に足す。まだ届いていなければ None
    fn try_fill(&mut self) -> Result<Option<bool>, Error> {
        if self.incoming.len() - self.incoming_used < RECORD {
            self.incoming.resize(self.incoming_used + RECORD, 0);
        }
        match kingy::tcp_try_recv(self.tcp, &mut self.incoming[self.incoming_used..]) {
            kingy::TcpRecv::Data(n) => {
                self.incoming_used += n;
                Ok(Some(true))
            }
            kingy::TcpRecv::NotYet => Ok(None),
            kingy::TcpRecv::End => Ok(Some(false)),
            kingy::TcpRecv::Closed => Err(Error::Io),
        }
    }

    fn send_outgoing(&mut self) -> Result<(), Error> {
        if self.outgoing_used > 0 {
            kingy::tcp_send(self.tcp, &self.outgoing[..self.outgoing_used]).ok_or(Error::Io)?;
            self.outgoing_used = 0;
        }
        Ok(())
    }

    // rustls に1回聞いて、言われたことをやる
    fn step(&mut self, send: Option<&[u8]>) -> Result<Event, Error> {
        let UnbufferedStatus { mut discard, state } = self.conn.process_tls_records(&mut self.incoming[..self.incoming_used]);
        let event = match state? {
            ConnectionState::ReadTraffic(mut state) => {
                while let Some(record) = state.next_record() {
                    let AppDataRecord { discard: used, payload } = record?;
                    discard += used;
                    self.plaintext.extend_from_slice(payload);
                }
                Event::Progress
            }
            ConnectionState::EncodeTlsData(mut state) => {
                loop {
                    match state.encode(&mut self.outgoing[self.outgoing_used..]) {
                        Ok(n) => {
                            self.outgoing_used += n;
                            break;
                        }
                        Err(EncodeError::InsufficientSize(InsufficientSizeError { required_size })) => {
                            self.outgoing.resize(self.outgoing_used + required_size, 0);
                        }
                        Err(_) => return Err(Error::Tls(rustls::Error::General("encode failed".into()))),
                    }
                }
                Event::Progress
            }
            ConnectionState::TransmitTlsData(state) => {
                kingy::tcp_send(self.tcp, &self.outgoing[..self.outgoing_used]).ok_or(Error::Io)?;
                self.outgoing_used = 0;
                state.done();
                Event::Progress
            }
            ConnectionState::BlockedHandshake => Event::NeedRead,
            ConnectionState::WriteTraffic(mut state) => match send {
                Some(data) => {
                    loop {
                        match state.encrypt(data, &mut self.outgoing[self.outgoing_used..]) {
                            Ok(n) => {
                                self.outgoing_used += n;
                                break;
                            }
                            Err(EncryptError::InsufficientSize(InsufficientSizeError { required_size })) => {
                                self.outgoing.resize(self.outgoing_used + required_size, 0);
                            }
                            Err(_) => return Err(Error::Tls(rustls::Error::General("encrypt failed".into()))),
                        }
                    }
                    self.send_outgoing()?;
                    Event::Sent
                }
                None => Event::Ready,
            },
            ConnectionState::PeerClosed => {
                self.peer_closed = true;
                Event::PeerClosed
            }
            ConnectionState::Closed => Event::Closed,
            _ => Event::Progress, // ReadEarlyData（サーバー側でしか起きない）など
        };
        if discard > 0 {
            self.incoming.copy_within(discard..self.incoming_used, 0);
            self.incoming_used -= discard;
        }
        Ok(event)
    }
}
