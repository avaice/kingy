// 無線LANのうち、機器に依存しない部分
//   ucode: Intel のファームウェアファイル（.ucode）を読む
//   frame: 802.11 のフレームを作る・読む
//   wpa:   WPA2-PSK の鍵の交換（4-way handshake）
//   ccmp:  CCMP（データの暗号）をソフトウェアで行う
//   testing: 試験で AP の役をする部品（feature "testing" か cfg(test)）
//   crypto: SHA-1 / HMAC / PBKDF2 / AES（鍵の交換に使う）
#![no_std]

pub mod ccmp;
pub mod crypto;
pub mod frame;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod ucode;
pub mod wpa;

pub type Mac = [u8; 6];

pub(crate) fn le16(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

pub(crate) fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

pub(crate) fn be16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}
