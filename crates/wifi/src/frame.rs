// 802.11 のフレーム
//   ヘッダ（24byte）: 種類(2) 時間(2) 宛先(6) 送り主(6) 3つ目の番地(6) 通し番号(2)
//   データのフレームは、中身の先頭に LLC/SNAP（AA AA 03 00 00 00 + Ethernet の種類）を付ける
use crate::{Mac, be16, le16};

pub const HEADER_SIZE: usize = 24;
pub const CCMP_HEADER_SIZE: usize = 8;

// フレームの種類（Frame Control の下位 byte）
const AUTH: u8 = 0xB0;
const ASSOC_REQ: u8 = 0x00;
const ASSOC_RESP: u8 = 0x10;
const PROBE_REQ: u8 = 0x40;
const PROBE_RESP: u8 = 0x50;
const BEACON: u8 = 0x80;
const DISASSOC: u8 = 0xA0;
const DEAUTH: u8 = 0xC0;
const DATA: u8 = 0x08;
const QOS_DATA: u8 = 0x88;

// Frame Control の上位 byte
const TO_DS: u8 = 0x01;
const FROM_DS: u8 = 0x02;
const MORE_FRAGMENTS: u8 = 0x04;
pub const PROTECTED: u8 = 0x40;

const SNAP: [u8; 6] = [0xAA, 0xAA, 0x03, 0x00, 0x00, 0x00];
const BRIDGE_TUNNEL: [u8; 6] = [0xAA, 0xAA, 0x03, 0x00, 0x00, 0xF8];

// 要素（IE）の番号
const IE_SSID: u8 = 0;
const IE_RATES: u8 = 1;
const IE_DS: u8 = 3;
const IE_TIM: u8 = 5;
const IE_ERP: u8 = 42;
const IE_RSN: u8 = 48;
const IE_EXT_RATES: u8 = 50;

const CAP_ESS: u16 = 0x0001;
const CAP_PRIVACY: u16 = 0x0010;
const CAP_SHORT_PREAMBLE: u16 = 0x0020;
const CAP_SHORT_SLOT: u16 = 0x0400;

pub const LISTEN_INTERVAL: u16 = 10;

// 対応している暗号: WPA2-PSK（鍵の交換は PSK、暗号は CCMP）
const SUITE_CCMP: [u8; 4] = [0x00, 0x0F, 0xAC, 4];
const SUITE_PSK: [u8; 4] = [0x00, 0x0F, 0xAC, 2];
const RSN_MFP_REQUIRED: u16 = 1 << 6;

// こちらが使う RSN の要素（アソシエーションと鍵の交換の2つ目のメッセージに入れる）
pub const RSN_IE: [u8; 22] = [
    IE_RSN, 20, 1, 0, // 版 1
    0x00, 0x0F, 0xAC, 4, // グループ: CCMP
    1, 0, 0x00, 0x0F, 0xAC, 4, // ペア: CCMP
    1, 0, 0x00, 0x0F, 0xAC, 2, // 鍵の交換: PSK
    0, 0,
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Security {
    Open,
    Wpa2Psk,
    Unsupported, // WEP・WPA1・TKIP・WPA3 など
}

// ビーコンかプローブ応答から分かる、アクセスポイントのこと
#[derive(Clone, Copy)]
pub struct Bss {
    pub bssid: Mac,
    pub ssid: [u8; 32],
    pub ssid_len: usize,
    pub channel: u8,
    pub security: Security,
    pub capability: u16,
    pub beacon_interval: u16,
    pub dtim_period: u8,
    pub basic_rates: [u8; 12], // 基本レート（500kbps 単位）
    pub basic_rate_count: usize,
    pub rates: [u8; 16],      // Supported + Extended Supported Rates（500kbps 単位、bit 7 = 基本レート）
    pub rate_count: usize,
    pub erp_protection: bool, // ERP 要素（IE 42）の bit 1
    pub timestamp: u64,       // ビーコンの本体の先頭 8 byte（TSF）
}

impl Bss {
    pub fn ssid(&self) -> &[u8] {
        &self.ssid[..self.ssid_len]
    }
    pub fn short_preamble(&self) -> bool {
        self.capability & CAP_SHORT_PREAMBLE != 0
    }
    pub fn short_slot(&self) -> bool {
        self.capability & CAP_SHORT_SLOT != 0
    }
}

fn kind(frame: &[u8]) -> u8 {
    frame[0] & 0xFC
}

// 要素を順に f に渡す
fn each_ie<'a>(mut ies: &'a [u8], mut f: impl FnMut(u8, &'a [u8])) {
    while ies.len() >= 2 {
        let len = ies[1] as usize;
        let Some(body) = ies.get(2..2 + len) else {
            return;
        };
        f(ies[0], body);
        ies = &ies[2 + len..];
    }
}

// RSN の要素が WPA2-PSK（CCMP）で使えるか
fn rsn_security(rsn: &[u8]) -> Security {
    let parse = || -> Option<bool> {
        if le16(rsn.get(0..2)?) != 1 {
            return Some(false);
        }
        let group = rsn.get(2..6)?;
        let count = le16(rsn.get(6..8)?) as usize;
        let pairwise = rsn.get(8..8 + count * 4)?;
        let at = 8 + count * 4;
        let akm_count = le16(rsn.get(at..at + 2)?) as usize;
        let akm = rsn.get(at + 2..at + 2 + akm_count * 4)?;
        let caps = rsn.get(at + 2 + akm_count * 4..at + 4 + akm_count * 4).map_or(0, le16);
        Some(
            group == SUITE_CCMP
                && pairwise.chunks(4).any(|s| s == SUITE_CCMP)
                && akm.chunks(4).any(|s| s == SUITE_PSK)
                && caps & RSN_MFP_REQUIRED == 0,
        )
    };
    if parse() == Some(true) { Security::Wpa2Psk } else { Security::Unsupported }
}

// ビーコンかプローブ応答を読む。channel は届いたチャンネル（DS の要素がないとき使う）
pub fn parse_beacon(frame: &[u8], channel: u8) -> Option<Bss> {
    if frame.len() < HEADER_SIZE + 12 || !matches!(kind(frame), BEACON | PROBE_RESP) {
        return None;
    }
    let mut bss = Bss {
        bssid: frame[16..22].try_into().unwrap(),
        ssid: [0; 32],
        ssid_len: 0,
        channel,
        security: Security::Open,
        capability: le16(&frame[HEADER_SIZE + 10..]),
        beacon_interval: le16(&frame[HEADER_SIZE + 8..]),
        dtim_period: 1,
        basic_rates: [0; 12],
        basic_rate_count: 0,
        rates: [0; 16],
        rate_count: 0,
        erp_protection: false,
        timestamp: u64::from_le_bytes(frame[HEADER_SIZE..HEADER_SIZE + 8].try_into().unwrap()),
    };
    let mut rsn = None;
    each_ie(&frame[HEADER_SIZE + 12..], |id, body| match id {
        IE_SSID if body.len() <= 32 => {
            bss.ssid[..body.len()].copy_from_slice(body);
            bss.ssid_len = body.len();
        }
        IE_DS if body.len() == 1 => bss.channel = body[0],
        IE_TIM if body.len() >= 2 => bss.dtim_period = body[1].max(1),
        IE_ERP if !body.is_empty() => bss.erp_protection = body[0] & 2 != 0,
        IE_RATES | IE_EXT_RATES => {
            for &rate in body {
                if bss.rate_count < bss.rates.len() {
                    bss.rates[bss.rate_count] = rate;
                    bss.rate_count += 1;
                }
            }
            for &rate in body.iter().filter(|&&r| r & 0x80 != 0) {
                if bss.basic_rate_count < bss.basic_rates.len() {
                    bss.basic_rates[bss.basic_rate_count] = rate & 0x7F;
                    bss.basic_rate_count += 1;
                }
            }
        }
        IE_RSN => rsn = Some(body),
        _ => {}
    });
    bss.security = match rsn {
        Some(rsn) => rsn_security(rsn),
        None if bss.capability & CAP_PRIVACY != 0 => Security::Unsupported,
        None => Security::Open,
    };
    Some(bss)
}

fn header(buf: &mut [u8], kind: u8, flags: u8, a1: &Mac, a2: &Mac, a3: &Mac) {
    buf[0] = kind;
    buf[1] = flags;
    buf[2..4].fill(0);
    buf[4..10].copy_from_slice(a1);
    buf[10..16].copy_from_slice(a2);
    buf[16..22].copy_from_slice(a3);
    buf[22..24].fill(0); // 通し番号は送るときに付ける
}

fn put_ie(buf: &mut [u8], at: usize, id: u8, body: &[u8]) -> usize {
    buf[at] = id;
    buf[at + 1] = body.len() as u8;
    buf[at + 2..at + 2 + body.len()].copy_from_slice(body);
    at + 2 + body.len()
}

// プローブ要求（2.4GHz）。ssid が空なら、どのネットワークにも返事を求める
pub fn probe_request(buf: &mut [u8], ssid: &[u8], me: &Mac) -> usize {
    const BROADCAST: Mac = [0xFF; 6];
    header(buf, PROBE_REQ, 0, &BROADCAST, me, &BROADCAST);
    let at = put_ie(buf, HEADER_SIZE, IE_SSID, ssid);
    let at = put_ie(buf, at, IE_RATES, &[0x82, 0x84, 0x8B, 0x96, 0x0C, 0x12, 0x18, 0x24]);
    put_ie(buf, at, IE_EXT_RATES, &[0x30, 0x48, 0x60, 0x6C])
}

// プローブ要求（5GHz）。OFDM のレートの要素だけ
pub fn probe_request_5g(buf: &mut [u8], ssid: &[u8], me: &Mac) -> usize {
    const BROADCAST: Mac = [0xFF; 6];
    header(buf, PROBE_REQ, 0, &BROADCAST, me, &BROADCAST);
    let at = put_ie(buf, HEADER_SIZE, IE_SSID, ssid);
    put_ie(buf, at, IE_RATES, &[0x8C, 0x12, 0x98, 0x24, 0xB0, 0x48, 0x60, 0x6C])
}

// 認証（Open System の1回目）
pub fn auth(buf: &mut [u8], bssid: &Mac, me: &Mac) -> usize {
    header(buf, AUTH, 0, bssid, me, bssid);
    buf[24..30].copy_from_slice(&[0, 0, 1, 0, 0, 0]); // 方式 0, 番号 1, 状態 0
    30
}

// アソシエーション要求。11a/b/g のレートだけを名乗る（HT などは使わない）
pub fn assoc_request(buf: &mut [u8], bss: &Bss, me: &Mac) -> usize {
    header(buf, ASSOC_REQ, 0, &bss.bssid, me, &bss.bssid);
    let mut cap = CAP_ESS | CAP_SHORT_PREAMBLE | CAP_SHORT_SLOT;
    if bss.security == Security::Wpa2Psk {
        cap |= CAP_PRIVACY;
    }
    buf[24..26].copy_from_slice(&cap.to_le_bytes());
    buf[26..28].copy_from_slice(&LISTEN_INTERVAL.to_le_bytes());
    let mut at = put_ie(buf, 28, IE_SSID, bss.ssid());
    if bss.channel <= 14 {
        at = put_ie(buf, at, IE_RATES, &[0x82, 0x84, 0x8B, 0x96, 0x0C, 0x12, 0x18, 0x24]);
        at = put_ie(buf, at, IE_EXT_RATES, &[0x30, 0x48, 0x60, 0x6C]);
    } else {
        at = put_ie(buf, at, IE_RATES, &[0x8C, 0x12, 0x98, 0x24, 0xB0, 0x48, 0x60, 0x6C]);
    }
    if bss.security == Security::Wpa2Psk {
        buf[at..at + RSN_IE.len()].copy_from_slice(&RSN_IE);
        at += RSN_IE.len();
    }
    at
}

// つながりを切る
pub fn deauth(buf: &mut [u8], bssid: &Mac, me: &Mac) -> usize {
    header(buf, DEAUTH, 0, bssid, me, bssid);
    buf[24..26].copy_from_slice(&[3, 0]); // 子機が離れる
    26
}

// 認証の返事。アクセスポイントからの2回目で成功なら true
pub fn auth_ok(frame: &[u8], bssid: &Mac) -> Option<bool> {
    if frame.len() < 30 || kind(frame) != AUTH || frame[10..16] != *bssid {
        return None;
    }
    Some(le16(&frame[26..]) == 2 && le16(&frame[28..]) == 0)
}

// アソシエーション応答。成功なら Some(Ok(AID))、断られたら Some(Err(理由))
pub fn assoc_response(frame: &[u8], bssid: &Mac) -> Option<Result<u16, u16>> {
    if frame.len() < 30 || kind(frame) != ASSOC_RESP || frame[10..16] != *bssid {
        return None;
    }
    let status = le16(&frame[26..]);
    Some(if status == 0 { Ok(le16(&frame[28..]) & 0x3FFF) } else { Err(status) })
}

// 切断（Deauthentication / Disassociation）なら理由
pub fn disconnected(frame: &[u8], bssid: &Mac) -> Option<u16> {
    if frame.len() < 26 || !matches!(kind(frame), DEAUTH | DISASSOC) || frame[10..16] != *bssid {
        return None;
    }
    Some(le16(&frame[24..]))
}

// Ethernet のフレームを、アクセスポイントに送るデータのフレームにする。長さを返す（入らなければ None）
// protected なら、ヘッダの後ろの CCMP の部分は空けない（機器が入れる）
pub fn from_ethernet(buf: &mut [u8], eth: &[u8], bssid: &Mac, protected: bool) -> Option<usize> {
    if eth.len() < 14 {
        return None;
    }
    let len = HEADER_SIZE + SNAP.len() + eth.len() - 12;
    if len > buf.len() {
        return None;
    }
    let dst: Mac = eth[0..6].try_into().unwrap();
    let src: Mac = eth[6..12].try_into().unwrap();
    header(buf, DATA, TO_DS | if protected { PROTECTED } else { 0 }, bssid, &src, &dst);
    buf[HEADER_SIZE..HEADER_SIZE + 6].copy_from_slice(&SNAP);
    buf[HEADER_SIZE + 6..len].copy_from_slice(&eth[12..]);
    Some(len)
}

// 機器が復号した後の受け取ったデータのフレーム（CCMP のヘッダは残っている）
pub struct Data<'a> {
    pub dst: Mac,
    pub src: Mac,
    pub protected: bool,
    pub pn: u64,           // protected のときの通し番号（巻き戻っていたら古いフレームの使い回し）
    pub key_id: u8,        // protected のときの鍵の番号
    pub group: bool,       // 全員宛て（グループ鍵で暗号化されている）
    pub payload: &'a [u8], // Ethernet の種類（2byte）から先
}

// アクセスポイントから届いたデータのフレームを読む。データ以外や読めないものは None
pub fn data<'a>(frame: &'a [u8], bssid: &Mac) -> Option<Data<'a>> {
    if frame.len() < HEADER_SIZE || !matches!(frame[0], DATA | QOS_DATA) {
        return None;
    }
    let flags = frame[1];
    if flags & (TO_DS | FROM_DS) != FROM_DS || frame[10..16] != *bssid {
        return None;
    }
    if flags & MORE_FRAGMENTS != 0 || frame[22] & 0xF != 0 {
        return None; // 分割されたフレームは組み立てない
    }
    let mut at = if frame[0] == QOS_DATA { HEADER_SIZE + 2 } else { HEADER_SIZE };
    let protected = flags & PROTECTED != 0;
    let (mut pn, mut key_id) = (0, 0);
    if protected {
        let ccmp = frame.get(at..at + CCMP_HEADER_SIZE)?;
        pn = [ccmp[7], ccmp[6], ccmp[5], ccmp[4], ccmp[1], ccmp[0]].iter().fold(0u64, |acc, &b| acc << 8 | b as u64);
        key_id = ccmp[3] >> 6;
        at += CCMP_HEADER_SIZE;
    }
    let body = frame.get(at..)?;
    if body.len() < 8 || (body[..6] != SNAP && body[..6] != BRIDGE_TUNNEL) {
        return None;
    }
    let dst: Mac = frame[4..10].try_into().unwrap();
    Some(Data {
        dst,
        src: frame[16..22].try_into().unwrap(),
        protected,
        pn,
        key_id,
        group: dst[0] & 1 != 0,
        payload: &body[6..],
    })
}

// Ethernet の種類
pub fn ethertype(payload: &[u8]) -> u16 {
    be16(payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_request_asks_everyone() {
        let mut buf = [0u8; 64];
        let len = probe_request(&mut buf, b"", &ME);
        assert_eq!(buf[0], 0x40);
        assert_eq!(buf[4..10], [0xFF; 6]);
        assert_eq!(buf[10..16], ME);
        assert_eq!(buf[24..26], [0, 0]);
        assert_eq!(len, 24 + 2 + 10 + 6);
    }

    const AP: Mac = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
    const ME: Mac = [0x02, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE];

    fn beacon(buf: &mut [u8], rsn: Option<&[u8]>) -> usize {
        header(buf, BEACON, 0, &[0xFF; 6], &AP, &AP);
        buf[24..32].fill(0);
        buf[32..34].copy_from_slice(&100u16.to_le_bytes());
        buf[34..36].copy_from_slice(&(CAP_ESS | CAP_PRIVACY | CAP_SHORT_SLOT).to_le_bytes());
        let mut at = put_ie(buf, 36, IE_SSID, b"kingy");
        at = put_ie(buf, at, IE_RATES, &[0x82, 0x84, 0x8B, 0x96, 0x0C, 0x12, 0x18, 0x24]);
        at = put_ie(buf, at, IE_DS, &[6]);
        at = put_ie(buf, at, IE_TIM, &[0, 3, 0, 0]);
        if let Some(rsn) = rsn {
            at = put_ie(buf, at, IE_RSN, rsn);
        }
        at
    }

    #[test]
    fn probe_request_5g_has_ofdm_rates_only() {
        let mut buf = [0u8; 64];
        let len = probe_request_5g(&mut buf, b"", &ME);
        assert_eq!(buf[0], 0x40);
        assert_eq!(buf[4..10], [0xFF; 6]);
        assert_eq!(len, 24 + 2 + 10);
        assert_eq!(buf[26], IE_RATES);
        assert_eq!(buf[28..36], [0x8C, 0x12, 0x98, 0x24, 0xB0, 0x48, 0x60, 0x6C]);
    }

    #[test]
    fn reads_rates_erp_and_timestamp() {
        let mut buf = [0u8; 256];
        let mut len = beacon(&mut buf, None);
        buf[24..32].copy_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
        len = put_ie(&mut buf, len, IE_EXT_RATES, &[0x30, 0x48, 0x60, 0x6C]);
        len = put_ie(&mut buf, len, IE_ERP, &[0x02]);
        let bss = parse_beacon(&buf[..len], 1).unwrap();
        assert_eq!(&bss.rates[..bss.rate_count], &[0x82, 0x84, 0x8B, 0x96, 0x0C, 0x12, 0x18, 0x24, 0x30, 0x48, 0x60, 0x6C]);
        assert!(bss.erp_protection);
        assert_eq!(bss.timestamp, 0x0102_0304_0506_0708);
        let len = beacon(&mut buf, None);
        let bss = parse_beacon(&buf[..len], 1).unwrap();
        assert!(!bss.erp_protection);
        assert_eq!(bss.rate_count, 8);
    }

    #[test]
    fn reads_wpa2_beacon() {
        let mut buf = [0u8; 256];
        let len = beacon(&mut buf, Some(&RSN_IE[2..]));
        let bss = parse_beacon(&buf[..len], 1).unwrap();
        assert_eq!(bss.bssid, AP);
        assert_eq!(bss.ssid(), b"kingy");
        assert_eq!(bss.channel, 6);
        assert_eq!(bss.dtim_period, 3);
        assert_eq!(bss.beacon_interval, 100);
        assert_eq!(bss.security, Security::Wpa2Psk);
        assert_eq!(&bss.basic_rates[..bss.basic_rate_count], &[2, 4, 11, 22]);
        assert!(bss.short_slot() && !bss.short_preamble());
    }

    #[test]
    fn rejects_unsupported_security() {
        let mut buf = [0u8; 256];
        let len = beacon(&mut buf, None); // 暗号ありなのに RSN がない: WEP
        assert_eq!(parse_beacon(&buf[..len], 1).unwrap().security, Security::Unsupported);
        let mut tkip = RSN_IE;
        tkip[13] = 2; // ペアが TKIP
        let len = beacon(&mut buf, Some(&tkip[2..]));
        assert_eq!(parse_beacon(&buf[..len], 1).unwrap().security, Security::Unsupported);
        let mut sae = RSN_IE;
        sae[19] = 8; // WPA3（SAE）
        let len = beacon(&mut buf, Some(&sae[2..]));
        assert_eq!(parse_beacon(&buf[..len], 1).unwrap().security, Security::Unsupported);
    }

    #[test]
    fn builds_assoc_request() {
        let mut buf = [0u8; 256];
        let len = beacon(&mut buf, Some(&RSN_IE[2..]));
        let bss = parse_beacon(&buf[..len], 1).unwrap();
        let len = assoc_request(&mut buf, &bss, &ME);
        assert_eq!(&buf[4..10], &AP);
        assert_eq!(&buf[10..16], &ME);
        assert_eq!(le16(&buf[24..]) & CAP_PRIVACY, CAP_PRIVACY);
        assert_eq!(&buf[28..35], &[0, 5, b'k', b'i', b'n', b'g', b'y']);
        assert_eq!(&buf[len - RSN_IE.len()..len], &RSN_IE);
    }

    #[test]
    fn reads_auth_and_assoc_responses() {
        let mut buf = [0u8; 64];
        header(&mut buf, AUTH, 0, &ME, &AP, &AP);
        buf[26] = 2;
        assert_eq!(auth_ok(&buf[..30], &AP), Some(true));
        buf[28] = 1;
        assert_eq!(auth_ok(&buf[..30], &AP), Some(false));
        header(&mut buf, ASSOC_RESP, 0, &ME, &AP, &AP);
        buf[24..30].fill(0);
        buf[28..30].copy_from_slice(&(0xC000u16 | 5).to_le_bytes());
        assert_eq!(assoc_response(&buf[..30], &AP), Some(Ok(5)));
        buf[26] = 17;
        assert_eq!(assoc_response(&buf[..30], &AP), Some(Err(17)));
        assert_eq!(assoc_response(&buf[..30], &ME), None);
    }

    #[test]
    fn data_round_trip() {
        let mut eth = [0u8; 20];
        eth[0..6].copy_from_slice(&[0xFF; 6]);
        eth[6..12].copy_from_slice(&ME);
        eth[12..14].copy_from_slice(&0x0806u16.to_be_bytes());
        eth[14..].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
        let mut buf = [0u8; 64];
        let len = from_ethernet(&mut buf, &eth, &AP, false).unwrap();
        assert_eq!(buf[1], TO_DS);
        assert_eq!(&buf[4..10], &AP);
        assert_eq!(&buf[16..22], &[0xFF; 6]);
        assert_eq!(&buf[24..30], &SNAP);
        assert_eq!(&buf[30..len], &eth[12..]);

        // アクセスポイントから届いた形（QoS、暗号化済み）に作り直して読む
        let mut rx = [0u8; 64];
        header(&mut rx, QOS_DATA, FROM_DS | PROTECTED, &ME, &AP, &[0x02, 9, 9, 9, 9, 9]);
        rx[26..34].copy_from_slice(&[0x05, 0x00, 0, 0x20, 0x01, 0, 0, 0]); // PN2 = 1, PN0 = 5
        rx[34..40].copy_from_slice(&SNAP);
        rx[40..42].copy_from_slice(&0x0800u16.to_be_bytes());
        rx[42..45].copy_from_slice(&[7, 8, 9]);
        let data = data(&rx[..45], &AP).unwrap();
        assert_eq!(data.dst, ME);
        assert_eq!(data.src, [0x02, 9, 9, 9, 9, 9]);
        assert!(data.protected && !data.group);
        assert_eq!((data.pn, data.key_id), (0x1_0005, 0));
        assert_eq!(ethertype(data.payload), 0x0800);
        assert_eq!(&data.payload[2..], &[7, 8, 9]);
        rx[1] |= MORE_FRAGMENTS;
        assert!(super::data(&rx[..45], &AP).is_none());
    }
}
