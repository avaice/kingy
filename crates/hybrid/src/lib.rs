//! 近くにあるスマートフォンのパスキーを使う手順（CTAP 2.2 の hybrid transport）
//!
//! 1. `Session` が作る URL を QR コードにして、スマートフォンに読み取ってもらう
//! 2. スマートフォンが近くにあることを示す BLE の広告を、`Session::open` で復号する
//! 3. 広告が指す中継サーバーに `socket` でつなぎ、`noise` で暗号化した通り道を作る
//! 4. `ctap` の要求を 1 つ送り、答えを受け取る
//!
//! `Exchange` が 3 と 4 を受け持つ。通信・時刻・乱数は使う側が渡す。
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod cbor;
pub mod ctap;
mod exchange;
mod noise;
pub mod qr;
mod session;
pub mod socket;

pub use exchange::{Exchange, Progress};
pub use session::{Session, Tunnel};

/// 乱数を入れる。暗号に使えるものを渡す
pub type Random<'a> = &'a mut dyn FnMut(&mut [u8]);

/// 鍵を乱数から作る
fn new_key(random: Random) -> p256::SecretKey {
    loop {
        let mut bytes = [0; 32];
        random(&mut bytes);
        if let Ok(key) = p256::SecretKey::from_slice(&bytes) {
            return key;
        }
    }
}
