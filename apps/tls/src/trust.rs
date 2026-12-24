// ユーザーが確かめた証明書を受け入れる接続（TlsStream::start_accepting）。
// ふつうの確認に通らない証明書（自分で署名したもの、期限切れなど）は、SHA-256 が accepted と同じときだけ受け入れる
use crate::Error;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::Cell;
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};

#[derive(Debug)]
pub struct Trust {
    usual: Arc<WebPkiServerVerifier>,
    accepted: Option<[u8; 32]>,
    rejected: Cell<Option<[u8; 32]>>, // 最後に受け入れなかった証明書
}
unsafe impl Send for Trust {} // アプリは1つの流れでしか動かない
unsafe impl Sync for Trust {}

impl Trust {
    pub fn rejected(&self) -> Option<[u8; 32]> {
        self.rejected.get()
    }
}

impl ServerCertVerifier for Trust {
    fn verify_server_cert(&self, cert: &CertificateDer<'_>, chain: &[CertificateDer<'_>], name: &ServerName<'_>, ocsp: &[u8], now: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        self.rejected.set(None);
        self.usual.verify_server_cert(cert, chain, name, ocsp, now).or_else(|error| {
            let hash: [u8; 32] = Sha256::digest(cert.as_ref()).into();
            if self.accepted == Some(hash) {
                return Ok(ServerCertVerified::assertion());
            }
            self.rejected.set(Some(hash));
            Err(error)
        })
    }

    // 受け入れた証明書でも、相手がその鍵を持っていることは確かめる
    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.usual.verify_tls12_signature(message, cert, signed)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, signed: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.usual.verify_tls13_signature(message, cert, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.usual.supported_verify_schemes()
    }
}

type Kept = (Arc<ClientConfig>, Arc<Trust>);

// accepted ごとに同じ設定を使う（セッションを再開できるのは、同じ設定の接続どうしだけ）
pub fn config(accepted: Option<[u8; 32]>) -> Result<Kept, Error> {
    static mut KEPT: Vec<Kept> = Vec::new();
    let kept = unsafe { &mut *(&raw mut KEPT) }; // アプリは1つの流れでしか動かない
    if let Some(found) = kept.iter().find(|(_, trust)| trust.accepted == accepted) {
        return Ok(found.clone());
    }
    let mut config = crate::build()?;
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let usual = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), config.crypto_provider().clone())
        .build()
        .map_err(|_| Error::Tls(rustls::Error::General("no root certificates".into())))?;
    let trust = Arc::new(Trust { usual, accepted, rejected: Cell::new(None) });
    config.dangerous().set_certificate_verifier(trust.clone());
    let made = (Arc::new(config), trust);
    kept.push(made.clone());
    Ok(made)
}
