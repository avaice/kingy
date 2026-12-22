//! 暗号化された PDF。パスワードなしで開けるもの（印刷などの制限だけのもの）を読む
use aes::cipher::{Array, BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use aes::{Aes128, Aes256};
use alloc::vec;
use alloc::vec::Vec;
use sha2::{Digest, Sha256, Sha384, Sha512};

const PAD: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08, 0x2E, 0x2E, 0x00,
    0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Method {
    None,
    Rc4,
    Aes, // 鍵が 16 byte なら AESV2、32 byte なら AESV3
}

pub struct Crypt {
    key: Vec<u8>,
    pub streams: Method,
    pub strings: Method,
    pub metadata: bool,
}

/// /Encrypt の値
pub struct Params<'a> {
    pub revision: i64,
    pub length: usize, // 鍵の長さ（byte）
    pub owner: &'a [u8],
    pub user: &'a [u8],
    pub user_key: &'a [u8],
    pub permissions: i64,
    pub id: &'a [u8],
    pub streams: Method,
    pub strings: Method,
    pub metadata: bool,
}

impl Crypt {
    /// 空のパスワードで鍵を作る。合わなければ None
    pub fn open(p: &Params) -> Option<Crypt> {
        let key = if p.revision >= 5 { key_256(p)? } else { key_128(p)? };
        Some(Crypt { key, streams: p.streams, strings: p.strings, metadata: p.metadata })
    }

    pub fn decrypt(&self, method: Method, (number, generation): (u32, u16), data: &[u8]) -> Vec<u8> {
        if method == Method::None {
            return data.to_vec();
        }
        if self.key.len() == 32 && method == Method::Aes {
            return cbc(&self.key, data);
        }
        let mut seed = self.key.clone();
        seed.extend_from_slice(&number.to_le_bytes()[..3]);
        seed.extend_from_slice(&generation.to_le_bytes());
        if method == Method::Aes {
            seed.extend_from_slice(b"sAlT");
        }
        let hash = md5(&seed);
        let key = &hash[..(self.key.len() + 5).min(16)];
        if method == Method::Aes { cbc(key, data) } else { rc4(key, data) }
    }
}

fn key_128(p: &Params) -> Option<Vec<u8>> {
    let length = if p.revision == 2 { 5 } else { p.length.clamp(5, 16) };
    let mut seed = PAD.to_vec();
    seed.extend_from_slice(p.owner.get(..32)?);
    seed.extend_from_slice(&(p.permissions as u32).to_le_bytes());
    seed.extend_from_slice(p.id);
    if p.revision >= 4 && !p.metadata {
        seed.extend_from_slice(&[0xFF; 4]);
    }
    let mut hash = md5(&seed);
    if p.revision >= 3 {
        for _ in 0..50 {
            hash = md5(&hash[..length]);
        }
    }
    let key = hash[..length].to_vec();
    let user = p.user;
    let matches = if p.revision == 2 {
        rc4(&key, &PAD) == user.get(..32)?
    } else {
        let mut seed = PAD.to_vec();
        seed.extend_from_slice(p.id);
        let mut check = md5(&seed).to_vec();
        for i in 0..20u8 {
            let key: Vec<u8> = key.iter().map(|b| b ^ i).collect();
            check = rc4(&key, &check);
        }
        check == user.get(..16)?
    };
    matches.then_some(key)
}

fn key_256(p: &Params) -> Option<Vec<u8>> {
    let user = p.user.get(..48)?;
    if hash_256(p.revision, &user[32..40]) != user[..32] {
        return None;
    }
    let key = hash_256(p.revision, &user[40..48]);
    let mut out = p.user_key.get(..32)?.to_vec();
    decrypt_blocks(&key, [0; 16], &mut out);
    Some(out)
}

// 空のパスワードのハッシュ（ISO 32000-2 の 2.B）
fn hash_256(revision: i64, salt: &[u8]) -> [u8; 32] {
    let mut k: Vec<u8> = Sha256::digest(salt).to_vec();
    if revision >= 6 {
        let mut round = 0;
        loop {
            let mut e = k.repeat(64);
            let aes = Aes128::new(&Array(k[..16].try_into().unwrap()));
            let mut last: [u8; 16] = k[16..32].try_into().unwrap();
            for chunk in e.chunks_exact_mut(16) {
                chunk.iter_mut().zip(last).for_each(|(b, l)| *b ^= l);
                let mut block = Array(<[u8; 16]>::try_from(&*chunk).unwrap());
                aes.encrypt_block(&mut block);
                last = block.0;
                chunk.copy_from_slice(&last);
            }
            k = match e[..16].iter().map(|&b| u32::from(b)).sum::<u32>() % 3 {
                0 => Sha256::digest(&e).to_vec(),
                1 => Sha384::digest(&e).to_vec(),
                _ => Sha512::digest(&e).to_vec(),
            };
            round += 1;
            if round >= 64 && usize::from(*e.last().unwrap()) + 32 <= round {
                break;
            }
        }
    }
    k[..32].try_into().unwrap()
}

fn decrypt_blocks(key: &[u8], mut last: [u8; 16], data: &mut [u8]) {
    enum Cipher {
        Short(Aes128),
        Long(Aes256),
    }
    let cipher = match (<[u8; 16]>::try_from(key), <[u8; 32]>::try_from(key)) {
        (Ok(key), _) => Cipher::Short(Aes128::new(&Array(key))),
        (_, Ok(key)) => Cipher::Long(Aes256::new(&Array(key))),
        _ => return,
    };
    for chunk in data.chunks_exact_mut(16) {
        let next: [u8; 16] = (&*chunk).try_into().unwrap();
        let mut block = Array(next);
        match &cipher {
            Cipher::Short(aes) => aes.decrypt_block(&mut block),
            Cipher::Long(aes) => aes.decrypt_block(&mut block),
        }
        chunk.iter_mut().zip(block.0).zip(last).for_each(|((out, b), l)| *out = b ^ l);
        last = next;
    }
}

// 先頭の 16 byte が初期値、末尾に詰め物がある
fn cbc(key: &[u8], data: &[u8]) -> Vec<u8> {
    let Some((first, rest)) = data.split_first_chunk::<16>() else { return Vec::new() };
    let mut out = rest[..rest.len() / 16 * 16].to_vec();
    decrypt_blocks(key, *first, &mut out);
    if let Some(&pad @ 1..=16) = out.last() {
        out.truncate(out.len() - usize::from(pad));
    }
    out
}

fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut s: [u8; 256] = core::array::from_fn(|i| i as u8);
    let mut j = 0u8;
    for i in 0..256 {
        j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
        s.swap(i, usize::from(j));
    }
    let (mut i, mut j) = (0u8, 0u8);
    data.iter()
        .map(|b| {
            i = i.wrapping_add(1);
            j = j.wrapping_add(s[usize::from(i)]);
            s.swap(usize::from(i), usize::from(j));
            b ^ s[usize::from(s[usize::from(i)].wrapping_add(s[usize::from(j)]))]
        })
        .collect()
}

fn md5(data: &[u8]) -> [u8; 16] {
    const SHIFTS: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
    let table: [u32; 64] = core::array::from_fn(|i| (libm::fabs(libm::sin(i as f64 + 1.0)) * 4294967296.0) as u32);
    let mut padded = vec![0u8; (data.len() + 9).div_ceil(64) * 64];
    padded[..data.len()].copy_from_slice(data);
    padded[data.len()] = 0x80;
    let end = padded.len() - 8;
    padded[end..].copy_from_slice(&(data.len() as u64 * 8).to_le_bytes());
    let mut state = [0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476];
    for chunk in padded.chunks_exact(64) {
        let m: [u32; 16] = core::array::from_fn(|i| u32::from_le_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap()));
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => (b & c | !b & d, i),
                1 => (d & b | !d & c, (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), 7 * i % 16),
            };
            let sum = a.wrapping_add(f).wrapping_add(table[i]).wrapping_add(m[g]);
            (a, d, c) = (d, c, b);
            b = b.wrapping_add(sum.rotate_left(SHIFTS[i / 16][i % 4]));
        }
        for (s, v) in state.iter_mut().zip([a, b, c, d]) {
            *s = s.wrapping_add(v);
        }
    }
    let mut out = [0; 16];
    out.chunks_exact_mut(4).zip(state).for_each(|(o, s)| o.copy_from_slice(&s.to_le_bytes()));
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn md5() {
        assert_eq!(
            super::md5(b"abc"),
            [0x90, 0x01, 0x50, 0x98, 0x3c, 0xd2, 0x4f, 0xb0, 0xd6, 0x96, 0x3f, 0x7d, 0x28, 0xe1, 0x7f, 0x72]
        );
    }

    #[test]
    fn rc4() {
        assert_eq!(super::rc4(b"Key", b"Plaintext"), [0xBB, 0xF3, 0x16, 0xE8, 0xD9, 0x40, 0xAF, 0x0A, 0xD3]);
    }
}
