//! 中継サーバーに中身を見せないための暗号化（Noise の KNpsk0 を、caBLE の決まりで変えたもの）
use crate::{Random, new_key};
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use alloc::vec;
use alloc::vec::Vec;
use hkdf::Hkdf;
use p256::elliptic_curve::sec1::ToSec1Point;
use p256::{PublicKey, SecretKey};
use sha2::{Digest, Sha256};

const PROTOCOL: &[u8; 32] = b"Noise_KNpsk0_P256_AESGCM_SHA256\0";
const PROLOGUE: [u8; 1] = [1]; // QR コードから始めた
const POINT: usize = 65;
const PAD: usize = 32;

fn expand<const N: usize>(chain: &[u8; 32], input: &[u8]) -> [[u8; 32]; N] {
    let mut bytes = vec![0; N * 32];
    Hkdf::<Sha256>::new(Some(chain), input).expand(&[], &mut bytes).expect("短い鍵だけを作る");
    core::array::from_fn(|i| bytes[i * 32..][..32].try_into().unwrap())
}

fn point(key: &SecretKey) -> Vec<u8> {
    key.public_key().to_sec1_point(false).as_bytes().to_vec()
}

fn shared(key: &SecretKey, other: &PublicKey) -> [u8; 32] {
    let secret = p256::ecdh::diffie_hellman(key.to_nonzero_scalar(), other.as_affine());
    (*secret.raw_secret_bytes()).into()
}

pub struct Handshake {
    chain: [u8; 32],
    hash: [u8; 32],
    key: [u8; 32],
    used: u32, // この key で暗号化・復号した回数
    ephemeral: SecretKey,
}

impl Handshake {
    /// 始める。相手に送る最初の 1 通も返す
    pub fn start(identity: &SecretKey, psk: &[u8; 32], random: Random) -> (Handshake, Vec<u8>) {
        let mut noise = Handshake { chain: *PROTOCOL, hash: *PROTOCOL, key: [0; 32], used: 0, ephemeral: new_key(random) };
        noise.mix_hash(&PROLOGUE);
        noise.mix_hash(&point(identity));
        let [chain, hash, key] = expand(&noise.chain, psk);
        (noise.chain, noise.key) = (chain, key);
        noise.mix_hash(&hash);
        let mut message = point(&noise.ephemeral);
        noise.mix_hash(&message);
        noise.mix_key(&message);
        let sealed = noise.cipher().encrypt(&noise.nonce(), Payload { msg: &[], aad: &noise.hash }).expect("空の文は必ず暗号化できる");
        noise.mix_hash(&sealed);
        noise.used += 1;
        message.extend(sealed);
        (noise, message)
    }

    /// 相手の返事を確かめて、通り道を作る
    pub fn finish(mut self, identity: &SecretKey, reply: &[u8]) -> Option<Channel> {
        let (theirs, sealed) = reply.split_at_checked(POINT)?;
        let other = PublicKey::from_sec1_bytes(theirs).ok()?;
        self.mix_hash(theirs);
        self.mix_key(theirs);
        self.mix_key(&shared(&self.ephemeral, &other));
        self.mix_key(&shared(identity, &other));
        let empty = self.cipher().decrypt(&self.nonce(), Payload { msg: sealed, aad: &self.hash }).ok()?;
        let [send, receive] = expand(&self.chain, &[]);
        empty.is_empty().then_some(Channel { send: Half { key: send, used: 0 }, receive: Half { key: receive, used: 0 }, old: false })
    }

    fn mix_hash(&mut self, data: &[u8]) {
        self.hash = Sha256::new().chain_update(self.hash).chain_update(data).finalize().into();
    }

    fn mix_key(&mut self, input: &[u8]) {
        [self.chain, self.key] = expand(&self.chain, input);
        self.used = 0;
    }

    fn cipher(&self) -> Aes256Gcm {
        Aes256Gcm::new(&self.key.into())
    }

    fn nonce(&self) -> Nonce<aes_gcm::aead::consts::U12> {
        let mut nonce = [0; 12];
        nonce[..4].copy_from_slice(&self.used.to_be_bytes()); // Noise の決まりとは位置が違う
        nonce.into()
    }
}

struct Half {
    key: [u8; 32],
    used: u32,
}

impl Half {
    // old は、CTAP 2.2 より前の形（番号の置き方と、確かめる 1 バイトが違う）
    fn nonce(&self, old: bool) -> [u8; 12] {
        let mut nonce = [0; 12];
        if old { nonce[..4].copy_from_slice(&self.used.to_le_bytes()) } else { nonce[8..].copy_from_slice(&self.used.to_be_bytes()) }
        nonce
    }
}

fn extra(old: bool) -> &'static [u8] {
    if old { &[2] } else { &[] }
}

/// 暗号化した通り道
pub struct Channel {
    send: Half,
    receive: Half,
    old: bool,
}

impl Channel {
    pub fn seal(&mut self, message: &[u8]) -> Option<Vec<u8>> {
        // 長さを隠すために埋め、最後に埋めた数を書く
        let mut padded = message.to_vec();
        padded.resize((message.len() + PAD) / PAD * PAD, 0);
        *padded.last_mut()? = (padded.len() - message.len() - 1) as u8;
        let sealed = Aes256Gcm::new(&self.send.key.into()).encrypt(&self.send.nonce(self.old).into(), Payload { msg: &padded, aad: extra(self.old) }).ok()?;
        self.send.used = self.send.used.checked_add(1)?;
        Some(sealed)
    }

    pub fn open(&mut self, sealed: &[u8]) -> Option<Vec<u8>> {
        let cipher = Aes256Gcm::new(&self.receive.key.into());
        let open = |old| cipher.decrypt(&self.receive.nonce(old).into(), Payload { msg: sealed, aad: extra(old) }).ok();
        // 最初の 1 通で、相手の形が分かる
        let first = self.receive.used == 0;
        let (old, mut message) = open(self.old).map(|message| (self.old, message)).or_else(|| first.then(|| open(true).map(|message| (true, message)))?)?;
        self.old = old;
        self.receive.used = self.receive.used.checked_add(1)?;
        let pad = *message.last()? as usize + 1;
        message.truncate(message.len().checked_sub(pad)?);
        Some(message)
    }
}

/// 相手（スマートフォン）の側。identity は QR コードの公開鍵
#[cfg(test)]
pub(crate) fn answer(identity: &PublicKey, psk: &[u8; 32], message: &[u8], random: Random) -> Option<(Channel, Vec<u8>)> {
    let (theirs, sealed) = message.split_at_checked(POINT)?;
    let other = PublicKey::from_sec1_bytes(theirs).ok()?;
    let mut noise = Handshake { chain: *PROTOCOL, hash: *PROTOCOL, key: [0; 32], used: 0, ephemeral: new_key(random) };
    noise.mix_hash(&PROLOGUE);
    noise.mix_hash(identity.to_sec1_point(false).as_bytes());
    let [chain, hash, key] = expand(&noise.chain, psk);
    (noise.chain, noise.key) = (chain, key);
    noise.mix_hash(&hash);
    noise.mix_hash(theirs);
    noise.mix_key(theirs);
    noise.cipher().decrypt(&noise.nonce(), Payload { msg: sealed, aad: &noise.hash }).ok()?;
    noise.mix_hash(sealed);
    let mut reply = point(&noise.ephemeral);
    noise.mix_hash(&reply);
    noise.mix_key(&reply);
    noise.mix_key(&shared(&noise.ephemeral, &other));
    noise.mix_key(&shared(&noise.ephemeral, identity));
    reply.extend(noise.cipher().encrypt(&noise.nonce(), Payload { msg: &[], aad: &noise.hash }).ok()?);
    let [receive, send] = expand(&noise.chain, &[]);
    Some((Channel { send: Half { key: send, used: 0 }, receive: Half { key: receive, used: 0 }, old: false }, reply))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(old: bool) -> (Channel, Channel) {
        let channel = |send, receive| Channel { send: Half { key: [send; 32], used: 0 }, receive: Half { key: [receive; 32], used: 0 }, old };
        (channel(1, 2), Channel { old: false, ..channel(2, 1) })
    }

    #[test]
    fn carries_messages_in_both_forms() {
        for old in [false, true] {
            let (mut phone, mut here) = pair(old);
            for len in [0, 1, 31, 32, 33, 300] {
                let message = vec![7; len];
                let sealed = phone.seal(&message).unwrap();
                assert_eq!(sealed.len() % PAD, 16);
                assert_eq!(here.open(&sealed).unwrap(), message);
                assert!(here.open(&sealed).is_none(), "同じものは 2 度受け取らない");
                let sealed = here.seal(&message).unwrap();
                assert_eq!(phone.open(&sealed).unwrap(), message);
            }
        }
    }
}
