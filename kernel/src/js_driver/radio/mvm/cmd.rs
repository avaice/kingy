// ファームウェアへの命令の中身。数値はすべてリトルエンディアン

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
