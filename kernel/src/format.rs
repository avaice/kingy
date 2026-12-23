// 外部の USB メモリを初期化する。MBR にパーティションを1つ作り、空の FAT32 にする
use crate::{disk, drives, entropy, fat32, language, log, memory, process, syscall, update::progress, usb_storage::SECTOR};

const START: u64 = 2048;       // パーティションの先頭。FAT とデータの先頭もこの倍数にそろえる（1MB。フラッシュメモリの区切りをまたがないように）
const GPT_BACKUP: u64 = 33;    // ディスクの最後にある、GPT の控えのセクタ数
const RESERVED: u64 = 32;      // 予約領域の最小
const FS_INFO: u64 = 1;
const BACKUP: u64 = 6;         // ブートセクタと FSInfo の控え
const MIN_CLUSTERS: u64 = 65525; // これより少ないと FAT32 ではない
const FAT32_LBA: u8 = 0x0C;    // パーティションの種類
const BUFFER_PAGES: usize = 16;
const LABEL: usize = 11;
const NOT_BOOTABLE: [u8; 5] = [0xCD, 0x18, 0xF4, 0xEB, 0xFD]; // 起動されたら、次の機器に回す（int 0x18、hlt の繰り返し）

// 失敗の理由（FORMAT_DRIVE の戻り値）
pub const TOO_SMALL: u64 = 1;
pub const DENIED: u64 = 2;
pub const FAILED: u64 = 3;
pub const AMBIGUOUS: u64 = 4;
pub const TOO_LARGE: u64 = 5;

struct Layout {
    total: u64, // パーティションのセクタ数
    cluster: u64, // クラスタのセクタ数
    reserved: u64,
    fat: u64, // FAT 1つのセクタ数
    clusters: u64,
}

impl Layout {
    fn new(sectors: u64) -> Option<Layout> {
        let total = sectors.checked_sub(START)? / START * START;
        let cluster = match total * SECTOR as u64 >> 20 {
            0..=260 => 1,
            261..=8192 => 8,
            8193..=16384 => 16,
            16385..=32768 => 32,
            _ => 64,
        };
        let fat = ((total / cluster + 2) * 4).div_ceil(SECTOR as u64);
        let reserved = (RESERVED + 2 * fat).next_multiple_of(START) - 2 * fat;
        let clusters = total.checked_sub(reserved + 2 * fat)? / cluster;
        (clusters >= MIN_CLUSTERS).then_some(Layout { total, cluster, reserved, fat, clusters })
    }

    // 先頭から空にするセクタ数（ルートディレクトリの最初のクラスタまで）
    fn head(&self) -> u64 {
        START + self.reserved + 2 * self.fat + self.cluster
    }
}

// dev 番の USB メモリを、ユーザーが許したら初期化する。label は英数字・空白・_・- で 11 文字まで（割り込みを止めた状態で呼ぶ）
pub fn format(dev: usize, label: &[u8]) -> Option<u64> {
    let label = volume_label(label)?;
    let found = disk::locked(|| Some((disk::is_boot(dev)?, disk::present(dev)?, drives::info(dev)?)));
    let (boot, generation, info) = found?;
    let sectors = info.sectors;
    if boot {
        report(dev, b" refused: boot drive");
        return None;
    }
    // MBR で表せるのは 2TB まで
    if sectors > u32::MAX as u64 {
        return Some(TOO_LARGE);
    }
    // 名前と大きさが同じに見えるものがあると、どちらを消すのか確認できない
    let question = question(&info);
    if disk::locked(|| drives::all().any(|(other, info)| other != dev && self::question(&info).as_bytes() == question.as_bytes())) {
        return Some(AMBIGUOUS);
    }
    let Some(layout) = Layout::new(sectors) else { return Some(TOO_SMALL) };
    progress::start((layout.head() as usize + GPT_BACKUP as usize) * SECTOR);
    if !process::confirm_and_hold(question.as_bytes()) {
        report(dev, b" cancelled");
        return Some(DENIED);
    }
    let done = disk::locked(|| {
        // 確認の間に差し替えられていたら、別の USB メモリなので消さない
        disk::scan();
        if disk::present(dev) != Some(generation) || disk::is_boot(dev) != Some(false) {
            return None;
        }
        drives::forget(dev);
        let addr = memory::alloc_contiguous(BUFFER_PAGES)?;
        let buffer = unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, BUFFER_PAGES * memory::PAGE_SIZE) };
        let written = write(dev, sectors, &layout, &label, buffer);
        for page in 0..BUFFER_PAGES {
            memory::free(addr + page * memory::PAGE_SIZE);
        }
        written?;
        drives::mounts(dev).then_some(())
    });
    process::release_screen();
    syscall::changed(); // 確認を待つ間に、前の中身を読んだアプリがあるかもしれない
    report(dev, if done.is_some() { b" ok" } else { b" failed" });
    Some(if done.is_some() { 0 } else { FAILED })
}

fn report(dev: usize, result: &[u8]) {
    log::line(&[log::Part::Text(b"format: usb"), log::Part::Text(&[b'0' + dev as u8]), log::Part::Text(result)]);
}

// 大文字にして、後ろを空白で埋める
fn volume_label(label: &[u8]) -> Option<[u8; LABEL]> {
    let valid = label.iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, b' ' | b'_' | b'-'));
    if label.len() > LABEL || !valid || label.first() == Some(&b' ') {
        return None;
    }
    let mut out = [b' '; LABEL];
    out[..label.len()].copy_from_slice(label);
    out.make_ascii_uppercase();
    Some(out)
}

struct Question {
    text: [u8; 160],
    len: usize,
}

impl Question {
    fn push(&mut self, bytes: &[u8]) {
        self.text[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
    }

    fn as_bytes(&self) -> &[u8] {
        &self.text[..self.len]
    }
}

// 名前と大きさを見せて、消してよいか聞く文
fn question(info: &drives::Info) -> Question {
    let mut text = Question { text: [0; 160], len: 0 };
    text.push(language::text(b"Erase data on ", b""));
    if info.name().is_empty() {
        text.push(language::text(b"the USB drive", "USB メモリ".as_bytes()));
    } else {
        text.push(language::text(b"\"", "「".as_bytes()));
        text.push(info.name());
        text.push(language::text(b"\"", "」".as_bytes()));
    }
    let mb = info.sectors.div_ceil((1 << 20) / SECTOR as u64);
    let (size, unit) = if mb < 1024 { (mb, b" MB") } else { ((mb + 512) / 1024, b" GB") };
    text.push(b" (");
    text.push(syscall::decimal(size, &mut [0; 20]));
    text.push(unit);
    text.push(language::text(b")?", ") を消去しますか？".as_bytes()));
    text
}

fn write(dev: usize, sectors: u64, layout: &Layout, label: &[u8; LABEL], buffer: &mut [u8]) -> Option<()> {
    // 前のパーティションの表から消し、新しい表は最後に書く（途中で抜かれたら、未初期化に見える）
    buffer.fill(0);
    clear(dev, 0, layout.head(), buffer)?;
    clear(dev, sectors - GPT_BACKUP, GPT_BACKUP, buffer)?;

    let mut id = [0u8; 8];
    entropy::read(&mut id);
    let sector = &mut buffer[..SECTOR];

    // FAT。0番と1番は決まった値、2番はルートディレクトリ
    sector[..12].copy_from_slice(&[0xF8, 0xFF, 0xFF, 0x0F, 0xFF, 0xFF, 0xFF, 0x0F, 0xFF, 0xFF, 0xFF, 0x0F]);
    let fat = START + layout.reserved;
    disk::write_on(dev, fat, sector)?;
    disk::write_on(dev, fat + layout.fat, sector)?;

    // ルートディレクトリに置く、ボリュームラベル
    if label[0] != b' ' {
        sector.fill(0);
        sector[..LABEL].copy_from_slice(label);
        fat32::fill_label(&mut sector[..32]);
        disk::write_on(dev, fat + 2 * layout.fat, sector)?;
    }

    // FSInfo（空きの数と、空きを探し始める場所）
    sector.fill(0);
    sector[..4].copy_from_slice(b"RRaA");
    sector[484..488].copy_from_slice(b"rrAa");
    sector[488..492].copy_from_slice(&(layout.clusters as u32 - 1).to_le_bytes());
    sector[492..496].copy_from_slice(&3u32.to_le_bytes());
    sector[510..].copy_from_slice(&[0x55, 0xAA]);
    disk::write_on(dev, START + FS_INFO, sector)?;
    disk::write_on(dev, START + BACKUP + FS_INFO, sector)?;

    // ブートセクタ（BPB）
    sector.fill(0);
    sector[..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
    sector[3..11].copy_from_slice(b"MSWIN4.1"); // これ以外だと読まない機器がある
    sector[11..13].copy_from_slice(&(SECTOR as u16).to_le_bytes());
    sector[13] = layout.cluster as u8;
    sector[14..16].copy_from_slice(&(layout.reserved as u16).to_le_bytes());
    sector[16] = 2; // FAT の数
    sector[21] = 0xF8; // 固定ディスク
    sector[24..26].copy_from_slice(&63u16.to_le_bytes());
    sector[26..28].copy_from_slice(&255u16.to_le_bytes());
    sector[28..32].copy_from_slice(&(START as u32).to_le_bytes());
    sector[32..36].copy_from_slice(&(layout.total as u32).to_le_bytes());
    sector[36..40].copy_from_slice(&(layout.fat as u32).to_le_bytes());
    sector[44..48].copy_from_slice(&2u32.to_le_bytes()); // ルートディレクトリのクラスタ
    sector[48..50].copy_from_slice(&(FS_INFO as u16).to_le_bytes());
    sector[50..52].copy_from_slice(&(BACKUP as u16).to_le_bytes());
    sector[64] = 0x80;
    sector[66] = 0x29;
    sector[67..71].copy_from_slice(&id[..4]);
    sector[71..82].copy_from_slice(if label[0] == b' ' { b"NO NAME    " } else { label });
    sector[82..90].copy_from_slice(b"FAT32   ");
    sector[90..95].copy_from_slice(&NOT_BOOTABLE);
    sector[510..].copy_from_slice(&[0x55, 0xAA]);
    disk::write_on(dev, START, sector)?;
    disk::write_on(dev, START + BACKUP, sector)?;
    disk::sync_on(dev)?;

    // MBR
    sector.fill(0);
    sector[..5].copy_from_slice(&NOT_BOOTABLE);
    sector[440..444].copy_from_slice(&id[4..]);
    let partition = &mut sector[446..462];
    partition[1..4].copy_from_slice(&[0xFE, 0xFF, 0xFF]); // CHS では表さない
    partition[4] = FAT32_LBA;
    partition[5..8].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    partition[8..12].copy_from_slice(&(START as u32).to_le_bytes());
    partition[12..].copy_from_slice(&(layout.total as u32).to_le_bytes());
    sector[510..].copy_from_slice(&[0x55, 0xAA]);
    disk::write_on(dev, 0, sector)?;
    disk::sync_on(dev)
}

// zeros は 0 で埋まっていること
fn clear(dev: usize, start: u64, count: u64, zeros: &[u8]) -> Option<()> {
    let mut done = 0;
    while done < count {
        let sectors = (count - done).min((zeros.len() / SECTOR) as u64);
        let bytes = sectors as usize * SECTOR;
        disk::write_on(dev, start + done, &zeros[..bytes])?;
        progress::add(bytes);
        done += sectors;
    }
    Some(())
}
