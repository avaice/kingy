// WPA2-PSK の鍵の交換（4-way handshake と グループ鍵の更新）。こちらは子機（サプリカント）
//   1: AP → 子機  ANonce
//   2: 子機 → AP  SNonce と、こちらの RSN の要素（MIC 付き）
//   3: AP → 子機  グループ鍵（KEK で暗号化、MIC 付き）。ここで鍵を機器に入れる
//   4: 子機 → AP  受け取った印（MIC 付き）
// フレームは EAPOL-Key（Ethernet の種類 0x888E）
use crate::crypto::{aes_unwrap, equal, hmac_sha1, pbkdf2_sha1, prf};
use crate::frame::RSN_IE;
use crate::{Mac, be16};

pub const ETHERTYPE_EAPOL: u16 = 0x888E;

// EAPOL-Key の中の位置（EAPOL の4byteのヘッダから数える）
const DESCRIPTOR: usize = 4;
const KEY_INFO: usize = 5;
#[cfg(test)]
const KEY_LENGTH: usize = 7;
const REPLAY: usize = 9;
const NONCE: usize = 17;
const RSC: usize = 65; // グループ鍵で最後に使われた通し番号（下位の byte から 6 つ）
const MIC: usize = 81;
const DATA_LENGTH: usize = 97;
const DATA: usize = 99;

const DESCRIPTOR_RSN: u8 = 2;
const TYPE_KEY: u8 = 3;

// Key Information の bit
const VERSION_AES: u16 = 2; // MIC は HMAC-SHA1、鍵の暗号化は AES Key Wrap
const PAIRWISE: u16 = 1 << 3;
const INSTALL: u16 = 1 << 6;
const ACK: u16 = 1 << 7;
const HAS_MIC: u16 = 1 << 8;
const SECURE: u16 = 1 << 9;
const ENCRYPTED: u16 = 1 << 12;

const KDE_GTK: [u8; 4] = [0x00, 0x0F, 0xAC, 1];

pub struct Supplicant {
    pmk: [u8; 32],
    aa: Mac,  // アクセスポイント
    spa: Mac, // こちら
    // 交換の途中の鍵。1 は MIC がなく、誰でも送れるので、3 の MIC が合うまで ptk を置き換えない
    pending: Option<Pending>,
    ptk: Option<[u8; 48]>, // 機器に入れた鍵: KCK(16) KEK(16) TK(16)
    gtk: Option<Gtk>,      // 機器に入れたグループ鍵
    replay: Option<u64>,   // MIC の合ったメッセージの、最後のリプレイカウンタ
}

struct Pending {
    anonce: [u8; 32],
    snonce: [u8; 32],
    ptk: [u8; 48],
}

#[derive(Clone, Copy)]
pub struct Gtk {
    pub index: u8,
    pub key: [u8; 16],
    pub pn: u64, // この鍵で、すでに使われた通し番号
}

// 届いた EAPOL-Key への返事。送ってから、鍵を機器に入れる
// 同じ鍵が再送されたときは tk も gtk も None にする。入れ直すと通し番号が 0 に戻り、同じ番号が2度使われて暗号が解ける（KRACK）
pub struct Reply {
    pub len: usize,
    pub tk: Option<[u8; 16]>,
    pub gtk: Option<Gtk>,
}

impl Supplicant {
    // passphrase は 8〜63 文字のパスワードか、64桁の16進数（PMK そのもの）
    pub fn new(ssid: &[u8], passphrase: &[u8], aa: Mac, spa: Mac) -> Option<Supplicant> {
        let mut pmk = [0u8; 32];
        match passphrase.len() {
            8..=63 => pbkdf2_sha1(passphrase, ssid, 4096, &mut pmk),
            64 => {
                for (i, pair) in passphrase.chunks(2).enumerate() {
                    pmk[i] = u8::from_str_radix(core::str::from_utf8(pair).ok()?, 16).ok()?;
                }
            }
            _ => return None,
        }
        Some(Supplicant {
            pmk,
            aa,
            spa,
            pending: None,
            ptk: None,
            gtk: None,
            replay: None,
        })
    }

    // 4-way handshake が終わって鍵が入った
    pub fn done(&self) -> bool {
        self.ptk.is_some()
    }

    // 鍵の交換が始まった（1 を受け取った）
    pub fn started(&self) -> bool {
        self.pending.is_some()
    }

    // EAPOL のフレーム（Ethernet の種類の後ろ）を受け取る。返事がいるなら out に書いて Some
    // random はメッセージ1のときに SNonce として使う、毎回ちがう 32byte
    pub fn receive(&mut self, eapol: &[u8], random: &[u8; 32], out: &mut [u8]) -> Option<Reply> {
        if eapol.len() < DATA || eapol[1] != TYPE_KEY || eapol[DESCRIPTOR] != DESCRIPTOR_RSN {
            return None;
        }
        let len = 4 + be16(&eapol[2..]) as usize;
        let data_len = be16(&eapol[DATA_LENGTH..]) as usize;
        if len > eapol.len() || DATA + data_len > len {
            return None;
        }
        let eapol = &eapol[..len];
        let info = be16(&eapol[KEY_INFO..]);
        let replay = u64::from_be_bytes(eapol[REPLAY..REPLAY + 8].try_into().unwrap());
        if info & 7 != VERSION_AES || info & ACK == 0 || self.replay.is_some_and(|last| replay <= last) {
            return None;
        }
        let nonce: [u8; 32] = eapol[NONCE..NONCE + 32].try_into().unwrap();
        let version = eapol[0];
        if info & PAIRWISE != 0 && info & HAS_MIC == 0 {
            // メッセージ1。再送なら同じ SNonce で答える（前の答えをもとに 3 が作られていても合うように）
            if self.pending.as_ref().is_none_or(|p| p.anonce != nonce) {
                self.pending = Some(Pending { anonce: nonce, snonce: *random, ptk: self.derive_ptk(&nonce, random) });
            }
            let Pending { snonce, ptk, .. } = self.pending.as_ref()?;
            let len = reply(ptk, out, version, PAIRWISE | HAS_MIC, replay, snonce, &RSN_IE);
            return Some(Reply { len, tk: None, gtk: None });
        }
        if info & HAS_MIC == 0 || info & ENCRYPTED == 0 {
            return None;
        }
        if info & PAIRWISE != 0 {
            // メッセージ3。返事（4）が届かずに再送されたものは、入れた鍵で確かめる
            let fresh = self.pending.as_ref().filter(|p| p.anonce == nonce && mic_ok(&p.ptk, eapol)).map(|p| p.ptk);
            let ptk = fresh.or(self.ptk.filter(|ptk| mic_ok(ptk, eapol)))?;
            if info & INSTALL == 0 {
                return None;
            }
            let gtk = find_gtk(&ptk, eapol, data_len)?;
            let len = reply(&ptk, out, version, PAIRWISE | HAS_MIC | SECURE, replay, &[0; 32], &[]);
            let new = self.ptk != Some(ptk);
            self.ptk = Some(ptk);
            self.pending = None;
            self.replay = Some(replay);
            return Some(Reply { len, tk: new.then(|| tk(&ptk)), gtk: self.renew_gtk(gtk) });
        }
        // グループ鍵の更新
        let ptk = self.ptk.filter(|ptk| mic_ok(ptk, eapol))?;
        let gtk = find_gtk(&ptk, eapol, data_len)?;
        self.replay = Some(replay);
        let len = reply(&ptk, out, version, HAS_MIC | SECURE, replay, &[0; 32], &[]);
        Some(Reply { len, tk: None, gtk: self.renew_gtk(gtk) })
    }

    // もう入れてあるグループ鍵なら None
    fn renew_gtk(&mut self, gtk: Gtk) -> Option<Gtk> {
        if self.gtk.is_some_and(|old| old.index == gtk.index && old.key == gtk.key) {
            return None;
        }
        self.gtk = Some(gtk);
        Some(gtk)
    }

    fn derive_ptk(&self, anonce: &[u8; 32], snonce: &[u8; 32]) -> [u8; 48] {
        let mut data = [0u8; 76];
        let mut ptk = [0u8; 48];
        data[..6].copy_from_slice(&self.aa.min(self.spa));
        data[6..12].copy_from_slice(&self.aa.max(self.spa));
        data[12..44].copy_from_slice(anonce.min(snonce));
        data[44..76].copy_from_slice(anonce.max(snonce));
        prf(&self.pmk, b"Pairwise key expansion", &data, &mut ptk);
        ptk
    }
}

fn tk(ptk: &[u8; 48]) -> [u8; 16] {
    ptk[32..48].try_into().unwrap()
}

// MIC の欄を 0 にしたフレーム全体の HMAC-SHA1 の先頭 16byte
fn mic(ptk: &[u8; 48], eapol: &[u8]) -> [u8; 16] {
    let digest = hmac_sha1(&ptk[..16], &[&eapol[..MIC], &[0; 16], &eapol[MIC + 16..]]);
    digest[..16].try_into().unwrap()
}

fn mic_ok(ptk: &[u8; 48], eapol: &[u8]) -> bool {
    equal(&mic(ptk, eapol), &eapol[MIC..MIC + 16])
}

// 暗号化された Key Data を KEK で戻して、GTK の KDE を探す
fn find_gtk(ptk: &[u8; 48], eapol: &[u8], data_len: usize) -> Option<Gtk> {
    let data = &eapol[DATA..DATA + data_len];
    let mut plain = [0u8; 256];
    if data.len() > plain.len() + 8 || !aes_unwrap(ptk[16..32].try_into().unwrap(), data, &mut plain) {
        return None;
    }
    let mut items = &plain[..data.len() - 8];
    while items.len() >= 2 {
        let (id, len) = (items[0], items[1] as usize);
        if id == 0xDD && len == 0 {
            break; // ここから後ろは埋め草
        }
        let body = items.get(2..2 + len)?;
        if id == 0xDD && len >= 6 + 16 && body[..4] == KDE_GTK {
            let pn = eapol[RSC..RSC + 6].iter().rev().fold(0, |pn, &b| pn << 8 | b as u64);
            return Some(Gtk { index: body[4] & 3, key: body[6..22].try_into().unwrap(), pn });
        }
        items = &items[2 + len..];
    }
    None
}

fn reply(ptk: &[u8; 48], out: &mut [u8], version: u8, info: u16, replay: u64, nonce: &[u8; 32], data: &[u8]) -> usize {
    let len = DATA + data.len();
    out[..len].fill(0);
    out[0] = version;
    out[1] = TYPE_KEY;
    out[2..4].copy_from_slice(&((len - 4) as u16).to_be_bytes());
    out[DESCRIPTOR] = DESCRIPTOR_RSN;
    out[KEY_INFO..KEY_INFO + 2].copy_from_slice(&(info | VERSION_AES).to_be_bytes());
    out[REPLAY..REPLAY + 8].copy_from_slice(&replay.to_be_bytes());
    out[NONCE..NONCE + 32].copy_from_slice(nonce);
    out[DATA_LENGTH..DATA].copy_from_slice(&(data.len() as u16).to_be_bytes());
    out[DATA..len].copy_from_slice(data);
    let mic = mic(ptk, &out[..len]);
    out[MIC..MIC + 16].copy_from_slice(&mic);
    len
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::Aes128;

    const AP: Mac = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
    const ME: Mac = [0x02, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE];

    // テスト用の AP 側。鍵の計算は子機側と同じ式で、別に書く
    struct Ap {
        ptk: [u8; 48],
    }

    fn wrap(kek: &[u8; 16], plain: &[u8], out: &mut [u8]) -> usize {
        let n = plain.len() / 8;
        let aes = Aes128::new(kek);
        let mut a = [0xA6u8; 8];
        out[8..8 + plain.len()].copy_from_slice(plain);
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
        plain.len() + 8
    }

    fn key_frame(buf: &mut [u8], info: u16, replay: u64, nonce: &[u8; 32], data: &[u8]) -> usize {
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

    impl Ap {
        fn sign(&self, frame: &mut [u8]) {
            let digest = hmac_sha1(&self.ptk[..16], &[frame]);
            frame[MIC..MIC + 16].copy_from_slice(&digest[..16]);
        }

        fn mic_ok(&self, frame: &[u8]) -> bool {
            let digest = hmac_sha1(&self.ptk[..16], &[&frame[..MIC], &[0; 16], &frame[MIC + 16..]]);
            digest[..16] == frame[MIC..MIC + 16]
        }

        fn gtk_data(&self, index: u8, gtk: &[u8; 16], out: &mut [u8]) -> usize {
            let mut plain = [0u8; 48];
            plain[..RSN_IE.len()].copy_from_slice(&RSN_IE);
            let at = RSN_IE.len();
            plain[at..at + 8].copy_from_slice(&[0xDD, 22, 0x00, 0x0F, 0xAC, 1, index, 0]);
            plain[at + 8..at + 24].copy_from_slice(gtk);
            plain[at + 24] = 0xDD; // 埋め草
            wrap(&self.ptk[16..32].try_into().unwrap(), &plain, out)
        }
    }

    #[test]
    fn four_way_handshake() {
        let ssid = b"kingy";
        let mut sta = Supplicant::new(ssid, b"correct horse", AP, ME).unwrap();
        let anonce = [0x11; 32];
        let snonce = [0x22; 32];
        let mut buf = [0u8; 256];
        let mut out = [0u8; 256];

        // 1
        let len = key_frame(&mut buf, PAIRWISE | ACK, 1, &anonce, &[]);
        let reply = sta.receive(&buf[..len], &snonce, &mut out).unwrap();
        assert!(reply.tk.is_none() && reply.gtk.is_none());
        let msg2 = &out[..reply.len];
        assert_eq!(&msg2[NONCE..NONCE + 32], &snonce);
        assert_eq!(&msg2[DATA..], &RSN_IE);

        // AP も同じ鍵を計算できて、2 の MIC が合う
        let mut pmk = [0u8; 32];
        pbkdf2_sha1(b"correct horse", ssid, 4096, &mut pmk);
        let mut seed = [0u8; 76];
        seed[..6].copy_from_slice(&AP);
        seed[6..12].copy_from_slice(&ME);
        seed[12..44].copy_from_slice(&anonce);
        seed[44..].copy_from_slice(&snonce);
        let mut ap = Ap { ptk: [0; 48] };
        prf(&pmk, b"Pairwise key expansion", &seed, &mut ap.ptk);
        assert!(ap.mic_ok(msg2));

        // 3
        let gtk = [0x33; 16];
        let mut data = [0u8; 64];
        let data_len = ap.gtk_data(1, &gtk, &mut data);
        let len = key_frame(&mut buf, PAIRWISE | ACK | HAS_MIC | INSTALL | SECURE | ENCRYPTED, 2, &anonce, &data[..data_len]);
        ap.sign(&mut buf[..len]);
        let reply = sta.receive(&buf[..len], &[0; 32], &mut out).unwrap();
        assert_eq!(reply.tk.unwrap(), ap.ptk[32..48]);
        let got = reply.gtk.unwrap();
        assert_eq!((got.index, got.key), (1, gtk));
        assert!(ap.mic_ok(&out[..reply.len]));
        assert_eq!(be16(&out[KEY_INFO..]), PAIRWISE | HAS_MIC | SECURE | VERSION_AES);
        assert!(sta.done());

        // 同じものをもう一度送られても受け取らない
        assert!(sta.receive(&buf[..len], &[0; 32], &mut out).is_none());

        // 3 の再送（リプレイカウンタは進む）には答えるが、鍵は入れ直さない
        let len = key_frame(&mut buf, PAIRWISE | ACK | HAS_MIC | INSTALL | SECURE | ENCRYPTED, 3, &anonce, &data[..data_len]);
        ap.sign(&mut buf[..len]);
        let reply = sta.receive(&buf[..len], &[0; 32], &mut out).unwrap();
        assert!(reply.tk.is_none() && reply.gtk.is_none());
        assert!(ap.mic_ok(&out[..reply.len]));

        // 途中で誰かが 1 を送ってきても、今の鍵とリプレイカウンタは変わらない
        let len = key_frame(&mut buf, PAIRWISE | ACK, u64::MAX, &[0x77; 32], &[]);
        sta.receive(&buf[..len], &[0x88; 32], &mut out);

        // グループ鍵の更新
        let gtk2 = [0x44; 16];
        let data_len = ap.gtk_data(2, &gtk2, &mut data);
        let len = key_frame(&mut buf, ACK | HAS_MIC | SECURE | ENCRYPTED, 4, &[0; 32], &data[..data_len]);
        buf[RSC..RSC + 6].copy_from_slice(&[5, 1, 0, 0, 0, 0]);
        ap.sign(&mut buf[..len]);
        let reply = sta.receive(&buf[..len], &[0; 32], &mut out).unwrap();
        let got = reply.gtk.unwrap();
        assert_eq!((got.index, got.key, got.pn), (2, gtk2, 0x105));
        assert!(reply.tk.is_none());
        assert!(ap.mic_ok(&out[..reply.len]));
    }

    #[test]
    fn repeated_message_1_keeps_snonce() {
        let mut sta = Supplicant::new(b"kingy", b"correct horse", AP, ME).unwrap();
        let mut buf = [0u8; 256];
        let mut out = [0u8; 256];
        for (replay, random) in [(1, 0x22), (2, 0x44)] {
            let len = key_frame(&mut buf, PAIRWISE | ACK, replay, &[0x11; 32], &[]);
            sta.receive(&buf[..len], &[random; 32], &mut out).unwrap();
            assert_eq!(&out[NONCE..NONCE + 32], &[0x22; 32]);
        }
    }

    #[test]
    fn wrong_password_fails_mic() {
        let mut sta = Supplicant::new(b"kingy", b"wrong password", AP, ME).unwrap();
        let mut buf = [0u8; 256];
        let mut out = [0u8; 256];
        let len = key_frame(&mut buf, PAIRWISE | ACK, 1, &[0x11; 32], &[]);
        sta.receive(&buf[..len], &[0x22; 32], &mut out).unwrap();
        // AP 側は別のパスワードの鍵で 3 を作る
        let mut ap = Ap { ptk: [0x55; 48] };
        ap.ptk[16..32].fill(0x66);
        let mut data = [0u8; 64];
        let data_len = ap.gtk_data(1, &[0x33; 16], &mut data);
        let len = key_frame(&mut buf, PAIRWISE | ACK | HAS_MIC | INSTALL | SECURE | ENCRYPTED, 2, &[0x11; 32], &data[..data_len]);
        ap.sign(&mut buf[..len]);
        assert!(sta.receive(&buf[..len], &[0; 32], &mut out).is_none());
        assert!(!sta.done());
    }

    #[test]
    fn rejects_bad_passphrase_length() {
        assert!(Supplicant::new(b"kingy", b"short", AP, ME).is_none());
    }
}
