// サーバーとの接続。http:// は TCP のまま、https:// は TLS でつなぐ
use crate::http::Url;
use alloc::string::{String, ToString};
use tls::TlsStream;

pub enum Stream {
    Plain(u64),
    Tls(TlsStream),
}

impl Stream {
    pub fn connect(url: &Url) -> Result<Stream, String> {
        let ip = match url.ip() {
            Some(ip) => ip,
            None => kingy::dns_resolve_with_error(url.host.as_bytes())?,
        };
        if url.tls {
            TlsStream::connect(&url.host, ip, url.port).map(Stream::Tls).map_err(|error| error.message())
        } else {
            kingy::tcp_connect(ip, url.port).map(Stream::Plain).ok_or("TCP connect failed".to_string())
        }
    }

    pub fn write_all(&mut self, data: &[u8]) -> Result<(), String> {
        match self {
            Stream::Plain(tcp) => kingy::tcp_send(*tcp, data).map(|_| ()).ok_or("TCP error".to_string()),
            Stream::Tls(tls) => tls.write_all(data).map_err(|error| error.message()),
        }
    }

    // 待たずに、届いている分だけ buf に受け取る。まだなければ None、相手が送り終わっていたら Some(0)
    pub fn try_read(&mut self, buf: &mut [u8]) -> Result<Option<usize>, String> {
        match self {
            Stream::Plain(tcp) => match kingy::tcp_try_recv(*tcp, buf) {
                kingy::TcpRecv::Data(n) => Ok(Some(n)),
                kingy::TcpRecv::NotYet => Ok(None),
                kingy::TcpRecv::End => Ok(Some(0)),
                kingy::TcpRecv::Closed => Err("TCP error".to_string()),
            },
            Stream::Tls(tls) => tls.try_read(buf).map_err(|error| error.message()),
        }
    }

    pub fn close(self) {
        match self {
            Stream::Plain(tcp) => kingy::tcp_close(tcp),
            Stream::Tls(tls) => tls.close(),
        }
    }
}
