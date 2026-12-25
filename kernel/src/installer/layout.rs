// 入れ先のディスク（disk::TARGET）の並びを作って、USB メモリのファイルを写す
//   Bios : USB メモリと同じ並び（ブート領域 + FAT32）。ディスク全体を使う
//   Erase: GPT にして、ディスク全体を 1 つの EFI システムパーティション（FAT32）にする
//   Free : 今の GPT の空き領域に、FAT32 のパーティションを足す（ほかのパーティションには触らない）
//   Replace: 今の GPT のパーティションを 1 つ、Kingy の FAT32 にする（ほかのパーティションには触らない）
// UEFI で起動する並び（Erase・Free・Replace）では、カーネルを system/kernel.bin に置く
// 位置と大きさは 512 バイトのセクタ単位で扱う。GPT と FAT32 の中身だけは、ディスクのブロック単位で書く（unit = 1 ブロックのセクタ数）
use crate::fat32::{self, Entry, Fat32};
use crate::remote_update::{ENTRY_MAGIC, BOOT_ID_LBA, BOOT_MAGIC, BOOT_SECTORS, INSTALL_FLAG_LBA, KERNEL_FILE, KERNEL_LBA, KERNEL_LIMIT, SECTOR};
use crate::{disk, entropy, gpt, memory};

// 今していること（画面に一言で出す）
#[derive(Clone, Copy, PartialEq)]
pub enum Step {
    Boot,
    Partition,
    Format,
    Copy,
    Kernel,
}

impl Step {
    // ログに書く名前
    pub fn name(self) -> &'static [u8] {
        match self {
            Step::Boot => b"boot area",
            Step::Partition => b"partition",
            Step::Format => b"format",
            Step::Copy => b"copy",
            Step::Kernel => b"kernel",
        }
    }
}

#[derive(Clone, Copy)]
pub enum Layout {
    Bios,
    Erase,
    Free { start: u64, sectors: u64 },
    Replace { entry: usize, start: u64, sectors: u64 }, // entry は GPT の表の行
}

impl Layout {
    // ほかの OS を残すので、UEFI の起動項目に登録しないと起動できないことがある
    pub fn needs_entry(self) -> bool {
        matches!(self, Layout::Free { .. } | Layout::Replace { .. })
    }
}

const TARGET: usize = disk::TARGET;
const ALIGN: u64 = 2048; // パーティションは 1MiB 単位で始める
const ENTRY_SIZE: usize = 128;
const ENTRIES: usize = 128;
const TABLE: usize = ENTRY_SIZE * ENTRIES; // パーティションの表（16KiB）
const TABLE_SECTORS: u64 = (TABLE / SECTOR) as u64;
const MAX_BLOCK: usize = 4096;
const BUFFER_PAGES: usize = 64; // 一度に写す大きさ（256KiB）
const BUFFER: usize = BUFFER_PAGES * memory::PAGE_SIZE;
// Microsoft basic data（macOS・Windows が FAT32 に使う種類）。GPT の並び（前の 3 つは逆順）
const BASIC_DATA: [u8; 16] = [0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7];

static mut ENTRY_TABLE: [u8; TABLE] = [0; TABLE];

fn table() -> &'static mut [u8; TABLE] {
    unsafe { &mut *(&raw mut ENTRY_TABLE) }
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}
fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}
fn put32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
fn put64(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

// FAT32 に入れるものの大きさ（USB メモリで使っている分と、カーネルと、余裕）
pub fn needed_sectors(usb: &Fat32) -> u64 {
    let used = usb.usage().map_or(0, |(used, _)| used);
    used + used / 4 + (KERNEL_LIMIT / SECTOR) as u64 + (64 << 20) / SECTOR as u64
}

pub fn fits(layout: Layout, unit: u64, disk: u64, need: u64) -> bool {
    // 4KiB のブロックの FAT32 は、256MiB より小さいと FAT32 とみなされない（クラスタが 65525 個要る）
    let need = if unit > 1 { need.max(540_672) } else { need };
    match layout {
        Layout::Bios => unit == 1 && disk >= BOOT_SECTORS as u64 + need,
        Layout::Erase => disk >= 2 * ALIGN + need + TABLE_SECTORS + unit,
        Layout::Free { sectors, .. } | Layout::Replace { sectors, .. } => sectors >= need,
    }
}

// パーティションの種類（インストール先の画面で、何が入っているかを見せる）
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Efi,
    Mac,
    Windows,
    Linux,
    Kingy,
    Data, // Microsoft basic data（ディスクユーティリティで作った FAT など）。Kingy で上書きできる
    Other,
}

#[derive(Clone, Copy)]
pub struct Part {
    pub entry: usize, // GPT の表の行
    pub start: u64,
    pub end: u64,
    pub kind: Kind,
    name: [u8; 72], // GPT の名前（UTF-8）
    name_len: usize,
}

impl Part {
    pub fn name(&self) -> &[u8] {
        &self.name[..self.name_len]
    }

    pub fn sectors(&self) -> u64 {
        self.end + 1 - self.start
    }
}

pub const MAX_PARTS: usize = 16;

// GPT のディスクの中身。パーティションは開始位置の順
#[derive(Clone, Copy)]
pub struct DiskMap {
    pub parts: [Option<Part>; MAX_PARTS],
    pub free: Option<(u64, u64)>, // いちばん大きい空き領域（開始位置, セクタ数）
}

impl DiskMap {
    pub fn has(&self, kind: Kind) -> bool {
        self.parts.iter().flatten().any(|part| part.kind == kind)
    }
}

// 種類の GUID（GPT の並び。前の 3 つは逆順）
const APFS: [u8; 16] = [0xEF, 0x57, 0x34, 0x7C, 0x00, 0x00, 0xAA, 0x11, 0xAA, 0x11, 0x00, 0x30, 0x65, 0x43, 0xEC, 0xAC];
const HFS: [u8; 16] = [0x00, 0x53, 0x46, 0x48, 0x00, 0x00, 0xAA, 0x11, 0xAA, 0x11, 0x00, 0x30, 0x65, 0x43, 0xEC, 0xAC];
const APPLE_BOOT: [u8; 16] = [0x74, 0x6F, 0x6F, 0x42, 0x00, 0x00, 0xAA, 0x11, 0xAA, 0x11, 0x00, 0x30, 0x65, 0x43, 0xEC, 0xAC];
const WINDOWS_RESERVED: [u8; 16] = [0x16, 0xE3, 0xC9, 0xE3, 0x5C, 0x0B, 0xB8, 0x4D, 0x81, 0x7D, 0xF9, 0x2D, 0xF0, 0x02, 0x15, 0xAE];
const WINDOWS_RECOVERY: [u8; 16] = [0xA4, 0xBB, 0x94, 0xDE, 0xD1, 0x06, 0x40, 0x4D, 0xA1, 0x6A, 0xBF, 0xD5, 0x01, 0x79, 0xD6, 0xAC];
const LINUX: [u8; 16] = [0xAF, 0x3D, 0xC6, 0x0F, 0x83, 0x84, 0x72, 0x47, 0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47, 0x7D, 0xE4];

// GPT を読んで、パーティションの種類と、いちばん大きい空き領域を返す。GPT でなければ None
pub fn scan(read: Read, unit: u64, disk_sectors: u64) -> Option<DiskMap> {
    // MBR に、ディスク全体を覆う 0xEE の行がなければ、GPT ではない（MBR で作り直しても、末尾に古い控えが残っていることがある）
    let mut header = [0u8; SECTOR];
    read(0, &mut header)?;
    if header[510..] != [0x55, 0xAA] || (0..4).all(|i| header[0x1BE + i * 16 + 4] != 0xEE) {
        return None;
    }
    read_table(read, unit, disk_sectors / unit - 1, &mut header)?;
    let windows = table().chunks(ENTRY_SIZE).any(|entry| entry[..16] == WINDOWS_RESERVED);
    let mut map = DiskMap { parts: [None; MAX_PARTS], free: largest_gap(unit, u64_at(&header, 40), u64_at(&header, 48)) };
    let mut count = 0;
    for (index, entry) in table().chunks(ENTRY_SIZE).enumerate().filter(|(_, entry)| entry[..16] != [0; 16]) {
        let kind: [u8; 16] = entry[..16].try_into().unwrap();
        let kind = match kind {
            gpt::ESP => Kind::Efi,
            APFS | HFS | APPLE_BOOT => Kind::Mac,
            WINDOWS_RESERVED | WINDOWS_RECOVERY => Kind::Windows,
            BASIC_DATA if entry[56..66] == *b"K\0I\0N\0G\0Y\0" => Kind::Kingy, // add_partition が付ける名前
            BASIC_DATA if windows || is_ntfs(read, u64_at(entry, 32) * unit) => Kind::Windows,
            BASIC_DATA => Kind::Data,
            LINUX => Kind::Linux,
            _ => Kind::Other,
        };
        if count < MAX_PARTS {
            let mut part = Part { entry: index, start: u64_at(entry, 32) * unit, end: (u64_at(entry, 40) + 1) * unit - 1, kind, name: [0; 72], name_len: 0 };
            // 名前は UTF-16。入りきらない字は切る
            let units = entry[56..128].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0);
            for c in char::decode_utf16(units).map(|c| c.unwrap_or('?')) {
                let len = c.len_utf8();
                if part.name_len + len > part.name.len() {
                    break;
                }
                c.encode_utf8(&mut part.name[part.name_len..]);
                part.name_len += len;
            }
            map.parts[count] = Some(part);
            count += 1;
        }
    }
    map.parts[..count].sort_unstable_by_key(|part| part.map_or(u64::MAX, |part| part.start));
    Some(map)
}

// Windows のパーティション（NTFS か、BitLocker で暗号化したもの）か。Boot Camp のディスクには Microsoft reserved がない
fn is_ntfs(read: Read, start: u64) -> bool {
    let mut sector = [0u8; SECTOR];
    read(start, &mut sector).is_none() || matches!(&sector[3..11], b"NTFS    " | b"-FVE-FS-")
}

// first〜last（使えるブロック）のうち、表のどのパーティションにも入っていない、いちばん大きい部分（セクタ単位）
fn largest_gap(unit: u64, first: u64, last: u64) -> Option<(u64, u64)> {
    let used = |lba: u64| entries().find(|&(start, end)| (start..=end).contains(&lba));
    let mut best: Option<(u64, u64)> = None;
    for candidate in core::iter::once(first).chain(entries().map(|(_, end)| end + 1)) {
        let start = candidate.next_multiple_of(ALIGN / unit);
        if start > last || used(start).is_some() {
            continue;
        }
        let end = entries().map(|(s, _)| s).filter(|&s| s > start).fold(last + 1, u64::min);
        let sectors = end - start;
        if best.is_none_or(|(_, size)| sectors > size) {
            best = Some((start, sectors));
        }
    }
    best.map(|(start, blocks)| (start * unit, blocks * unit))
}

// 表の中の使われているパーティション（開始, 終わり）。ブロック単位
fn entries() -> impl Iterator<Item = (u64, u64)> {
    table().chunks(ENTRY_SIZE).filter(|entry| entry[..16] != [0; 16]).map(|entry| (u64_at(entry, 32), u64_at(entry, 40)))
}

type Read<'a> = &'a mut dyn FnMut(u64, &mut [u8]) -> Option<()>;

// GPT の見出しと表を読む。先頭のものが壊れていたら、ディスクの最後のブロック（last）の控えを使う。
// header は先頭に書く形にして返し、表は ENTRY_TABLE に入れる
fn read_table(read: Read, unit: u64, last: u64, header: &mut [u8; SECTOR]) -> Option<()> {
    if read_copy(read, unit, 1, last, header).is_some() {
        return Some(());
    }
    read_copy(read, unit, last, last, header)?;
    put64(header, 24, 1);
    put64(header, 32, last);
    put64(header, 72, 2);
    Some(())
}

// lba 番のブロックにある見出しと、その表を読む。CRC が合わないか、場所がおかしければ None
fn read_copy(read: Read, unit: u64, lba: u64, last: u64, header: &mut [u8; SECTOR]) -> Option<()> {
    let block = unit as usize * SECTOR;
    read(lba * unit, header)?;
    let size = u32_at(header, 12) as usize;
    if &header[..8] != b"EFI PART" || !(92..=SECTOR).contains(&size) {
        return None;
    }
    let crc = u32_at(header, 16);
    seal(header);
    let count = u32_at(header, 80) as usize;
    if u32_at(header, 16) != crc || u32_at(header, 84) as usize != ENTRY_SIZE || !(1..=ENTRIES).contains(&count) {
        return None;
    }
    let blocks = (count * ENTRY_SIZE).div_ceil(block) as u64;
    let (other, first_usable, last_usable) = (u64_at(header, 32), u64_at(header, 40), u64_at(header, 48));
    let backup = if lba == 1 { other } else { lba };
    let place = u64_at(header, 72);
    let outside = |start: u64| start >= 2 && start + blocks <= first_usable || start > last_usable && start + blocks <= backup;
    if u64_at(header, 24) != lba
        || backup > last
        || !(2 + blocks..=last_usable).contains(&first_usable)
        || last_usable >= backup - blocks
        || place > last
        || !outside(place)
    {
        return None;
    }
    let table = table();
    table.fill(0);
    read(place * unit, &mut table[..blocks as usize * block])?;
    let sound = crc32(&table[..count * ENTRY_SIZE]) == u32_at(header, 88) && entries().all(|(start, end)| start <= end && end <= last);
    sound.then_some(())
}

pub fn install(usb: &Fat32, layout: Layout, disk_sectors: u64, progress: &mut dyn FnMut(Step, u64, u64)) -> Result<(), &'static [u8]> {
    let buffer = memory::alloc_contiguous(BUFFER_PAGES).ok_or(b"out of memory".as_slice())?;
    let buffer = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, BUFFER) };
    let result = install_with(usb, layout, disk_sectors, buffer, progress);
    for page in 0..BUFFER_PAGES {
        memory::free(buffer.as_ptr() as usize + page * memory::PAGE_SIZE);
    }
    result
}

fn install_with(usb: &Fat32, layout: Layout, disk_sectors: u64, buffer: &mut [u8], progress: &mut dyn FnMut(Step, u64, u64)) -> Result<(), &'static [u8]> {
    let unit = disk::unit(TARGET);
    let last = disk_sectors / unit - 1;
    let (start, sectors) = match layout {
        Layout::Bios => {
            progress(Step::Boot, 0, 1);
            write_boot_area(disk_sectors, buffer).ok_or(b"cannot write the boot area".as_slice())?;
            (BOOT_SECTORS as u64, disk_sectors - BOOT_SECTORS as u64)
        }
        Layout::Erase => {
            let start = ALIGN;
            let end = (last * unit - TABLE_SECTORS) / ALIGN * ALIGN; // 控えの表の手前まで
            progress(Step::Partition, 0, 1);
            new_gpt(last).ok_or(b"cannot write GPT".as_slice())?;
            add_partition(unit, last, start, end - start, gpt::ESP).ok_or(b"cannot write GPT".as_slice())?;
            (start, end - start)
        }
        Layout::Free { start, sectors } => {
            progress(Step::Partition, 0, 1);
            add_partition(unit, last, start, sectors, BASIC_DATA).ok_or(b"cannot write GPT".as_slice())?;
            (start, sectors)
        }
        Layout::Replace { entry, start, sectors } => {
            progress(Step::Partition, 0, 1);
            replace_partition(unit, last, entry, start, sectors).ok_or(b"cannot write GPT".as_slice())?;
            (start, sectors)
        }
    };
    let sectors = sectors.min(u32::MAX as u64) / unit * unit;
    progress(Step::Format, 0, 1);
    format(unit, start, sectors, buffer).ok_or(b"cannot format".as_slice())?;
    let target = fat32::mount_at(TARGET, start).ok_or(b"cannot mount".as_slice())?;
    let total = usb.usage().map_or(1, |(used, _)| used * SECTOR as u64);
    let mut copied = 0;
    let mut path = Path { bytes: [0; 1024], len: 0 };
    let result = copy_dir(usb, &target, &usb.root(), &mut path, buffer, &mut |bytes| {
        copied += bytes as u64;
        progress(Step::Copy, copied, total);
    });
    let result = result.ok_or(b"cannot copy files".as_slice()).and_then(|()| match layout {
        Layout::Bios => Ok(()),
        _ => {
            progress(Step::Kernel, 0, 1);
            write_kernel(&target, buffer).ok_or(b"cannot write the kernel".as_slice())
        }
    });
    target.release();
    result?;
    disk::sync_on(TARGET).ok_or(b"cannot write".as_slice())?;
    if layout.needs_entry() {
        request_entry(unit, last, start / unit).ok_or(b"cannot write to USB".as_slice())?;
    }
    Ok(())
}

// 次に USB メモリから起動したとき、start 番のブロックから始まるパーティションを、ローダーが UEFI の起動項目に登録するようにする
fn request_entry(unit: u64, last: u64, start: u64) -> Option<()> {
    let mut header = [0u8; SECTOR];
    read_table(&mut |lba, buf| disk::read_on(TARGET, lba, buf), unit, last, &mut header)?;
    let count = u32_at(&header, 80) as usize;
    let (index, entry) = table()[..count * ENTRY_SIZE].chunks(ENTRY_SIZE).enumerate().find(|(_, entry)| entry[..16] != [0; 16] && u64_at(entry, 32) == start)?;
    let mut sector = [0u8; SECTOR];
    sector[..8].copy_from_slice(ENTRY_MAGIC);
    put32(&mut sector, 8, index as u32 + 1);
    put64(&mut sector, 16, start);
    put64(&mut sector, 24, u64_at(entry, 40) - start + 1);
    sector[32..48].copy_from_slice(&entry[16..32]);
    disk::write(INSTALL_FLAG_LBA, &sector)?;
    disk::sync()
}

// USB メモリのブート領域（MBR・stage2・カーネル・インストーラー）を写す。
// ユーザー領域をディスクの終わりまで広げ、起動 ID は新しく作る
fn write_boot_area(disk_sectors: u64, buffer: &mut [u8]) -> Option<()> {
    let run = (buffer.len() / SECTOR) as u64;
    for lba in (0..INSTALL_FLAG_LBA).step_by(run as usize) {
        let count = run.min(INSTALL_FLAG_LBA - lba) as usize;
        let chunk = &mut buffer[..count * SECTOR];
        disk::read(lba, chunk)?;
        if lba == 0 {
            put32(chunk, 0x1BE + 16 + 12, (disk_sectors - BOOT_SECTORS as u64).min(u32::MAX as u64) as u32); // パーティション2の大きさ
        }
        disk::write_on(TARGET, lba, chunk)?;
    }
    let mut sector = [0u8; SECTOR];
    disk::write_on(TARGET, INSTALL_FLAG_LBA, &sector)?;
    sector[..BOOT_MAGIC.len()].copy_from_slice(BOOT_MAGIC);
    entropy::read(&mut sector[BOOT_MAGIC.len()..BOOT_MAGIC.len() + 16]);
    disk::write_on(TARGET, BOOT_ID_LBA, &sector)?;
    // 前に GPT だったなら、ディスクの終わりにある控えを消す
    let zero = [0u8; SECTOR];
    for lba in disk_sectors - 1 - TABLE_SECTORS..disk_sectors {
        disk::write_on(TARGET, lba, &zero)?;
    }
    Some(())
}

// パーティションのない GPT を作る（ディスク全体を覆う保護用の MBR、見出し、表、終わりの控え）
fn new_gpt(last: u64) -> Option<()> {
    let unit = disk::unit(TARGET);
    let table_blocks = TABLE_SECTORS / unit;
    let mut mbr = [0u8; SECTOR];
    mbr[446..462].copy_from_slice(&[0, 0, 2, 0, 0xEE, 0xFF, 0xFF, 0xFF, 1, 0, 0, 0, 0, 0, 0, 0]);
    put32(&mut mbr, 446 + 12, last.min(u32::MAX as u64) as u32);
    mbr[510..].copy_from_slice(&[0x55, 0xAA]);
    write_block(unit, 0, &mbr)?;

    let mut header = [0u8; SECTOR];
    header[..8].copy_from_slice(b"EFI PART");
    put32(&mut header, 8, 0x10000);
    put32(&mut header, 12, 92);
    put64(&mut header, 24, 1);
    put64(&mut header, 32, last);
    put64(&mut header, 40, 2 + table_blocks);
    put64(&mut header, 48, last - 1 - table_blocks);
    header[56..72].copy_from_slice(&guid());
    put64(&mut header, 72, 2);
    put32(&mut header, 80, ENTRIES as u32);
    put32(&mut header, 84, ENTRY_SIZE as u32);
    table().fill(0);
    write_gpt(unit, &mut header)
}

// 表の空いた行にパーティションを足して、見出しと表を（控えも）書き直す
fn add_partition(unit: u64, last: u64, start: u64, sectors: u64, kind: [u8; 16]) -> Option<()> {
    let mut header = [0u8; SECTOR];
    read_table(&mut |lba, buf| disk::read_on(TARGET, lba, buf), unit, last, &mut header)?;
    let count = u32_at(&header, 80) as usize;
    let entry = table()[..count * ENTRY_SIZE].chunks_mut(ENTRY_SIZE).find(|entry| entry[..16] == [0; 16])?;
    entry.fill(0);
    entry[..16].copy_from_slice(&kind);
    entry[16..32].copy_from_slice(&guid());
    put64(entry, 32, start / unit);
    put64(entry, 40, (start + sectors) / unit - 1);
    name_kingy(entry);
    write_gpt(unit, &mut header)
}

// 表の index 行目を Kingy のパーティションにする（場所と GUID はそのまま）。
// 画面で選んだときと場所が違えば書かない
fn replace_partition(unit: u64, last: u64, index: usize, start: u64, sectors: u64) -> Option<()> {
    let mut header = [0u8; SECTOR];
    read_table(&mut |lba, buf| disk::read_on(TARGET, lba, buf), unit, last, &mut header)?;
    let count = u32_at(&header, 80) as usize;
    let entry = table()[..count * ENTRY_SIZE].chunks_mut(ENTRY_SIZE).nth(index)?;
    if entry[..16] != BASIC_DATA || u64_at(entry, 32) * unit != start || (u64_at(entry, 40) + 1) * unit != start + sectors {
        return None;
    }
    put64(entry, 48, 0); // 属性
    name_kingy(entry);
    write_gpt(unit, &mut header)
}

// 名前を KINGY にする（scan はこの名前で Kingy のパーティションを見分ける）
fn name_kingy(entry: &mut [u8]) {
    entry[56..128].fill(0);
    for (i, c) in "KINGY".encode_utf16().enumerate() {
        entry[56 + i * 2..58 + i * 2].copy_from_slice(&c.to_le_bytes());
    }
}

// sector を block 番のブロックの先頭に書き、残りは 0 にする
fn write_block(unit: u64, block: u64, sector: &[u8; SECTOR]) -> Option<()> {
    let mut bytes = [0u8; MAX_BLOCK];
    bytes[..SECTOR].copy_from_slice(sector);
    disk::write_on(TARGET, block * unit, bytes.get(..unit as usize * SECTOR)?)
}

// 見出し（header は 1 番のブロックのもの）と表を、終わりの控えと先頭に書く。
// 途中で電源が切れても、どちらかは読めるように、控えを書き終えてから先頭を書く
fn write_gpt(unit: u64, header: &mut [u8; SECTOR]) -> Option<()> {
    let count = u32_at(header, 80) as usize;
    let table = &table()[..(count * ENTRY_SIZE).next_multiple_of(unit as usize * SECTOR)];
    put32(header, 88, crc32(&table[..count * ENTRY_SIZE]));
    let (primary, backup) = (u64_at(header, 24), u64_at(header, 32));
    let backup_table = backup - (table.len() / SECTOR) as u64 / unit;
    let mut copy = *header;
    put64(&mut copy, 24, backup);
    put64(&mut copy, 32, primary);
    put64(&mut copy, 72, backup_table);
    for (mut header, lba, place) in [(copy, backup, backup_table), (*header, primary, u64_at(header, 72))] {
        seal(&mut header);
        disk::write_on(TARGET, place * unit, table)?;
        write_block(unit, lba, &header)?;
        disk::sync_on(TARGET)?;
    }
    Some(())
}

// 見出しの CRC を入れる
fn seal(header: &mut [u8; SECTOR]) {
    let size = u32_at(header, 12) as usize;
    put32(header, 16, 0);
    let crc = crc32(&header[..size]);
    put32(header, 16, crc);
}

// ランダムな GUID（バージョン 4）
fn guid() -> [u8; 16] {
    let mut guid = [0u8; 16];
    entropy::read(&mut guid);
    guid[7] = guid[7] & 0x0F | 0x40;
    guid[8] = guid[8] & 0x3F | 0x80;
    guid
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { crc >> 1 ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

// start から sectors セクタを FAT32 にする（ルートにボリュームラベルだけがある状態）
fn format(unit: u64, start: u64, sectors: u64, buffer: &mut [u8]) -> Option<()> {
    const RESERVED: u64 = 32; // ここから先の大きさと位置は、ブロック単位
    const FATS: u64 = 2;
    // クラスタの大きさは、Windows が選ぶものに合わせる
    let cluster: u64 = match sectors {
        ..=532_480 => 1,
        ..=16_777_216 => 8,
        ..=33_554_432 => 16,
        ..=67_108_864 => 32,
        _ => 64,
    };
    let cluster = cluster.div_ceil(unit);
    let (first_block, blocks) = (start / unit, sectors / unit);
    let fat_size = (blocks - RESERVED).div_ceil((256 * unit * cluster + FATS) / 2);
    let mut boot = [0u8; SECTOR];
    boot[..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
    boot[3..11].copy_from_slice(b"KINGY   ");
    boot[11..13].copy_from_slice(&(unit as u16 * SECTOR as u16).to_le_bytes());
    boot[13] = cluster as u8;
    boot[14..16].copy_from_slice(&(RESERVED as u16).to_le_bytes());
    boot[16] = FATS as u8;
    boot[21] = 0xF8; // 固定ディスク
    boot[24..26].copy_from_slice(&63u16.to_le_bytes());
    boot[26..28].copy_from_slice(&255u16.to_le_bytes());
    put32(&mut boot, 28, first_block.min(u32::MAX as u64) as u32);
    put32(&mut boot, 32, blocks as u32);
    put32(&mut boot, 36, fat_size as u32);
    put32(&mut boot, 44, 2); // ルートのクラスタ
    boot[48..50].copy_from_slice(&1u16.to_le_bytes()); // FSInfo
    boot[50..52].copy_from_slice(&6u16.to_le_bytes()); // 控えのブートセクタ
    boot[64] = 0x80;
    boot[66] = 0x29;
    entropy::read(&mut boot[67..71]); // ボリュームのシリアル番号
    boot[71..82].copy_from_slice(b"KINGY      ");
    boot[82..90].copy_from_slice(b"FAT32   ");
    boot[510..].copy_from_slice(&[0x55, 0xAA]);
    let mut info = [0u8; SECTOR];
    put32(&mut info, 0, 0x4161_5252);
    put32(&mut info, 484, 0x6141_7272);
    put32(&mut info, 488, u32::MAX); // 空きの数は分からない
    put32(&mut info, 492, u32::MAX);
    put32(&mut info, 508, 0xAA55_0000);

    // 予約領域・FAT・ルートのクラスタを 0 にしてから書く
    buffer.fill(0);
    let fat = first_block + RESERVED;
    let root = fat + FATS * fat_size;
    let end = (root + cluster) * unit;
    let run = (buffer.len() / SECTOR) as u64;
    let mut lba = start;
    while lba < end {
        let count = run.min(end - lba) as usize;
        disk::write_on(TARGET, lba, &buffer[..count * SECTOR])?;
        lba += count as u64;
    }
    for at in [0, 6] {
        write_block(unit, first_block + at, &boot)?;
        write_block(unit, first_block + at + 1, &info)?;
    }
    let mut first = [0u8; SECTOR];
    for (i, value) in [0x0FFF_FFF8u32, 0x0FFF_FFFF, 0x0FFF_FFFF].into_iter().enumerate() {
        put32(&mut first, i * 4, value); // 2 番（ルート）はつながりの終わり
    }
    for copy in 0..FATS {
        write_block(unit, fat + copy * fat_size, &first)?;
    }
    let mut label = [0u8; SECTOR];
    label[..11].copy_from_slice(b"KINGY      ");
    label[11] = 0x08; // ボリュームラベル
    write_block(unit, root, &label)
}

struct Path {
    bytes: [u8; 1024],
    len: usize,
}

// dir の中身を、同じ場所に写す。ディレクトリの読み書きと、ファイルの読み書きが混ざらないように、1 つずつ探し直す
fn copy_dir(from: &Fat32, to: &Fat32, dir: &Entry, path: &mut Path, buffer: &mut [u8], copied: &mut dyn FnMut(usize)) -> Option<()> {
    let base = path.len;
    let mut slot = 0;
    loop {
        let mut found = None;
        let mut fits = true;
        from.read_dir_from(dir, slot, |name, entry| {
            if name == b"." || name == b".." {
                return true;
            }
            found = Some(*entry);
            path.len = base;
            if base > 0 {
                path.bytes[path.len] = b'/';
                path.len += 1;
            }
            let end = path.len + name.len();
            fits = end <= path.bytes.len();
            if fits {
                path.bytes[path.len..end].copy_from_slice(name);
                path.len = end;
            }
            false
        })?;
        let Some(entry) = found else { return Some(()) };
        slot = entry.next_slot();
        if !fits {
            return None; // パスが長すぎる
        }
        let at = &path.bytes[..path.len];
        if entry.dir {
            to.create_dir(at)?;
            copy_dir(from, to, &entry, path, buffer, copied)?;
        } else {
            let mut offset = 0;
            loop {
                let n = from.read_at(&entry, offset, buffer)?;
                let at = &path.bytes[..path.len];
                if offset == 0 {
                    to.write_file(at, &buffer[..n])?;
                } else if n > 0 {
                    to.append_file(at, &buffer[..n])?;
                }
                offset += n;
                copied(n);
                if n < buffer.len() {
                    break;
                }
            }
        }
        path.len = base;
    }
}

// USB メモリの KERNEL_LBA〜 のカーネルを、ファイルにする
fn write_kernel(target: &Fat32, buffer: &mut [u8]) -> Option<()> {
    disk::read(KERNEL_LBA as u64, &mut buffer[..SECTOR])?;
    let size = u32_at(buffer, 4) as usize;
    if &buffer[..4] != b"KNGY" || size > KERNEL_LIMIT {
        return None;
    }
    let pages = size.div_ceil(memory::PAGE_SIZE);
    let kernel = memory::alloc_contiguous(pages)?;
    let bytes = unsafe { core::slice::from_raw_parts_mut(kernel as *mut u8, pages * memory::PAGE_SIZE) };
    let result = disk::read(KERNEL_LBA as u64, &mut bytes[..size.next_multiple_of(SECTOR)]).and_then(|()| target.write_file(KERNEL_FILE, &bytes[..size]));
    for page in 0..pages {
        memory::free(kernel + page * memory::PAGE_SIZE);
    }
    result
}
