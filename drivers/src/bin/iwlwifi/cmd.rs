// ファームウェアへの命令の中身。数値はすべてリトルエンディアン
use wifi::Mac;
use wifi::frame::Bss;

// 命令の (グループ, 番号)
pub const INIT_EXTENDED_CFG: (u8, u8) = (2, 0x03);
pub const SOC_CONFIGURATION: (u8, u8) = (2, 0x01);
pub const NVM_GET_INFO: (u8, u8) = (0xC, 0x02);
pub const NVM_ACCESS_COMPLETE: (u8, u8) = (0xC, 0x00);
pub const TX_ANT_CONFIGURATION: (u8, u8) = (0, 0x98);
pub const BT_CONFIG: (u8, u8) = (0, 0x9B);
pub const POWER_TABLE: (u8, u8) = (0, 0x77);
pub const MCC_UPDATE: (u8, u8) = (1, 0xC8);
pub const PHY_CONTEXT: (u8, u8) = (0, 0x08);
pub const SCAN_CFG: (u8, u8) = (1, 0x0C);
pub const SCAN_REQ_UMAC: (u8, u8) = (1, 0x0D);
pub const TEMP_REPORTING_THRESHOLDS: (u8, u8) = (4, 0x04);
pub const DQA_ENABLE: (u8, u8) = (5, 0x00);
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
const MODIFY: u32 = 2;
const REMOVE: u32 = 3;

pub const MAC_ID: u32 = 0;
pub const LINK_ID: u32 = 0;
pub const PHY_ID: u32 = 0;
pub const STA_ID: u32 = 0;
pub const MGMT_TID: u8 = 15;

// LINK_CONFIG の modify_mask
pub const LINK_ACTIVE: u32 = 1 << 0;
pub const LINK_RATES: u32 = 1 << 1;
pub const LINK_QOS: u32 = 1 << 3;
pub const LINK_BEACON_TIMING: u32 = 1 << 4;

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

pub fn soc_configuration() -> Cmd<8> {
    Cmd::new().u32(0, 1) // 単体のカード（CPU に内蔵ではない）
}

pub fn tx_ant(valid: u8) -> Cmd<4> {
    Cmd::new().u32(0, valid as u32)
}

pub fn bt_config() -> Cmd<8> {
    Cmd::new().u32(0, 1).u32(4, 1 << 4)
}

pub fn dqa_enable() -> Cmd<4> {
    Cmd::new() // 命令のキューは 0
}

pub fn temp_thresholds() -> Cmd<20> {
    Cmd::new() // 温度の管理はファームウェアに任せる
}

pub fn power_table() -> Cmd<4> {
    Cmd::new() // 省電力にしない
}

pub fn mcc_update(source: bool) -> Cmd<28> {
    Cmd::new().u16(0, 0x5A5A).u8(2, if source { 0x10 } else { 0 }) // 国は「ZZ」（ファームウェアが決める）
}

pub fn scan_cfg(chains: u8, version: u8) -> Cmd<12> {
    let sta = if version < 5 { 0xFF } else { 0 }; // 4 版までは、使わないことを書く
    Cmd::new().u8(2, sta).u32(4, chains as u32).u32(8, chains as u32)
}

// 何もしていなくても、アクセスポイントに切られないように 25 秒ごとに知らせる
pub fn mac_power() -> Cmd<40> {
    Cmd::new().u32(0, MAC_ID).u16(6, 25)
}

// グループ宛てのフレームを全部受け取る
pub fn mcast_filter(bssid: &Mac) -> Cmd<12> {
    Cmd::new().u8(0, 1).u8(3, 1).bytes(4, bssid)
}

pub fn mac_config(action_add: bool, mac: &Mac, assoc_id: Option<u16>) -> Cmd<52> {
    let filter = if assoc_id.is_some() { 4 } else { 4 | 8 }; // 全員宛てを受け取る（つなぐまではビーコンも）
    Cmd::new()
        .u32(0, MAC_ID)
        .u32(4, if action_add { ADD } else { MODIFY })
        .u32(8, 5) // 子機
        .bytes(12, mac)
        .u32(20, filter)
        .u8(36, assoc_id.is_some() as u8)
        .u16(40, assoc_id.unwrap_or(0))
}

// wide なら、チャンネルの番号は 32bit
pub fn phy_context(channel: u8, wide: bool) -> Cmd<32> {
    let cmd = Cmd::new().u32(0, PHY_ID).u32(4, ADD);
    if wide { cmd.u32(8, channel as u32).u8(12, band(channel)) } else { cmd.u8(8, band(channel)).u8(9, channel) }
}

pub fn beacon_filter() -> Cmd<60> {
    Cmd::new() // ビーコンを全部受け取る
}

pub fn rlc_config() -> Cmd<32> {
    Cmd::new().u32(0, PHY_ID).u32(4, 0x1406) // アンテナ A と B で受ける
}

// LINK_CONFIG。bss が無ければ追加だけ
pub fn link_config(add: bool, mac: &Mac, bss: Option<&Bss>, phy: bool, mask: u32, active: bool) -> Cmd<208> {
    let mut cmd = Cmd::new()
        .u32(0, if add { ADD } else { MODIFY })
        .u32(4, LINK_ID)
        .u32(8, MAC_ID)
        .u32(12, if phy { PHY_ID } else { u32::MAX })
        .bytes(16, mac)
        .u32(24, mask)
        .u32(28, active as u32);
    if let Some(bss) = bss {
        let (cck, ofdm) = basic_rates(bss);
        cmd = cmd.u32(36, cck).u32(40, ofdm).u32(44, bss.short_preamble() as u32).u32(48, bss.short_slot() as u32);
        // 待ち時間（QoS のない AP のときの既定値）。ファームウェアの順番は BK BE VI VO
        let acs: [(u16, u16, u8, u16, u8); 4] = [(15, 1023, 7, 0, 1), (15, 1023, 3, 0, 2), (7, 15, 2, 94 * 32, 3), (3, 7, 2, 47 * 32, 4)];
        for (i, &(cw_min, cw_max, aifs, txop, fifo)) in acs.iter().enumerate() {
            let at = 60 + i * 8;
            cmd = cmd.u16(at, cw_min).u16(at + 2, cw_max).u8(at + 4, aifs).u8(at + 5, 1 << fifo).u16(at + 6, txop);
        }
        let bi = bss.beacon_interval as u32;
        cmd = cmd.u32(136, bi).u32(140, bi * bss.dtim_period.max(1) as u32);
    }
    cmd
}

// 返事（ACK）に使うレート（CCK と OFDM のビット）。基本レートと、それより低い必須のレート
fn basic_rates(bss: &Bss) -> (u32, u32) {
    let (mut cck, mut ofdm) = (0, 0);
    for &rate in &bss.basic_rates[..bss.basic_rate_count] {
        match rate {
            2 => cck |= 1,
            4 => cck |= 2,
            11 => cck |= 4,
            22 => cck |= 8,
            12 => ofdm |= 1,
            18 => ofdm |= 2,
            24 => ofdm |= 4,
            36 => ofdm |= 8,
            48 => ofdm |= 16,
            72 => ofdm |= 32,
            96 => ofdm |= 64,
            108 => ofdm |= 128,
            _ => {}
        }
    }
    let below = |rates: u32, rate: u32| if rates == 0 || rates.trailing_zeros() > rate { 1 << rate } else { 0 };
    ofdm |= 1 | below(ofdm, 2) | below(ofdm, 4);
    if bss.channel <= 14 {
        cck |= 1 | below(cck, 1) | below(cck, 2) | below(cck, 3);
    }
    (cck, ofdm)
}

pub fn sta_config(bssid: &Mac, assoc_id: u16) -> Cmd<96> {
    Cmd::new()
        .u32(0, STA_ID)
        .u32(4, LINK_ID)
        .bytes(8, bssid)
        .bytes(16, bssid)
        .u32(24, 0) // 相手はアクセスポイント
        .u32(28, assoc_id as u32)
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

pub fn tlc_config(channel: u8, chains: u8) -> Cmd<28> {
    let rates: u16 = if channel <= 14 { 0x0FFF } else { 0x0FF0 }; // 11b/g、または 11a のレート
    Cmd::new().u8(0, STA_ID as u8).u8(6, chains).u16(10, rates)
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
