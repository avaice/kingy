// ファームウェアへの命令の中身。数値はすべてリトルエンディアン
use wifi::Mac;

// 命令の (グループ, 番号)
pub const INIT_EXTENDED_CFG: (u8, u8) = (2, 0x03);
pub const NVM_GET_INFO: (u8, u8) = (0xC, 0x02);
pub const NVM_ACCESS_COMPLETE: (u8, u8) = (0xC, 0x00);
pub const MCC_UPDATE: (u8, u8) = (1, 0xC8);
pub const PHY_CONTEXT: (u8, u8) = (0, 0x08);
pub const SCAN_CFG: (u8, u8) = (1, 0x0C);
pub const SCAN_REQ_UMAC: (u8, u8) = (1, 0x0D);
pub const RLC_CONFIG: (u8, u8) = (5, 0x08);
pub const TLC_MNG_CONFIG: (u8, u8) = (5, 0x0F);
pub const SCD_QUEUE_CONFIG: (u8, u8) = (5, 0x17);
pub const SEC_KEY: (u8, u8) = (5, 0x18);
pub const MAC_POWER_TABLE: (u8, u8) = (0, 0xA9);
pub const MCAST_FILTER: (u8, u8) = (0, 0xD0);
pub const BEACON_FILTER: (u8, u8) = (0, 0xD2);
pub const SESSION_PROTECTION: (u8, u8) = (3, 0x05);
pub const MAC_CONFIG: (u8, u8) = (3, 0x08);
pub const LINK_CONFIG: (u8, u8) = (3, 0x09);
pub const STA_CONFIG: (u8, u8) = (3, 0x0A);

// 知らせの (グループ, 番号)。グループ 1 は 0 と同じ扱い
pub const ALIVE: (u8, u8) = (0, 0x01);
pub const INIT_COMPLETE: (u8, u8) = (0, 0x04);
pub const TX_CMD: (u8, u8) = (0, 0x1C);
pub const MISSED_BEACONS: (u8, u8) = (0, 0xA2);
pub const SCAN_COMPLETE: (u8, u8) = (0, 0x0F);
pub const RX_MPDU: (u8, u8) = (0, 0xC1);
pub const SESSION_PROTECTION_NOTIF: (u8, u8) = (3, 0xFB);

const ADD: u32 = 1;
const REMOVE: u32 = 3;

pub const MAC_ID: u32 = 0;
pub const STA_ID: u32 = 0;
pub const MGMT_TID: u8 = 15;

// この形で送る命令の版（PHY_CONTEXT は 3 も同じ形）
pub const VERSIONS: [((u8, u8), u8); 9] = [
    (SCAN_REQ_UMAC, 15),
    (PHY_CONTEXT, 4),
    (RLC_CONFIG, 2),
    (TLC_MNG_CONFIG, 4),
    (SCD_QUEUE_CONFIG, 3),
    (SEC_KEY, 1),
    (MAC_CONFIG, 1),
    (LINK_CONFIG, 1),
    (STA_CONFIG, 1),
];

pub struct Cmd<const N: usize>(pub [u8; N]);

impl<const N: usize> Cmd<N> {
    fn new() -> Self {
        Cmd([0; N])
    }
    fn u8(mut self, at: usize, value: u8) -> Self {
        self.0[at] = value;
        self
    }
    fn u16(mut self, at: usize, value: u16) -> Self {
        self.0[at..at + 2].copy_from_slice(&value.to_le_bytes());
        self
    }
    fn u32(mut self, at: usize, value: u32) -> Self {
        self.0[at..at + 4].copy_from_slice(&value.to_le_bytes());
        self
    }
    fn u64(mut self, at: usize, value: u64) -> Self {
        self.0[at..at + 8].copy_from_slice(&value.to_le_bytes());
        self
    }
    fn bytes(mut self, at: usize, value: &[u8]) -> Self {
        self.0[at..at + value.len()].copy_from_slice(value);
        self
    }
}

pub fn init_extended() -> Cmd<4> {
    Cmd::new().u32(0, 1 << 1) // NVM を読む
}

pub fn mcc_update(source: bool) -> Cmd<28> {
    Cmd::new().u16(0, 0x5A5A).u8(2, if source { 0x10 } else { 0 }) // 国は「ZZ」（ファームウェアが決める）
}

pub fn scan_cfg(chains: u8, version: u8) -> Cmd<12> {
    let sta = if version < 5 { 0xFF } else { 0 }; // 4 版までは、使わないことを書く
    Cmd::new().u8(2, sta).u32(4, chains as u32).u32(8, chains as u32)
}

pub fn queue_config(tid: u8, size: usize, bc: usize, tfds: usize) -> Cmd<36> {
    Cmd::new()
        .u32(0, 0) // 追加
        .u32(4, 1 << STA_ID)
        .u8(8, tid)
        .u32(16, size.trailing_zeros() - 3)
        .u64(20, bc as u64)
        .u64(28, tfds as u64)
}

pub fn session_protection() -> Cmd<24> {
    Cmd::new().u32(0, MAC_ID).u32(4, ADD).u32(8, 0).u32(12, 900) // つなぐ間（900TU）チャンネルに留まる
}

// key が無ければ取り除く
pub fn sec_key(key: Option<&[u8; 16]>, key_id: u8, group: bool) -> Cmd<80> {
    let flags = 0x02 | if group { 0x40 } else { 0 }; // CCMP
    let action = if key.is_some() { ADD } else { REMOVE };
    Cmd::new().u32(0, action).u32(4, 1 << STA_ID).u32(8, key_id as u32).u32(12, flags).bytes(16, key.map_or(&[], |key| key))
}

pub fn band(channel: u8) -> u8 {
    if channel <= 14 { 1 } else { 0 }
}

// アクセスポイントを探す（SCAN_REQ_UMAC 15 版）
pub fn scan(mac: &Mac, ssid: &[u8], channels: &[u8]) -> Cmd<1940> {
    const GENERAL: usize = 8;
    const CHANNELS: usize = 44;
    const PERIODIC: usize = 584;
    const PROBE: usize = 596;
    let mut cmd = Cmd::new()
        .u32(0, 1) // uid
        .u32(4, 6)
        .u16(GENERAL, 0x02 | 0x80) // 全部知らせる・アクセスポイントが少なければ早めに切り上げる
        .u8(GENERAL + 3, MAC_ID as u8)
        .bytes(GENERAL + 4, &[10, 10, 2, 8, 10])
        .u16(GENERAL + 10, 300)
        .u32(GENERAL + 28, 6)
        .bytes(GENERAL + 32, &[110, 110])
        .bytes(CHANNELS, &[0x20, channels.len() as u8, 10, 2]);
    for (i, &channel) in channels.iter().enumerate() {
        let at = CHANNELS + 4 + i * 8;
        cmd = cmd.u32(at, 1).bytes(at + 4, &[channel, band(channel), 1, 0]); // SSID 0 番を探す
    }
    cmd = cmd.u8(PERIODIC + 2, 1); // 1回だけ

    // プローブ要求: ヘッダと空の SSID、2.4GHz のレート、5GHz のレート
    let header: [u8; 26] = {
        let mut h = [0u8; 26];
        h[0] = 0x40;
        h[4..10].fill(0xFF);
        h[10..16].copy_from_slice(mac);
        h[16..22].fill(0xFF);
        h
    };
    let rates_2g = [1, 8, 0x82, 0x84, 0x8B, 0x96, 0x0C, 0x12, 0x18, 0x24, 50, 4, 0x30, 0x48, 0x60, 0x6C];
    let rates_5g = [1, 8, 0x8C, 0x12, 0x98, 0x24, 0xB0, 0x48, 0x60, 0x6C];
    let buf = PROBE + 20;
    let at_2g = header.len();
    let at_5g = at_2g + rates_2g.len();
    let end = at_5g + rates_5g.len();
    cmd = cmd
        .u16(PROBE, 0)
        .u16(PROBE + 2, header.len() as u16)
        .u16(PROBE + 4, at_2g as u16)
        .u16(PROBE + 6, rates_2g.len() as u16)
        .u16(PROBE + 8, at_5g as u16)
        .u16(PROBE + 10, rates_5g.len() as u16)
        .u16(PROBE + 12, end as u16)
        .u16(PROBE + 16, end as u16)
        .bytes(buf, &header)
        .bytes(buf + at_2g, &rates_2g)
        .bytes(buf + at_5g, &rates_5g);
    // 探す SSID（隠れたネットワークも見つける）
    let direct = PROBE + 532 + 4;
    cmd.u8(direct, 0).u8(direct + 1, ssid.len() as u8).bytes(direct + 2, ssid)
}
