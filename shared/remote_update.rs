// ブート領域（MBR・stage2・kernel・起動USBを識別するID）のセクタ数。dev.sh も読む
pub const BOOT_SECTORS: usize = 16384;
pub const KERNEL_LBA: usize = 8;
pub const SECTOR: usize = 512;
pub const BOOT_ID_LBA: u64 = BOOT_SECTORS as u64 - 1;
pub const BOOT_ID_ADDR: usize = 0xA000;
pub const BOOT_MAGIC: &[u8; 8] = b"KNGYUP1!";
pub const KERNEL_FILE: &[u8] = b"system/kernel.bin"; // GPT のパーティションに入れたときのカーネル（UEFI のローダーが読む）
#[allow(dead_code)]
pub const LOADER_FILE: &[u8] = b"EFI/BOOT/BOOTX64.EFI"; // UEFI のローダー
// インストーラー（kernel を feature installer でビルドしたもの）。ブート領域の後ろ半分に置く
pub const INSTALLER_LBA: usize = BOOT_SECTORS / 2;
// ここが INSTALL_MAGIC で始まっていたら、stage2・UEFI のローダーはインストーラーを読む（インストーラーが消す）
pub const INSTALL_FLAG_LBA: u64 = BOOT_SECTORS as u64 - 2;
pub const INSTALL_MAGIC: &[u8; 8] = b"KNGYINST";
// 代わりに ENTRY_MAGIC で始まっていたら、UEFI のローダーが、続くパーティションを起動項目に登録する（ローダーが消す）
//   番号（u32）・空き（4）・開始位置（u64）・大きさ（u64。どちらもディスクのブロック単位）・GUID（16）
#[allow(dead_code)]
pub const ENTRY_MAGIC: &[u8; 8] = b"KNGYBOOT";
pub const KERNEL_LIMIT: usize = (INSTALLER_LBA - KERNEL_LBA) * SECTOR;
pub const INSTALLER_LIMIT: usize = (INSTALL_FLAG_LBA as usize - INSTALLER_LBA) * SECTOR;
pub const DICTIONARY_LIMIT: usize = 24 * 1024 * 1024;
pub const AREA_LIMIT: usize = 224 * 1024 * 1024; // tools/remote_update.py と同じ
pub const PACKAGE_LIMIT: usize = 8 + KERNEL_LIMIT + AREA_LIMIT;

pub const HEADER_SIZE: usize = 48;
pub const SIGNATURE_SIZE: usize = 64;
pub const PREFIX_SIZE: usize = HEADER_SIZE + SIGNATURE_SIZE;

pub const APP_SIGNATURE: &[u8] = b"system/KNGYUPD.SIG";
pub const APP_MAGIC: &[u8; 8] = b"KNGYAPP2";
pub const DRIVER_MAGIC: &[u8; 8] = b"KNGYDRV1";
// 更新できるアプリ（署名はこのパッケージとランタイムの組に付ける）
pub const UPDATER: &[u8] = b"sysinfo";
pub const UPDATE_PERMISSION: u8 = 8;

pub struct Header<'a> {
    pub size: usize,
    pub digest: &'a [u8],
}

impl<'a> Header<'a> {
    pub fn parse(bytes: &'a [u8]) -> Option<Self> {
        if bytes.len() != HEADER_SIZE || &bytes[..8] != b"KNGYPKG3" || bytes[8..12] != [cfg!(target_arch = "x86") as u8, 0, 0, 0] {
            return None;
        }
        let size = u32::from_le_bytes(bytes[12..16].try_into().ok()?) as usize;
        (size > 0 && size <= PACKAGE_LIMIT).then_some(Self {
            size,
            digest: &bytes[16..48],
        })
    }
}

fn parts<const N: usize>(mut data: &[u8]) -> Option<[&[u8]; N]> {
    let (sizes, rest) = data.split_at_checked(N * 4)?;
    data = rest;
    let mut parts = [&[][..]; N];
    for (part, size) in parts.iter_mut().zip(sizes.chunks_exact(4)) {
        let len = u32::from_le_bytes(size.try_into().ok()?) as usize;
        if len == 0 {
            return None;
        }
        (*part, data) = data.split_at_checked(len)?;
    }
    data.is_empty().then_some(parts)
}

// [カーネル, ユーザー領域]
pub fn system(data: &[u8]) -> Option<[&[u8]; 2]> {
    let [kernel, area] = parts(data)?;
    (kernel.len() <= KERNEL_LIMIT && area.len() <= AREA_LIMIT).then_some([kernel, area])
}
