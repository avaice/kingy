// CCMP（WPA2 のデータの暗号）をソフトウェアで行う。機器が暗号化してくれないドライバが使う
//   フレーム: ヘッダ + CCMP ヘッダ（8byte）+ 暗号文 + MIC（8byte）
//   暗号は AES-128 の CCM（MIC 8byte・長さ 2byte）
use crate::crypto::Aes128;
use crate::frame::{CCMP_HEADER_SIZE, HEADER_SIZE, PROTECTED};

pub const MIC_SIZE: usize = 8;

const QOS_DATA: u8 = 0x88;
const TO_DS: u8 = 0x01;
const FROM_DS: u8 = 0x02;

// ヘッダの長さ（QoS と 4つ目の番地を数える）
fn header_size(frame: &[u8]) -> usize {
    let mut size = HEADER_SIZE;
    if frame[1] & (TO_DS | FROM_DS) == TO_DS | FROM_DS {
        size += 6;
    }
    if frame[0] & 0x8C == QOS_DATA & 0x8C && frame[0] & 0x80 != 0 {
        size += 2;
    }
    size
}

// 暗号の一回分の数（nonce）と、MIC に含めるヘッダの部分（AAD）
fn nonce_and_aad(frame: &[u8], hdr: usize, pn: u64, nonce: &mut [u8; 13], aad: &mut [u8; 32]) -> usize {
    let qos = hdr == HEADER_SIZE + 2 || hdr == HEADER_SIZE + 8;
    let priority = if qos { frame[hdr - 2] & 0x0F } else { 0 };
    nonce[0] = priority;
    nonce[1..7].copy_from_slice(&frame[10..16]);
    for i in 0..6 {
        nonce[7 + i] = (pn >> (40 - 8 * i)) as u8;
    }
    aad[0] = frame[0] & 0x8F;
    aad[1] = (frame[1] & 0xC7) | PROTECTED;
    if qos {
        aad[1] &= 0x7F;
    }
    aad[2..20].copy_from_slice(&frame[4..22]);
    aad[20] = frame[22] & 0x0F;
    aad[21] = 0;
    let mut len = 22;
    if hdr >= HEADER_SIZE + 6 {
        aad[22..28].copy_from_slice(&frame[24..30]);
        len = 28;
    }
    if qos {
        aad[len] = frame[hdr - 2] & 0x0F;
        aad[len + 1] = 0;
        len += 2;
    }
    len
}

fn xor(block: &mut [u8; 16], data: &[u8]) {
    for (b, d) in block.iter_mut().zip(data) {
        *b ^= d;
    }
}

// CBC-MAC で MIC を求める
fn mic(aes: &Aes128, nonce: &[u8; 13], aad: &[u8], text: &[u8]) -> [u8; 16] {
    let mut x = [0u8; 16];
    x[0] = 0x59;
    x[1..14].copy_from_slice(nonce);
    x[14..16].copy_from_slice(&(text.len() as u16).to_be_bytes());
    aes.encrypt(&mut x);
    let mut head = [0u8; 48];
    head[0..2].copy_from_slice(&(aad.len() as u16).to_be_bytes());
    head[2..2 + aad.len()].copy_from_slice(aad);
    for chunk in head[..(2 + aad.len()).div_ceil(16) * 16].chunks(16) {
        xor(&mut x, chunk);
        aes.encrypt(&mut x);
    }
    for chunk in text.chunks(16) {
        xor(&mut x, chunk);
        aes.encrypt(&mut x);
    }
    x
}

// 鍵の流れ（カウンタ i の分）
fn stream(aes: &Aes128, nonce: &[u8; 13], i: u16) -> [u8; 16] {
    let mut a = [0u8; 16];
    a[0] = 0x01;
    a[1..14].copy_from_slice(nonce);
    a[14..16].copy_from_slice(&i.to_be_bytes());
    aes.encrypt(&mut a);
    a
}

fn ctr(aes: &Aes128, nonce: &[u8; 13], text: &mut [u8]) {
    for (i, chunk) in text.chunks_mut(16).enumerate() {
        let s = stream(aes, nonce, i as u16 + 1);
        for (b, k) in chunk.iter_mut().zip(s.iter()) {
            *b ^= k;
        }
    }
}

// buf[..len] の平文のフレームを暗号化する。ヘッダの後ろに CCMP ヘッダを入れ、後ろに MIC を付ける
// 新しい長さを返す（入らなければ None）
pub fn encrypt(buf: &mut [u8], len: usize, aes: &Aes128, pn: u64, key_id: u8) -> Option<usize> {
    if len < HEADER_SIZE {
        return None;
    }
    let hdr = header_size(buf);
    let total = len + CCMP_HEADER_SIZE + MIC_SIZE;
    if len < hdr || total > buf.len() {
        return None;
    }
    buf[1] |= PROTECTED;
    buf.copy_within(hdr..len, hdr + CCMP_HEADER_SIZE);
    let p = pn.to_le_bytes();
    buf[hdr..hdr + CCMP_HEADER_SIZE].copy_from_slice(&[p[0], p[1], 0, 0x20 | (key_id << 6), p[2], p[3], p[4], p[5]]);
    let (mut nonce, mut aad) = ([0u8; 13], [0u8; 32]);
    let aad_len = nonce_and_aad(buf, hdr, pn, &mut nonce, &mut aad);
    let body = hdr + CCMP_HEADER_SIZE;
    let text_end = len + CCMP_HEADER_SIZE;
    let t = mic(aes, &nonce, &aad[..aad_len], &buf[body..text_end]);
    ctr(aes, &nonce, &mut buf[body..text_end]);
    let s0 = stream(aes, &nonce, 0);
    for i in 0..MIC_SIZE {
        buf[text_end + i] = t[i] ^ s0[i];
    }
    Some(total)
}

// 届いた暗号化されたフレームを復号する。CCMP ヘッダは残し、MIC を除いた長さを返す
// MIC が合わなければ None
pub fn decrypt(frame: &mut [u8], aes: &Aes128) -> Option<usize> {
    if frame.len() < HEADER_SIZE || frame[1] & PROTECTED == 0 {
        return None;
    }
    let hdr = header_size(frame);
    let body = hdr + CCMP_HEADER_SIZE;
    if frame.len() < body + MIC_SIZE || frame[hdr + 3] & 0x20 == 0 {
        return None;
    }
    let c = &frame[hdr..body];
    let pn = [c[7], c[6], c[5], c[4], c[1], c[0]].iter().fold(0u64, |acc, &b| acc << 8 | b as u64);
    let (mut nonce, mut aad) = ([0u8; 13], [0u8; 32]);
    let aad_len = nonce_and_aad(frame, hdr, pn, &mut nonce, &mut aad);
    let text_end = frame.len() - MIC_SIZE;
    ctr(aes, &nonce, &mut frame[body..text_end]);
    let t = mic(aes, &nonce, &aad[..aad_len], &frame[body..text_end]);
    let s0 = stream(aes, &nonce, 0);
    let mut expected = [0u8; MIC_SIZE];
    for i in 0..MIC_SIZE {
        expected[i] = t[i] ^ s0[i];
    }
    if !crate::crypto::equal(&expected, &frame[text_end..]) {
        return None;
    }
    Some(text_end)
}

#[cfg(test)]
mod tests {
    use super::*;

    // IEEE 802.11 の付録にある CCMP の例
    const TK: [u8; 16] = [0xc9, 0x7c, 0x1f, 0x67, 0xce, 0x37, 0x11, 0x85, 0x51, 0x4a, 0x8a, 0x19, 0xf2, 0xbd, 0xd5, 0x2f];
    const PN: u64 = 0xB5039776E70C;
    const HEADER: [u8; 24] = [
        0x08, 0x48, 0xc3, 0x2c, 0x0f, 0xd2, 0xe1, 0x28, 0xa5, 0x7c, 0x50, 0x30, 0xf1, 0x84, 0x44, 0x08, 0xab, 0xae, 0xa5,
        0xb8, 0xfc, 0xba, 0x80, 0x33,
    ];
    const PLAIN: [u8; 20] = [
        0xf8, 0xba, 0x1a, 0x55, 0xd0, 0x2f, 0x85, 0xae, 0x96, 0x7b, 0xb6, 0x2f, 0xb6, 0xcd, 0xa8, 0xeb, 0x7e, 0x78, 0xa0,
        0x50,
    ];
    const SEALED: [u8; 36] = [
        0x0c, 0xe7, 0x00, 0x20, 0x76, 0x97, 0x03, 0xb5, 0xf3, 0xd0, 0xa2, 0xfe, 0x9a, 0x3d, 0xbf, 0x23, 0x42, 0xa6, 0x43,
        0xe4, 0x32, 0x46, 0xe8, 0x0c, 0x3c, 0x04, 0xd0, 0x19, 0x78, 0x45, 0xce, 0x0b, 0x16, 0xf9, 0x76, 0x23,
    ];

    #[test]
    fn standard_example() {
        let aes = Aes128::new(&TK);
        let mut buf = [0u8; 80];
        buf[..24].copy_from_slice(&HEADER);
        buf[24..44].copy_from_slice(&PLAIN);
        let len = encrypt(&mut buf, 44, &aes, PN, 0).unwrap();
        assert_eq!(len, 60);
        assert_eq!(buf[..24], HEADER);
        assert_eq!(buf[24..60], SEALED);
        let mut frame = [0u8; 60];
        frame.copy_from_slice(&buf[..60]);
        assert_eq!(decrypt(&mut frame, &aes), Some(52));
        assert_eq!(frame[32..52], PLAIN);
    }

    #[test]
    fn broken_frame_is_refused() {
        let aes = Aes128::new(&TK);
        let mut frame = [0u8; 60];
        frame[..24].copy_from_slice(&HEADER);
        frame[24..].copy_from_slice(&SEALED);
        frame[40] ^= 1;
        assert_eq!(decrypt(&mut frame, &aes), None);
    }

    #[test]
    fn qos_frame_round_trip() {
        let aes = Aes128::new(&TK);
        let mut buf = [0u8; 120];
        buf[0] = 0x88;
        buf[1] = 0x02;
        buf[24] = 5;
        for (i, b) in buf[26..90].iter_mut().enumerate() {
            *b = i as u8;
        }
        let len = encrypt(&mut buf, 90, &aes, 7, 1).unwrap();
        assert_eq!(len, 106);
        assert_eq!(buf[26 + 3], 0x60);
        let mut frame = [0u8; 106];
        frame.copy_from_slice(&buf[..106]);
        assert_eq!(decrypt(&mut frame, &aes), Some(98));
        assert!(frame[34..98].iter().enumerate().all(|(i, &b)| b == i as u8));
    }
}
