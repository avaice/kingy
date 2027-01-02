//! QR コードの中身と、スマートフォンが出す BLE の広告
use crate::cbor::Writer;
use crate::{Random, new_key};
use aes::Aes256;
use aes::cipher::{BlockCipherDecrypt, KeyInit};
use alloc::format;
use alloc::string::String;
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use p256::SecretKey;
use p256::elliptic_curve::sec1::ToSec1Point;
use sha2::{Digest, Sha256};

pub const ADVERT: usize = 20; // 暗号化した 16 バイトと、確認用の 4 バイト

/// 番号で決まっている中継サーバー
const SERVERS: [&str; 2] = ["cable.ua5v.com", "cable.auth.com"];

/// secret から作る鍵の使い道
const EID_KEY: u32 = 1;
const TUNNEL_ID: u32 = 2;
const PSK: u32 = 3;

/// 1 回分の QR コード
pub struct Session {
    pub(crate) identity: SecretKey,
    secret: [u8; 16],
    create: bool,
}

/// 広告が指す通り道
#[derive(Debug, PartialEq)]
pub struct Tunnel {
    pub host: String,
    pub path: String,
    pub(crate) psk: [u8; 32],
}

fn derive<const N: usize>(secret: &[u8], salt: &[u8], purpose: u32) -> [u8; N] {
    let mut out = [0; N];
    Hkdf::<Sha256>::new(Some(salt), secret).expand(&purpose.to_le_bytes(), &mut out).expect("短い鍵だけを作る");
    out
}

impl Session {
    /// create はパスキーを作るとき true、使うとき false
    pub fn new(random: Random, create: bool) -> Session {
        let mut secret = [0; 16];
        random(&mut secret);
        Session { identity: new_key(random), secret, create }
    }

    /// QR コードにする URL。now は UNIX 時刻（秒）
    pub fn url(&self, now: u64) -> String {
        let mut out = Writer::default();
        out.map(6);
        out.int(0).bytes(self.identity.public_key().to_sec1_point(true).as_bytes());
        out.int(1).bytes(&self.secret);
        out.int(2).int(SERVERS.len() as i64);
        out.int(3).int(now as i64);
        out.int(4).bool(false); // 次から QR コードを省く登録はしない
        out.int(5).text(if self.create { "mc" } else { "ga" });
        digits(&out.0)
    }

    /// 広告を復号する。この QR コードを読み取ったスマートフォンのものでなければ None
    pub fn open(&self, advert: &[u8]) -> Option<Tunnel> {
        let advert: &[u8; ADVERT] = advert.try_into().ok()?;
        let (sealed, tag) = advert.split_at(16);
        let key: [u8; 64] = derive(&self.secret, &[], EID_KEY);
        let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&key[32..]).ok()?;
        mac.update(sealed);
        mac.verify_truncated_left(tag).ok()?;
        let mut block = aes::Block::try_from(sealed).ok()?;
        Aes256::new_from_slice(&key[..32]).ok()?.decrypt_block(&mut block);
        // 予約（0）、乱数 10 バイト、経路の番号 3 バイト、サーバーの番号 2 バイト
        let eid: [u8; 16] = block.into();
        if eid[0] != 0 {
            return None;
        }
        let host = server(u16::from_le_bytes([eid[14], eid[15]]))?;
        let id: [u8; 16] = derive(&self.secret, &[], TUNNEL_ID);
        Some(Tunnel { host, path: format!("/cable/connect/{}/{}", hex(&eid[11..14]), hex(&id)), psk: derive(&self.secret, &eid, PSK) })
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02X}")).collect()
}

/// QR コードに小さく入るように、7 バイトずつ 17 桁の数字にする
fn digits(bytes: &[u8]) -> String {
    const WIDTHS: [usize; 8] = [0, 3, 5, 8, 10, 13, 15, 17];
    let mut out = String::from("FIDO:/");
    for chunk in bytes.chunks(7) {
        let value = chunk.iter().rev().fold(0u64, |value, &byte| value << 8 | byte as u64);
        out.push_str(&format!("{value:0width$}", width = WIDTHS[chunk.len()]));
    }
    out
}

/// 中継サーバーの名前。256 からの番号は、番号のハッシュから作る
fn server(id: u16) -> Option<String> {
    if id < 256 {
        return SERVERS.get(id as usize).map(|&name| name.into());
    }
    let hash = Sha256::new().chain_update(b"caBLEv2 tunnel server domain").chain_update(id.to_le_bytes()).chain_update([0]).finalize();
    let mut value = u64::from_le_bytes(hash[..8].try_into().ok()?);
    let end = [".com", ".org", ".net", ".info"][(value & 3) as usize];
    value >>= 2;
    let mut name = String::from("cable.");
    while value != 0 {
        name.push(b"abcdefghijklmnopqrstuvwxyz234567"[(value & 31) as usize] as char);
        value >>= 5;
    }
    name.push_str(end);
    Some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(secret: [u8; 16]) -> Session {
        Session { identity: SecretKey::from_slice(&[1; 32]).unwrap(), secret, create: false }
    }

    // ほかの実装（webauthn-authenticator-rs）のテストと同じ値
    #[test]
    fn opens_known_advert() {
        let session = session([1, 254, 166, 247, 196, 128, 116, 147, 220, 37, 111, 158, 172, 247, 86, 201]);
        let mut advert = [2, 125, 132, 237, 96, 118, 181, 94, 36, 124, 131, 15, 130, 149, 94, 77, 18, 110, 127, 67];
        let tunnel = session.open(&advert).unwrap();
        assert_eq!(tunnel.host, "cable.ua5v.com");
        assert_eq!(tunnel.path, "/cable/connect/026555/367CBBF5F5085DF4098476AFE4B9B1D2");
        assert_eq!(session.open(&advert[..19]), None);
        advert[3] ^= 1;
        assert_eq!(session.open(&advert), None);
    }

    #[test]
    fn names_servers() {
        assert_eq!(server(1).unwrap(), "cable.auth.com");
        assert_eq!(server(2), None);
        assert_eq!(server(266).unwrap(), "cable.wufkweyy3uaxb.com");
        assert_eq!(server(0xF980).unwrap(), "cable.my4kstlhndi4c.net");
    }

    #[test]
    fn writes_digits() {
        assert_eq!(digits(&[0x61, 0x62, 0xFF]), "FIDO:/16736865");
        assert_eq!(digits(&[0; 8]), "FIDO:/00000000000000000000");
    }
}
