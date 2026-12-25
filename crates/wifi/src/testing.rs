// 試験で AP の役をする部品（wpa.rs の試験と、ドライバの試験が使う）
use crate::crypto::{aes_wrap, hmac_sha1, prf};
use crate::frame::RSN_IE;
use crate::wpa::{DATA, DATA_LENGTH, DESCRIPTOR, DESCRIPTOR_RSN, KEY_INFO, KEY_LENGTH, MIC, NONCE, REPLAY, TYPE_KEY, VERSION_AES};
use crate::Mac;

// AP 側の鍵（PTK = KCK 16、KEK 16、TK 16）。鍵の計算は子機側と別に書く
pub struct Authenticator {
    pub ptk: [u8; 48],
}

impl Authenticator {
    // PMK、双方のアドレスと nonce から PTK を計算する（IEEE 802.11 の PRF）
    pub fn new(pmk: &[u8; 32], aa: &Mac, spa: &Mac, anonce: &[u8; 32], snonce: &[u8; 32]) -> Authenticator {
        let mut seed = [0u8; 76];
        seed[..6].copy_from_slice(aa.min(spa));
        seed[6..12].copy_from_slice(aa.max(spa));
        seed[12..44].copy_from_slice(anonce.min(snonce));
        seed[44..].copy_from_slice(anonce.max(snonce));
        let mut ptk = [0u8; 48];
        prf(pmk, b"Pairwise key expansion", &seed, &mut ptk);
        Authenticator { ptk }
    }

    // EAPOL-Key の MIC を計算して書く（frame は EAPOL の先頭から。MIC の欄は 0 にしてから計算）
    pub fn sign(&self, frame: &mut [u8]) {
        frame[MIC..MIC + 16].fill(0);
        let digest = hmac_sha1(&self.ptk[..16], &[frame]);
        frame[MIC..MIC + 16].copy_from_slice(&digest[..16]);
    }

    // MIC が合っているか
    pub fn mic_ok(&self, frame: &[u8]) -> bool {
        let digest = hmac_sha1(&self.ptk[..16], &[&frame[..MIC], &[0; 16], &frame[MIC + 16..]]);
        digest[..16] == frame[MIC..MIC + 16]
    }

    // メッセージ 3 の Key Data（RSN 要素 + GTK の KDE を KEK で包んだもの）を out（64 byte 以上）に書き、長さを返す
    pub fn gtk_data(&self, index: u8, gtk: &[u8; 16], out: &mut [u8]) -> usize {
        let mut plain = [0u8; 48];
        plain[..RSN_IE.len()].copy_from_slice(&RSN_IE);
        let at = RSN_IE.len();
        plain[at..at + 8].copy_from_slice(&[0xDD, 22, 0x00, 0x0F, 0xAC, 1, index, 0]);
        plain[at + 8..at + 24].copy_from_slice(gtk);
        plain[at + 24] = 0xDD; // 埋め草
        assert!(aes_wrap(self.ptk[16..32].try_into().unwrap(), &plain, out));
        plain.len() + 8
    }
}

// EAPOL-Key のフレームを buf に作って長さを返す。info は Key Information（Version は足す）
pub fn key_frame(buf: &mut [u8], info: u16, replay: u64, nonce: &[u8; 32], data: &[u8]) -> usize {
    let len = DATA + data.len();
    buf[..len].fill(0);
    buf[0] = 2;
    buf[1] = TYPE_KEY;
    buf[2..4].copy_from_slice(&((len - 4) as u16).to_be_bytes());
    buf[DESCRIPTOR] = DESCRIPTOR_RSN;
    buf[KEY_INFO..KEY_INFO + 2].copy_from_slice(&(info | VERSION_AES).to_be_bytes());
    buf[KEY_LENGTH..KEY_LENGTH + 2].copy_from_slice(&16u16.to_be_bytes());
    buf[REPLAY..REPLAY + 8].copy_from_slice(&replay.to_be_bytes());
    buf[NONCE..NONCE + 32].copy_from_slice(nonce);
    buf[DATA_LENGTH..DATA].copy_from_slice(&(data.len() as u16).to_be_bytes());
    buf[DATA..len].copy_from_slice(data);
    len
}

// Key Information の bit（wpa.rs と同じ値）
pub const PAIRWISE: u16 = 1 << 3;
pub const INSTALL: u16 = 1 << 6;
pub const ACK: u16 = 1 << 7;
pub const HAS_MIC: u16 = 1 << 8;
pub const SECURE: u16 = 1 << 9;
pub const ENCRYPTED: u16 = 1 << 12;
