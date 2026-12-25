// GPT（GUID パーティションテーブル）を読む
use crate::usb_storage::SECTOR;

const MAX_ENTRIES: usize = 256;

// 種類の GUID（GPT の並び。前の 3 つは逆順）
pub const ESP: [u8; 16] = [0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B];

pub struct Partition {
    pub kind: [u8; 16], // 種類の GUID
    pub start: u64,     // 最初のセクタ
    pub guid: [u8; 16], // パーティションごとの GUID
}

fn u32_at(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(core::array::from_fn(|i| bytes[at + i]))
}

// ディスクの2つ目のセクタが、GPT のものか
pub fn is_header(sector: &[u8; SECTOR]) -> bool {
    sector.starts_with(b"EFI PART")
}

// 使っているパーティションを並び順に f に渡し、f が Some を返したら、それを返す。read(lba, buf) で1セクタずつ読む。
// GPT の位置はディスクのブロック単位なので、unit（1 ブロックが 512 バイトのセクタ何個分か）を掛けてセクタにする。
// GPT でないか、読めなければ外側が None
pub fn find<T>(unit: u64, mut read: impl FnMut(u64, &mut [u8]) -> Option<()>, mut f: impl FnMut(Partition) -> Option<T>) -> Option<Option<T>> {
    let mut sector = [0u8; SECTOR];
    read(unit, &mut sector)?;
    if !is_header(&sector) {
        return None;
    }
    let table = u64_at(&sector, 72).checked_mul(unit)?;
    let count = u32_at(&sector, 80).min(MAX_ENTRIES);
    let size = u32_at(&sector, 84);
    if !(128..=SECTOR).contains(&size) || SECTOR % size != 0 {
        return None;
    }
    let per_sector = SECTOR / size;
    for index in 0..count {
        if index % per_sector == 0 {
            read(table + (index / per_sector) as u64, &mut sector)?;
        }
        let entry = &sector[index % per_sector * size..][..size];
        if entry[..16] == [0; 16] {
            continue; // 使っていない行
        }
        let found = f(Partition { kind: core::array::from_fn(|i| entry[i]), start: u64_at(entry, 32).saturating_mul(unit), guid: core::array::from_fn(|i| entry[16 + i]) });
        if found.is_some() {
            return Some(found);
        }
    }
    Some(None)
}
