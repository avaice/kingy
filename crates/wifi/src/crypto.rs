// WPA2 の鍵の交換に使う暗号
//   SHA-1 と HMAC-SHA1: パスワードから鍵を作る・フレームの改ざんを調べる（MIC）
//   AES-128: アクセスポイントが暗号化して送ってくるグループ鍵を取り出す（AES Key Wrap。包む向きは試験の AP 用）
// 通信の中身の暗号化（CCMP）は ccmp.rs がソフトウェアでする。ここにはない

pub struct Sha1 {
    state: [u32; 5],
    block: [u8; 64],
    used: usize, // block に溜まっている byte 数
    total: u64,  // これまでに入れた byte 数
}

impl Sha1 {
    pub fn new() -> Sha1 {
        Sha1 { state: [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0], block: [0; 64], used: 0, total: 0 }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total += data.len() as u64;
        while !data.is_empty() {
            let n = (64 - self.used).min(data.len());
            self.block[self.used..self.used + n].copy_from_slice(&data[..n]);
            self.used += n;
            data = &data[n..];
            if self.used == 64 {
                compress(&mut self.state, &self.block);
                self.used = 0;
            }
        }
    }

    pub fn finish(mut self) -> [u8; 20] {
        let bits = self.total * 8;
        self.update(&[0x80]);
        while self.used != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        let mut out = [0; 20];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

fn compress(state: &mut [u32; 5], block: &[u8; 64]) {
    let mut w = [0u32; 80];
    for i in 0..16 {
        w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
    }
    for i in 16..80 {
        w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = *state;
    for (i, &word) in w.iter().enumerate() {
        let (f, k) = match i {
            0..20 => ((b & c) | (!b & d), 0x5A827999),
            20..40 => (b ^ c ^ d, 0x6ED9EBA1),
            40..60 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
            _ => (b ^ c ^ d, 0xCA62C1D6),
        };
        let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(word);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = t;
    }
    for (s, v) in state.iter_mut().zip([a, b, c, d, e]) {
        *s = s.wrapping_add(v);
    }
}

// parts をつなげたものの HMAC-SHA1
pub fn hmac_sha1(key: &[u8], parts: &[&[u8]]) -> [u8; 20] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        let mut h = Sha1::new();
        h.update(key);
        k[..20].copy_from_slice(&h.finish());
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha1::new();
    inner.update(&k.map(|b| b ^ 0x36));
    for part in parts {
        inner.update(part);
    }
    let mut outer = Sha1::new();
    outer.update(&k.map(|b| b ^ 0x5C));
    outer.update(&inner.finish());
    outer.finish()
}

// PBKDF2-HMAC-SHA1。WPA2 では パスワードと SSID から 4096 回で 32byte の鍵（PMK）を作る
pub fn pbkdf2_sha1(password: &[u8], salt: &[u8], rounds: u32, out: &mut [u8]) {
    for (i, chunk) in out.chunks_mut(20).enumerate() {
        let index = (i as u32 + 1).to_be_bytes();
        let mut u = hmac_sha1(password, &[salt, &index]);
        let mut t = u;
        for _ in 1..rounds {
            u = hmac_sha1(password, &[&u]);
            for (a, b) in t.iter_mut().zip(u) {
                *a ^= b;
            }
        }
        chunk.copy_from_slice(&t[..chunk.len()]);
    }
}

// 802.11 の PRF: HMAC-SHA1(key, label || 0 || data || i) を out が埋まるまでつなげる
pub fn prf(key: &[u8], label: &[u8], data: &[u8], out: &mut [u8]) {
    for (i, chunk) in out.chunks_mut(20).enumerate() {
        let digest = hmac_sha1(key, &[label, &[0], data, &[i as u8]]);
        chunk.copy_from_slice(&digest[..chunk.len()]);
    }
}

// 長さが同じ2つの列を、時間を変えずに比べる
pub fn equal(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

const SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

const INV_SBOX: [u8; 256] = {
    let mut inv = [0; 256];
    let mut i = 0;
    while i < 256 {
        inv[SBOX[i] as usize] = i as u8;
        i += 1;
    }
    inv
};

fn xtime(b: u8) -> u8 {
    (b << 1) ^ if b & 0x80 != 0 { 0x1b } else { 0 }
}

fn mul(mut a: u8, mut b: u8) -> u8 {
    let mut r = 0;
    while b != 0 {
        if b & 1 != 0 {
            r ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    r
}

// AES-128。表を使わない素直な形（鍵の交換で数回使うだけなので速さはいらない）
pub struct Aes128 {
    round_keys: [[u8; 16]; 11],
}

impl Aes128 {
    pub fn new(key: &[u8; 16]) -> Aes128 {
        let mut w = [[0u8; 4]; 44];
        for i in 0..4 {
            w[i].copy_from_slice(&key[i * 4..i * 4 + 4]);
        }
        let mut rcon = 1u8;
        for i in 4..44 {
            let mut t = w[i - 1];
            if i % 4 == 0 {
                t = [SBOX[t[1] as usize] ^ rcon, SBOX[t[2] as usize], SBOX[t[3] as usize], SBOX[t[0] as usize]];
                rcon = xtime(rcon);
            }
            for j in 0..4 {
                w[i][j] = w[i - 4][j] ^ t[j];
            }
        }
        let mut round_keys = [[0; 16]; 11];
        for (r, key) in round_keys.iter_mut().enumerate() {
            for c in 0..4 {
                key[c * 4..c * 4 + 4].copy_from_slice(&w[r * 4 + c]);
            }
        }
        Aes128 { round_keys }
    }

    pub fn encrypt(&self, block: &mut [u8; 16]) {
        xor(block, &self.round_keys[0]);
        for round in 1..11 {
            for b in block.iter_mut() {
                *b = SBOX[*b as usize];
            }
            shift_rows(block, 1);
            if round != 10 {
                for c in 0..4 {
                    let col = [block[c * 4], block[c * 4 + 1], block[c * 4 + 2], block[c * 4 + 3]];
                    for r in 0..4 {
                        block[c * 4 + r] = mul(col[r], 2) ^ mul(col[(r + 1) % 4], 3) ^ col[(r + 2) % 4] ^ col[(r + 3) % 4];
                    }
                }
            }
            xor(block, &self.round_keys[round]);
        }
    }

    pub fn decrypt(&self, block: &mut [u8; 16]) {
        xor(block, &self.round_keys[10]);
        for round in (0..10).rev() {
            shift_rows(block, 3);
            for b in block.iter_mut() {
                *b = INV_SBOX[*b as usize];
            }
            xor(block, &self.round_keys[round]);
            if round != 0 {
                for c in 0..4 {
                    let col = [block[c * 4], block[c * 4 + 1], block[c * 4 + 2], block[c * 4 + 3]];
                    for r in 0..4 {
                        block[c * 4 + r] = mul(col[r], 14) ^ mul(col[(r + 1) % 4], 11) ^ mul(col[(r + 2) % 4], 13) ^ mul(col[(r + 3) % 4], 9);
                    }
                }
            }
        }
    }
}

fn xor(block: &mut [u8; 16], key: &[u8; 16]) {
    for (b, k) in block.iter_mut().zip(key) {
        *b ^= k;
    }
}

// 行 r を左に r * times だけずらす（times = 1 で ShiftRows、3 で逆向き）
fn shift_rows(block: &mut [u8; 16], times: usize) {
    let copy = *block;
    for r in 1..4 {
        for c in 0..4 {
            block[c * 4 + r] = copy[((c + r * times) % 4) * 4 + r];
        }
    }
}

// AES Key Wrap（RFC 3394）で包む。data は 8byte の倍数で 16byte 以上。out の先頭 data.len() + 8 byte に入り、成功なら true。
// 試験で AP の役をするためのもの
pub fn aes_wrap(kek: &[u8; 16], data: &[u8], out: &mut [u8]) -> bool {
    if data.len() % 8 != 0 || data.len() < 16 || out.len() < data.len() + 8 {
        return false;
    }
    let n = data.len() / 8;
    let aes = Aes128::new(kek);
    let mut a = [0xA6u8; 8];
    out[8..8 + data.len()].copy_from_slice(data);
    for j in 0..6 {
        for i in 1..=n {
            let mut block = [0u8; 16];
            block[..8].copy_from_slice(&a);
            block[8..].copy_from_slice(&out[i * 8..i * 8 + 8]);
            aes.encrypt(&mut block);
            let t = ((n * j + i) as u64).to_be_bytes();
            for k in 0..8 {
                a[k] = block[k] ^ t[k];
            }
            out[i * 8..i * 8 + 8].copy_from_slice(&block[8..]);
        }
    }
    out[..8].copy_from_slice(&a);
    true
}

// AES Key Wrap（RFC 3394）を外す。data は 8byte の倍数で 24byte 以上。中身は out の先頭 data.len() - 8 byte に入る
pub fn aes_unwrap(kek: &[u8; 16], data: &[u8], out: &mut [u8]) -> bool {
    if data.len() % 8 != 0 || data.len() < 24 || out.len() < data.len() - 8 {
        return false;
    }
    let n = data.len() / 8 - 1;
    let aes = Aes128::new(kek);
    let mut a: [u8; 8] = data[..8].try_into().unwrap();
    out[..n * 8].copy_from_slice(&data[8..]);
    for j in (0..6).rev() {
        for i in (1..=n).rev() {
            let t = (n * j + i) as u64;
            let mut block = [0u8; 16];
            for (k, b) in t.to_be_bytes().iter().enumerate() {
                block[k] = a[k] ^ b;
            }
            block[8..].copy_from_slice(&out[(i - 1) * 8..i * 8]);
            aes.decrypt(&mut block);
            a.copy_from_slice(&block[..8]);
            out[(i - 1) * 8..i * 8].copy_from_slice(&block[8..]);
        }
    }
    a == [0xA6; 8]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> [u8; 64] {
        let mut out = [0; 64];
        for (i, pair) in s.as_bytes().chunks(2).enumerate() {
            out[i] = u8::from_str_radix(core::str::from_utf8(pair).unwrap(), 16).unwrap();
        }
        out
    }

    #[test]
    fn sha1_vectors() {
        let mut h = Sha1::new();
        h.update(b"abc");
        assert_eq!(h.finish()[..], hex("a9993e364706816aba3e25717850c26c9cd0d89d")[..20]);
        let mut h = Sha1::new();
        h.update(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq");
        assert_eq!(h.finish()[..], hex("84983e441c3bd26ebaae4aa1f95129e5e54670f1")[..20]);
    }

    #[test]
    fn hmac_rfc2202() {
        let mac = hmac_sha1(b"Jefe", &[b"what do ya want ", b"for nothing?"]);
        assert_eq!(mac[..], hex("effcdf6ae5eb2fa2d27416d5f184df9c259a7c79")[..20]);
        let key = [0xAA; 80];
        let mac = hmac_sha1(&key, &[b"Test Using Larger Than Block-Size Key - Hash Key First"]);
        assert_eq!(mac[..], hex("aa4ae5e15272d00e95705637ce8a3b55ed402112")[..20]);
    }

    #[test]
    fn pmk_ieee80211i_annex() {
        // IEEE 802.11i-2004 H.4.1 の例
        let mut pmk = [0; 32];
        pbkdf2_sha1(b"password", b"IEEE", 4096, &mut pmk);
        assert_eq!(pmk[..], hex("f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e")[..32]);
        pbkdf2_sha1(b"ThisIsAPassword", b"ThisIsASSID", 4096, &mut pmk);
        assert_eq!(pmk[..], hex("0dc0d6eb90555ed6419756b9a15ec3e3209b63df707dd508d14581f8982721af")[..32]);
    }

    #[test]
    fn prf_ieee80211i_annex() {
        // IEEE 802.11i-2004 H.3 の例（test_case 1）
        let key = [0x0b; 20];
        let mut out = [0; 64];
        prf(&key, b"prefix", b"Hi There", &mut out);
        assert_eq!(
            out[..],
            hex("bcd4c650b30b9684951829e0d75f9d54b862175ed9f00606e17d8da35402ffee75df78c3d31e0f889f012120c0862beb67753e7439ae242edb8373698356cf5a")[..]
        );
    }

    #[test]
    fn aes_fips197() {
        let key: [u8; 16] = hex("000102030405060708090a0b0c0d0e0f")[..16].try_into().unwrap();
        let aes = Aes128::new(&key);
        let mut block: [u8; 16] = hex("00112233445566778899aabbccddeeff")[..16].try_into().unwrap();
        aes.encrypt(&mut block);
        assert_eq!(block[..], hex("69c4e0d86a7b0430d8cdb78070b4c55a")[..16]);
        aes.decrypt(&mut block);
        assert_eq!(block[..], hex("00112233445566778899aabbccddeeff")[..16]);
    }

    // RFC 3394 の 4.1（128 bit の KEK で 128 bit の鍵）
    #[test]
    fn wrap_rfc3394() {
        let kek: [u8; 16] = hex("000102030405060708090a0b0c0d0e0f")[..16].try_into().unwrap();
        let data = hex("00112233445566778899aabbccddeeff");
        let mut out = [0; 24];
        assert!(aes_wrap(&kek, &data[..16], &mut out));
        assert_eq!(out[..], hex("1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5")[..24]);
        // 長い鍵は往復で確かめる
        let data = hex("00112233445566778899aabbccddeeff000102030405060708090a0b0c0d0e0f");
        let mut wrapped = [0; 40];
        assert!(aes_wrap(&kek, &data[..32], &mut wrapped));
        let mut back = [0; 32];
        assert!(aes_unwrap(&kek, &wrapped, &mut back));
        assert_eq!(back[..], data[..32]);
        assert!(!aes_wrap(&kek, &data[..12], &mut wrapped));
        assert!(!aes_wrap(&kek, &data[..16], &mut wrapped[..16]));
    }

    #[test]
    fn unwrap_rfc3394() {
        let kek: [u8; 16] = hex("000102030405060708090a0b0c0d0e0f")[..16].try_into().unwrap();
        let wrapped = hex("1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5");
        let mut out = [0; 16];
        assert!(aes_unwrap(&kek, &wrapped[..24], &mut out));
        assert_eq!(out[..], hex("00112233445566778899aabbccddeeff")[..16]);
        let mut broken = wrapped;
        broken[3] ^= 1;
        assert!(!aes_unwrap(&kek, &broken[..24], &mut out));
    }
}
