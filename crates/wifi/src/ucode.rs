// Intel の無線LANのファームウェアファイル（iwlwifi-*.ucode）を読む
//   88byte のヘッダのあとに {種類(4byte), 長さ(4byte), 中身} が4byte境界で並ぶ（TLV）
//   動かすプログラムは SEC_RT の区画に入っていて、LMAC・UMAC・ページングの順に、区切りの区画をはさんで並ぶ
use crate::le32;

const HEADER_SIZE: usize = 88;
const MAGIC: u32 = 0x0A4C5749;

const TLV_SEC_RT: u32 = 19;
const TLV_PHY_SKU: u32 = 23;
const TLV_API_CHANGES_SET: u32 = 29;
const TLV_ENABLED_CAPABILITIES: u32 = 30;
const TLV_CMD_VERSIONS: u32 = 48;

const CPU1_CPU2_SEPARATOR: u32 = 0xFFFF_CCCC; // LMAC と UMAC の区切り
const PAGING_SEPARATOR: u32 = 0xAAAA_BBBB; // UMAC とページングの区切り

pub const MAX_SECTIONS: usize = 64; // 種類ごとの区画の数の上限（機器に渡す表の大きさ）

#[derive(Clone, Copy)]
pub struct Section<'a> {
    pub offset: u32,     // 機器のメモリのどこに置くか
    pub data: &'a [u8],
}

const EMPTY: Section<'static> = Section { offset: 0, data: &[] };

pub struct Ucode<'a> {
    pub lmac: [Section<'a>; MAX_SECTIONS],
    pub lmac_count: usize,
    pub umac: [Section<'a>; MAX_SECTIONS],
    pub umac_count: usize,
    pub paging: [Section<'a>; MAX_SECTIONS],
    pub paging_count: usize,
    pub phy_config: u32,
    api: [u32; 4],  // できること（API）の bit
    capa: [u32; 4], // できること（CAPA）の bit
    cmd_versions: &'a [u8], // {cmd, group, cmd_ver, notif_ver} の並び
}

impl<'a> Ucode<'a> {
    pub fn parse(file: &'a [u8]) -> Option<Ucode<'a>> {
        if file.len() < HEADER_SIZE || le32(file) != 0 || le32(&file[4..]) != MAGIC {
            return None;
        }
        let mut ucode = Ucode {
            lmac: [EMPTY; MAX_SECTIONS],
            lmac_count: 0,
            umac: [EMPTY; MAX_SECTIONS],
            umac_count: 0,
            paging: [EMPTY; MAX_SECTIONS],
            paging_count: 0,
            phy_config: 0,
            api: [0; 4],
            capa: [0; 4],
            cmd_versions: &[],
        };
        let mut part = 0; // 0: LMAC, 1: UMAC, 2: ページング
        let mut at = HEADER_SIZE;
        while at + 8 <= file.len() {
            let kind = le32(&file[at..]);
            let len = le32(&file[at + 4..]) as usize;
            let data = file.get(at + 8..at + 8 + len)?;
            at += 8 + len.next_multiple_of(4);
            match kind {
                TLV_SEC_RT if len >= 4 => {
                    let section = Section { offset: le32(data), data: &data[4..] };
                    match section.offset {
                        CPU1_CPU2_SEPARATOR => part = 1,
                        PAGING_SEPARATOR => part = 2,
                        _ => {
                            let (list, count) = match part {
                                0 => (&mut ucode.lmac, &mut ucode.lmac_count),
                                1 => (&mut ucode.umac, &mut ucode.umac_count),
                                _ => (&mut ucode.paging, &mut ucode.paging_count),
                            };
                            *list.get_mut(*count)? = section;
                            *count += 1;
                        }
                    }
                }
                TLV_PHY_SKU if len >= 4 => ucode.phy_config = le32(data),
                TLV_API_CHANGES_SET | TLV_ENABLED_CAPABILITIES if len >= 8 => {
                    let index = le32(data) as usize;
                    let bits = if kind == TLV_API_CHANGES_SET { &mut ucode.api } else { &mut ucode.capa };
                    if let Some(word) = bits.get_mut(index) {
                        *word |= le32(&data[4..]);
                    }
                }
                TLV_CMD_VERSIONS => ucode.cmd_versions = &data[..len / 4 * 4],
                _ => {}
            }
        }
        (ucode.lmac_count > 0 && ucode.umac_count > 0).then_some(ucode)
    }

    pub fn has_api(&self, bit: usize) -> bool {
        self.api.get(bit / 32).is_some_and(|word| word & (1 << (bit % 32)) != 0)
    }

    pub fn capa(&self) -> [u32; 4] {
        self.capa
    }

    pub fn has_capa(&self, bit: usize) -> bool {
        self.capa.get(bit / 32).is_some_and(|word| word & (1 << (bit % 32)) != 0)
    }

    // コマンドの版。ファイルに書いていなければ None
    //   group 0 のコマンドは group 1 として書いてある
    pub fn cmd_version(&self, group: u8, cmd: u8) -> Option<u8> {
        self.version(group, cmd, 2)
    }

    // 返事や知らせの版
    pub fn notif_version(&self, group: u8, cmd: u8) -> Option<u8> {
        self.version(group, cmd, 3)
    }

    fn version(&self, group: u8, cmd: u8, at: usize) -> Option<u8> {
        let group = if group == 0 { 1 } else { group };
        self.cmd_versions.chunks_exact(4).find(|e| e[0] == cmd && e[1] == group).map(|e| e[at]).filter(|&v| v != 99)
    }

    // 送れるアンテナ（bit ごと）
    pub fn tx_chains(&self) -> u8 {
        ((self.phy_config >> 16) & 0xF) as u8
    }

    pub fn rx_chains(&self) -> u8 {
        ((self.phy_config >> 20) & 0xF) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 区画を3つ（LMAC, 区切り, UMAC）と CAPA と CMD_VERSIONS を持つ小さなファイルを作る
    fn sample(out: &mut [u8; 256]) -> usize {
        out[4..8].copy_from_slice(&MAGIC.to_le_bytes());
        let mut at = HEADER_SIZE;
        let mut tlv = |out: &mut [u8; 256], kind: u32, data: &[u8]| {
            out[at..at + 4].copy_from_slice(&kind.to_le_bytes());
            out[at + 4..at + 8].copy_from_slice(&(data.len() as u32).to_le_bytes());
            out[at + 8..at + 8 + data.len()].copy_from_slice(data);
            at += 8 + data.len().next_multiple_of(4);
            at
        };
        tlv(out, TLV_SEC_RT, &[0x00, 0x10, 0, 0, 1, 2, 3]);
        tlv(out, TLV_SEC_RT, &CPU1_CPU2_SEPARATOR.to_le_bytes());
        tlv(out, TLV_SEC_RT, &[0x00, 0x20, 0, 0, 9, 9, 9, 9]);
        tlv(out, TLV_ENABLED_CAPABILITIES, &[3, 0, 0, 0, 0x00, 0x40, 0, 0]);
        tlv(out, TLV_PHY_SKU, &0x0033_0018u32.to_le_bytes());
        tlv(out, TLV_CMD_VERSIONS, &[0x08, 3, 1, 0, 0x0D, 1, 15, 0])
    }

    #[test]
    fn parses_sections_and_bits() {
        let mut file = [0u8; 256];
        let len = sample(&mut file);
        let ucode = Ucode::parse(&file[..len]).unwrap();
        assert_eq!(ucode.lmac_count, 1);
        assert_eq!(ucode.lmac[0].offset, 0x1000);
        assert_eq!(ucode.lmac[0].data, &[1, 2, 3]);
        assert_eq!(ucode.umac_count, 1);
        assert_eq!(ucode.umac[0].data, &[9, 9, 9, 9]);
        assert_eq!(ucode.paging_count, 0);
        assert!(ucode.has_capa(110));
        assert!(!ucode.has_capa(109));
        assert_eq!(ucode.cmd_version(3, 0x08), Some(1));
        assert_eq!(ucode.cmd_version(0, 0x0D), Some(15));
        assert_eq!(ucode.cmd_version(3, 0x09), None);
        assert_eq!((ucode.tx_chains(), ucode.rx_chains()), (3, 3));
    }

    #[test]
    fn rejects_other_files() {
        assert!(Ucode::parse(&[0; 100]).is_none());
    }

    // IWLWIFI_UCODE に本物のファームウェア（iwlwifi-cc-a0-77.ucode）の場所があれば読んでみる
    #[test]
    fn real_firmware_if_given() {
        extern crate std;
        let Some(file) = std::env::var_os("IWLWIFI_UCODE").and_then(|path| std::fs::read(path).ok()) else {
            return;
        };
        let ucode = Ucode::parse(&file).unwrap();
        assert_eq!((ucode.lmac_count, ucode.umac_count, ucode.paging_count), (14, 15, 19));
        assert!(ucode.has_capa(110));
        assert_eq!(ucode.cmd_version(1, 0x0D), Some(15));
    }
}
