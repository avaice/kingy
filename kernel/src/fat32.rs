// FAT32: ファイルシステム（ディスクのどこに何のファイルがあるかの決まり）
//
// パーティションの中身
//   予約領域 : 先頭にBPB（このファイルシステムの形）
//   FAT      : 「このクラスタの次はどのクラスタか」の表。ファイルはクラスタ（数セクタのまとまり）をつないで保存される
//   データ   : クラスタが並ぶ。ディレクトリも「32バイトのエントリが並んだファイル」
use crate::{disk, gpt, memory, rtc, usb_storage::SECTOR};

const END_OF_CHAIN: u32 = 0x0FFF_FFF8; // これ以上なら、つながりの終わり
const LAST: u32 = 0x0FFF_FFFF;         // つながりの終わりに書く値
const FREE: u32 = 0;                   // 空いているクラスタ
const ATTR_LONG_NAME: u8 = 0x0F;       // 長い名前の一部
const ATTR_VOLUME: u8 = 0x08;          // ボリュームラベル
const ATTR_DIRECTORY: u8 = 0x10;
const ATTR_ARCHIVE: u8 = 0x20;         // 普通のファイル
const DELETED: u8 = 0xE5;              // 消されたエントリの先頭
const SLOT: usize = 32;                // ディレクトリのエントリ1つの大きさ
const MAX_SLOTS: u32 = 65536;          // ディレクトリのエントリの数の上限（FAT の仕様で 2 MB まで）
const NAME_LEN: usize = 255;           // 名前の長さの上限（UTF-16）
const NAME_BYTES: usize = NAME_LEN * 3; // その UTF-8 での長さ
const LONG_NAME_OFFSETS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30]; // 長い名前のエントリの中で、文字（UTF-16）がある場所
const IO_PAGES: usize = 8;             // アプリのファイルを読み書きするときに、ディスクとやりとりする場所の大きさ

#[derive(Clone, Copy)]
pub struct Entry {
    cluster: u32,
    pub size: u32,
    pub dir: bool,
    parent: u32, // 入っているディレクトリの先頭クラスタ
    slot: u32,   // そのディレクトリの何番目のエントリか
    long_slots: u32, // 長い名前に、いくつのエントリを使っているか
}

impl Entry {
    pub const EMPTY: Entry = Entry { cluster: 0, size: 0, dir: false, parent: 0, slot: 0, long_slots: 0 };

    // 同じディレクトリで、このエントリの次の番号
    #[cfg(feature = "installer")]
    pub fn next_slot(&self) -> u32 {
        self.slot + 1
    }
}

// ファイルの名前（UTF-8）
struct Name {
    bytes: [u8; NAME_BYTES],
    len: usize,
}

impl Name {
    fn push(&mut self, c: char) {
        self.len += c.encode_utf8(&mut self.bytes[self.len..]).len();
    }

    fn get(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

#[derive(Clone, Copy)]
pub struct Fat32 {
    fat: u64,  // FAT の先頭セクタ
    fats: u64, // FAT がいくつ並んでいるか（同じ内容の控え）
    fat_size: u64,
    fs_info: u64, // 空きの数を覚えておくセクタ（0 ならない）
    data: u64,    // クラスタ2番の先頭セクタ（クラスタは2番から始まる）
    cluster_sectors: u64,
    clusters: u32, // クラスタの数
    root: Entry,
    io: usize, // IO_PAGES の大きさ。借りられなければ 0
    dev: usize, // どの USB メモリか（disk::read_on の番号）
}

// 最後に読んだ FAT のセクタ。書き換えたら flush でディスクに戻す
struct FatCache {
    lba: u64,
    sector: [u8; SECTOR],
    dirty: bool,
}

impl FatCache {
    const fn new() -> FatCache {
        FatCache { lba: u64::MAX, sector: [0; SECTOR], dirty: false }
    }
}

// 新しいエントリを置く場所と、添える 8.3 形式の名前
struct Place {
    start: u32,
    short: [u8; 11],
    case: u8,
    long_slots: u32,
}

// each_slot に渡す関数の返事
#[derive(PartialEq)]
enum Step {
    Next,
    Stop,
    Write,     // エントリを書き換えたので、ディスクに戻して次へ
    WriteStop, // 書き換えたので、ディスクに戻して終わる
}

// USB メモリごとの、覚えておくこと
#[derive(Clone, Copy)]
struct Volume {
    next_free: u32,             // 空いているクラスタを探し始める場所
    free_count_reset: bool,     // FSInfo の空きの数を「分からない」にしたか
    free_clusters: Option<u32>, // 空いているクラスタの数（数えるまで None）
    tail: Option<Tail>,         // 最後に書き足したファイルの終わり（クラスタを放すと忘れる）
    cursor: Option<Cursor>,     // 最後に途中から読んだところ（クラスタを放すと忘れる）
}

// 書き足したファイルの (先頭クラスタ, 大きさ) と、最後のクラスタ。続けて書き足すときに、つながりをたどらないため
#[derive(Clone, Copy)]
struct Tail {
    first: u32,
    size: u32,
    last: u32,
}

// 先頭クラスタが first のファイルの、index 番目のクラスタ。続きを読むときに、つながりを先頭からたどらないため
#[derive(Clone, Copy)]
struct Cursor {
    first: u32,
    index: u32,
    cluster: u32,
}

const FRESH: Volume = Volume { next_free: 2, free_count_reset: false, free_clusters: None, tail: None, cursor: None };
static mut VOLUMES: [Volume; disk::EXTERNALS + 2] = [FRESH; disk::EXTERNALS + 2]; // 最後はインストーラーの書き込み先

fn volume(dev: usize) -> &'static mut Volume {
    unsafe { &mut (*(&raw mut VOLUMES))[dev] }
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}
fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

// dev 番のディスクの FAT32 をつなぐ。起動したパーティションか、MBR・GPT のパーティションから探す
// （パーティションがなく、先頭から FAT32 のものも読む）
pub fn mount(dev: usize) -> Option<Fat32> {
    let mut sector = [0u8; SECTOR];
    disk::read_on(dev, 0, &mut sector)?;
    let entries = || (0..4).map(|i| 0x1BE + i * 16);
    let start = match disk::boot_partition() {
        Some((start, _)) if dev == 0 => start,
        _ if &sector[0x52..0x5A] == b"FAT32   " => 0,
        // GPT（MBR には、ディスク全体を覆う 0xEE の行だけがある）: FAT32 の最初のパーティション。
        // macOS で初期化すると先頭に EFI システムパーティションができるので、それはほかになければ使う
        _ if entries().any(|entry| sector[entry + 4] == 0xEE) => {
            let mut find = |esp: bool| {
                gpt::find(disk::unit(dev), |lba, buf| disk::read_on(dev, lba, buf), |p| {
                    let fat32 = (p.kind == gpt::ESP) == esp && disk::read_on(dev, p.start, &mut sector).is_some() && &sector[0x52..0x5A] == b"FAT32   ";
                    fat32.then_some(p.start)
                })
            };
            match find(false)? {
                Some(start) => start,
                None => find(true)??,
            }
        }
        _ => entries()
            .find(|&entry| matches!(sector[entry + 4], 0x0B | 0x0C)) // FAT32 の種類
            .map(|entry| u32_at(&sector, entry + 8) as u64)?,
    };
    mount_at(dev, start)
}

// dev 番のディスクの start から始まる FAT32 をつなぐ
pub fn mount_at(dev: usize, start: u64) -> Option<Fat32> {
    let mut sector = [0u8; SECTOR];
    disk::read_on(dev, start, &mut sector)?;
    let size = u16_at(&sector, 0x0B) as usize;
    if !matches!(size, SECTOR | 4096) || sector[510..512] != [0x55, 0xAA] {
        return None;
    }
    let unit = (size / SECTOR) as u64; // このあとの大きさと位置は、FAT32 のセクタ単位
    let cluster_sectors = sector[0x0D] as u64 * unit;
    let reserved = u16_at(&sector, 0x0E) as u64 * unit;
    let fats = sector[0x10] as u64;
    let total = u32_at(&sector, 0x20) as u64 * unit;
    let fat_size = u32_at(&sector, 0x24) as u64 * unit;
    let root = u32_at(&sector, 0x2C);
    let fs_info = match u16_at(&sector, 0x30) {
        0 | 0xFFFF => 0,
        at => start + at as u64 * unit,
    };
    if cluster_sectors == 0 || fat_size == 0 {
        return None;
    }

    let fat = start + reserved;
    let data = fat + fats * fat_size;
    *volume(dev) = FRESH;
    Some(Fat32 {
        fat,
        fats,
        fat_size,
        fs_info,
        data,
        cluster_sectors,
        clusters: (total.saturating_sub(data - start) / cluster_sectors.max(1)) as u32,
        root: Entry { cluster: root, dir: true, ..Entry::EMPTY },
        io: memory::alloc_contiguous(IO_PAGES).unwrap_or(0),
        dev,
    })
}

impl Fat32 {
    pub fn root(&self) -> Entry {
        self.root
    }

    // 数えてあれば、空いているクラスタの数を delta だけ変える
    fn add_free(&self, delta: i32) {
        let volume = volume(self.dev);
        volume.free_clusters = volume.free_clusters.map(|free| free.saturating_add_signed(delta));
    }

    pub fn dev(&self) -> usize {
        self.dev
    }

    // つなぐのをやめる（借りていた場所を返す）
    pub fn release(self) {
        for page in 0..IO_PAGES {
            if self.io != 0 {
                memory::free(self.io + page * memory::PAGE_SIZE);
            }
        }
    }

    // ボリュームラベル（ルートのラベルのエントリ）。なければ空
    pub fn label(&self, out: &mut [u8; 11]) -> usize {
        let mut len = 0;
        self.each_slot(self.root.cluster, |_, slot| {
            if slot[0] == 0 {
                return Step::Stop;
            }
            if slot[0] != DELETED && slot[11] & 0x3F == ATTR_VOLUME {
                out.copy_from_slice(&slot[..11]);
                len = out.iter().rposition(|&c| c != b' ').map_or(0, |i| i + 1);
                return Step::Stop;
            }
            Step::Next
        });
        len
    }

    fn cluster_lba(&self, cluster: u32) -> u64 {
        self.data + (cluster as u64 - 2) * self.cluster_sectors
    }

    fn cluster_bytes(&self) -> usize {
        self.cluster_sectors as usize * SECTOR
    }

    fn is_cluster(&self, cluster: u32) -> bool {
        (2..self.clusters + 2).contains(&cluster)
    }

    fn io_buffer(&self) -> Option<&'static mut [u8]> {
        (self.io != 0).then(|| unsafe { core::slice::from_raw_parts_mut(self.io as *mut u8, IO_PAGES * memory::PAGE_SIZE) })
    }

    // cluster の行がある FAT のセクタを cache に読んで、セクタの中の位置を返す
    fn load_fat(&self, cluster: u32, cache: &mut FatCache) -> Option<usize> {
        let offset = cluster as usize * 4;
        let lba = self.fat + (offset / SECTOR) as u64;
        if cache.lba != lba {
            self.flush(cache)?;
            cache.lba = u64::MAX; // 読めなかったときに、古い中身を使わないように
            disk::read_on(self.dev, lba, &mut cache.sector)?;
            cache.lba = lba;
        }
        Some(offset % SECTOR)
    }

    fn fat_entry(&self, cluster: u32, cache: &mut FatCache) -> Option<u32> {
        let at = self.load_fat(cluster, cache)?;
        Some(u32_at(&cache.sector, at) & 0x0FFF_FFFF) // 上位4bitは使わない
    }

    fn set_fat(&self, cluster: u32, value: u32, cache: &mut FatCache) -> Option<()> {
        let at = self.load_fat(cluster, cache)?;
        let value = u32_at(&cache.sector, at) & 0xF000_0000 | value; // 上位4bitはそのまま残す
        cache.sector[at..at + 4].copy_from_slice(&value.to_le_bytes());
        cache.dirty = true;
        Some(())
    }

    // 書き換えた FAT のセクタを、すべての FAT に書く
    fn flush(&self, cache: &mut FatCache) -> Option<()> {
        if cache.dirty {
            for i in 0..self.fats {
                disk::write_on(self.dev, cache.lba + i * self.fat_size, &cache.sector)?;
            }
            cache.dirty = false;
        }
        Some(())
    }

    // FAT を見て、次のクラスタを返す
    fn next_cluster(&self, cluster: u32, cache: &mut FatCache) -> Option<u32> {
        let next = self.fat_entry(cluster, cache)?;
        (next < END_OF_CHAIN && self.is_cluster(next)).then_some(next)
    }

    // ファイルを、ディスク上で続いているクラスタのまとまりごとに f に渡す（先頭のセクタ, セクタ数）
    // f が Some(false) を返したら終わる。None なら読めなかった
    fn each_run(&self, entry: &Entry, mut f: impl FnMut(u64, u64) -> Option<bool>) -> Option<()> {
        let mut cache = FatCache::new();
        let mut cluster = entry.cluster;
        while self.is_cluster(cluster) {
            let start = cluster;
            let mut count = 1;
            let next = loop {
                match self.next_cluster(cluster, &mut cache) {
                    Some(next) if next == cluster + 1 => {
                        cluster = next;
                        count += 1;
                    }
                    next => break next,
                }
            };
            if !f(self.cluster_lba(start), count * self.cluster_sectors)? {
                return Some(());
            }
            let Some(next) = next else { break };
            cluster = next;
        }
        Some(())
    }

    // ディレクトリのエントリ（32バイト）を、番号と一緒に先頭から順に f に渡す
    // 途中で止めたら Some(true)、最後まで見たら Some(false)
    // クラスタチェーンが循環していても終わるように、MAX_SLOTS 個までしか見ない
    fn each_slot(&self, dir: u32, f: impl FnMut(u32, &mut [u8]) -> Step) -> Option<bool> {
        self.each_slot_from(dir, 0, f)
    }

    // first 番目のエントリから始める（それより前のセクタは読まない）
    fn each_slot_from(&self, dir: u32, first: u32, mut f: impl FnMut(u32, &mut [u8]) -> Step) -> Option<bool> {
        let mut sector = [0u8; SECTOR];
        let mut index = 0;
        let mut stopped = false;
        self.each_run(&Entry { cluster: dir, ..Entry::EMPTY }, |lba, sectors| {
            for i in 0..sectors {
                if index >= MAX_SLOTS {
                    return Some(false);
                }
                const SLOTS: u32 = (SECTOR / SLOT) as u32;
                if index + SLOTS <= first {
                    index += SLOTS;
                    continue;
                }
                disk::read_on(self.dev, lba + i, &mut sector)?;
                let mut dirty = false;
                for slot in sector.chunks_mut(SLOT) {
                    if index < first {
                        index += 1;
                        continue;
                    }
                    let step = f(index, slot);
                    index += 1;
                    dirty |= matches!(step, Step::Write | Step::WriteStop);
                    stopped = matches!(step, Step::Stop | Step::WriteStop);
                    if stopped {
                        break;
                    }
                }
                if dirty {
                    disk::write_on(self.dev, lba + i, &sector)?;
                }
                if stopped {
                    return Some(false);
                }
            }
            Some(true)
        })?;
        Some(stopped)
    }

    // ディレクトリの中身を、名前とエントリで f に渡す。f が false を返したら終わる
    pub fn read_dir(&self, dir: &Entry, f: impl FnMut(&[u8], &Entry) -> bool) -> Option<()> {
        self.read_dir_from(dir, 0, f)
    }

    // read_dir を途中から続ける。first は、前に受け取ったエントリの next_slot
    pub fn read_dir_from(&self, dir: &Entry, first: u32, mut f: impl FnMut(&[u8], &Entry) -> bool) -> Option<()> {
        self.read_entries(dir, first, &mut f)
    }

    // read_dir の中身。呼ぶところごとに同じコードが作られないように、分けてある
    fn read_entries(&self, dir: &Entry, first: u32, f: &mut dyn FnMut(&[u8], &Entry) -> bool) -> Option<()> {
        let mut name = Name { bytes: [0; NAME_BYTES], len: 0 };
        let mut long_name = [0u16; NAME_LEN];
        let mut long_len = 0;
        let mut long_start = 0;
        let mut checksum = 0;
        self.each_slot_from(dir.cluster, first, |index, raw| {
            match raw[0] {
                0x00 => return Step::Stop, // ここから先は空
                DELETED => {
                    long_len = 0;
                    return Step::Next;
                }
                _ => {}
            }
            let attributes = raw[11];

            // 長い名前は、13文字ずつ後ろから順に、本体のエントリの前に置かれている
            if attributes == ATTR_LONG_NAME {
                let order = (raw[0] & 0x1F) as usize;
                if raw[0] & 0x40 != 0 {
                    long_len = NAME_LEN.min(order * 13); // 最後の部分（最初に出てくる）
                    long_start = index;
                    checksum = raw[13];
                }
                for (i, &at) in LONG_NAME_OFFSETS.iter().enumerate() {
                    let pos = (order.max(1) - 1) * 13 + i;
                    if pos >= NAME_LEN {
                        break;
                    }
                    let c = u16_at(raw, at);
                    if c == 0x0000 || c == 0xFFFF {
                        long_len = long_len.min(pos); // 名前の終わり
                    } else {
                        long_name[pos] = c;
                    }
                }
                return Step::Next;
            }
            if attributes & ATTR_VOLUME != 0 {
                long_len = 0;
                return Step::Next;
            }

            let mut entry = Entry {
                cluster: (u16_at(raw, 20) as u32) << 16 | u16_at(raw, 26) as u32,
                size: u32_at(raw, 28),
                dir: attributes & ATTR_DIRECTORY != 0,
                parent: dir.cluster,
                slot: index,
                ..Entry::EMPTY
            };
            name.len = 0;
            if long_len > 0 && short_name_checksum(&raw[0..11]) == checksum {
                for c in char::decode_utf16(long_name[..long_len].iter().copied()) {
                    name.push(c.unwrap_or('?'));
                }
                entry.long_slots = index - long_start;
            } else {
                set_short_name(&mut name, raw);
            }
            long_len = 0;
            if f(name.get(), &entry) { Step::Next } else { Step::Stop }
        })
        .map(|_| ())
    }

    // ディレクトリの中から名前で探す（大文字・小文字は区別しない）。読めなければ None、なければ Some(None)
    fn lookup(&self, dir: &Entry, name: &[u8]) -> Option<Option<Entry>> {
        let mut found = None;
        self.read_dir(dir, |found_name, entry| {
            if found_name.eq_ignore_ascii_case(name) {
                found = Some(*entry);
                return false;
            }
            true
        })?;
        Some(found)
    }

    pub fn find(&self, dir: &Entry, name: &[u8]) -> Option<Entry> {
        self.lookup(dir, name).flatten()
    }

    // "memo/a.txt" のような、ルートからの道すじで探す
    pub fn open(&self, path: &[u8]) -> Option<Entry> {
        let mut entry = self.root;
        for name in path.split(|&c| c == b'/').filter(|name| !name.is_empty() && *name != b".") {
            if !entry.dir {
                return None;
            }
            entry = self.find(&entry, name)?;
            if entry.dir && entry.cluster == 0 {
                entry = self.root; // ルートを指す ".."
            }
        }
        Some(entry)
    }

    // 道すじを、入っているディレクトリと名前に分ける
    fn split<'a>(&self, path: &'a [u8]) -> Option<(Entry, &'a [u8])> {
        let end = path.iter().rposition(|&c| c != b'/')? + 1;
        let path = &path[..end];
        let (dir, name) = match path.iter().rposition(|&c| c == b'/') {
            Some(at) => (&path[..at], &path[at + 1..]),
            None => (&path[..0], path),
        };
        let dir = self.open(dir).filter(|dir| dir.dir)?;
        valid_name(name).then_some((dir, name))
    }

    // path が、dir の中の name を指しているか（大文字と小文字は区別しない）
    pub fn points_to(&self, path: &[u8], dir: &Entry, name: &[u8]) -> bool {
        self.split(path).is_some_and(|(parent, n)| parent.cluster == dir.cluster && n.eq_ignore_ascii_case(name))
    }

    // path が dir の直下のファイルか
    pub fn is_in(&self, path: &[u8], dir: &Entry) -> bool {
        self.split(path).is_some_and(|(parent, _)| parent.cluster == dir.cluster)
    }

    // path が dir そのものか、dir の中を指しているか（まだないファイルでもよい）
    pub fn is_within(&self, path: &[u8], dir: &Entry) -> bool {
        let mut entry = self.root;
        for name in path.split(|&c| c == b'/').filter(|name| !name.is_empty() && *name != b".") {
            if !entry.dir {
                return false;
            }
            let Some(found) = self.find(&entry, name) else {
                return false;
            };
            entry = if found.dir && found.cluster == 0 { self.root } else { found };
            if entry.dir && entry.cluster == dir.cluster {
                return true;
            }
        }
        false
    }

    // 更新用のファイルと、起動に使うファイルは、実際に解決した親ディレクトリで保護する。
    pub fn allow_user_write(&self, path: &[u8]) -> Option<()> {
        use crate::remote_update::{APP_SIGNATURE, KERNEL_FILE, LOADER_FILE};
        let (dir, name) = self.split(path)?;
        if self.dev != 0 {
            return Some(()); // 外部の USB メモリには、守るファイルはない
        }
        for file in [APP_SIGNATURE, KERNEL_FILE, LOADER_FILE] {
            let split = file.iter().rposition(|&byte| byte == b'/')?;
            if name.eq_ignore_ascii_case(&file[split + 1..])
                && self.open(&file[..split]).is_some_and(|parent| parent.cluster == dir.cluster)
            {
                return None;
            }
        }
        Some(())
    }

    // ファイルを buf に読み込んで、大きさを返す
    pub fn read_file(&self, entry: &Entry, buf: &mut [u8]) -> Option<usize> {
        let size = entry.size as usize;
        if size > buf.len() {
            return None;
        }
        let mut done = 0;
        self.each_run(entry, |lba, sectors| {
            let len = (sectors as usize * SECTOR).min(size - done);
            let whole = len / SECTOR * SECTOR;
            disk::read_on(self.dev, lba, &mut buf[done..done + whole])?; // 続いている分は、まとめて buf に直接読む
            if whole < len {
                // ファイルの最後の、512 に満たないセクタ
                let mut sector = [0u8; SECTOR];
                disk::read_on(self.dev, lba + (whole / SECTOR) as u64, &mut sector)?;
                buf[done + whole..done + len].copy_from_slice(&sector[..len - whole]);
            }
            done += len;
            Some(done < size)
        })?;
        (done == size).then_some(size)
    }

    // ファイルの先頭から buf に入るだけ読んで、ファイルの大きさを返す
    // buf はディスクから直接は書けない場所（アプリのメモリ）でもよい
    pub fn read_into(&self, entry: &Entry, buf: &mut [u8]) -> Option<usize> {
        let mut done = 0;
        self.file_chunks(entry, buf.len(), |chunk| {
            buf[done..done + chunk.len()].copy_from_slice(chunk);
            done += chunk.len();
        })?;
        Some(entry.size as usize)
    }

    // ファイルの offset から buf に入るだけ読んで、読んだ長さを返す（前のセクタは読まない）
    pub fn read_at(&self, entry: &Entry, offset: usize, buf: &mut [u8]) -> Option<usize> {
        let size = entry.size as usize;
        if offset >= size {
            return Some(0);
        }
        let want = buf.len().min(size - offset);
        let io = self.io_buffer()?;
        let cluster_bytes = self.cluster_bytes();
        let mut cache = FatCache::new();
        let index = (offset / cluster_bytes) as u32;
        let near = volume(self.dev).cursor.filter(|cursor| cursor.first == entry.cluster && cursor.index <= index);
        let (skip, mut cluster) = near.map_or((index, entry.cluster), |cursor| (index - cursor.index, cursor.cluster));
        for _ in 0..skip {
            cluster = self.next_cluster(cluster, &mut cache)?;
        }
        if !self.is_cluster(cluster) {
            return None;
        }
        volume(self.dev).cursor = Some(Cursor { first: entry.cluster, index, cluster });

        let mut head = offset % cluster_bytes; // 最初のクラスタの中で読み飛ばす byte
        let mut done = 0;
        while done < want {
            // ディスク上で続いているクラスタは、まとめて読む
            let start = cluster;
            let limit = (head + want - done).div_ceil(cluster_bytes);
            let mut count = 1;
            let mut next = None;
            while count < limit {
                next = self.next_cluster(cluster, &mut cache);
                if next != Some(cluster + 1) {
                    break;
                }
                cluster += 1;
                count += 1;
            }
            let end = (count * cluster_bytes - head).min(want - done) + done;
            let mut lba = self.cluster_lba(start) + (head / SECTOR) as u64;
            head %= SECTOR;
            while done < end {
                let bytes = (head + end - done).next_multiple_of(SECTOR).min(io.len());
                disk::read_on(self.dev, lba, &mut io[..bytes])?;
                let n = (bytes - head).min(end - done);
                buf[done..done + n].copy_from_slice(&io[head..head + n]);
                done += n;
                lba += (bytes / SECTOR) as u64;
                head = 0;
            }
            if done < want {
                cluster = next?;
            }
        }
        Some(done)
    }

    pub fn file_chunks(&self, entry: &Entry, limit: usize, mut consume: impl FnMut(&[u8])) -> Option<()> {
        let io = self.io_buffer()?;
        let want = (entry.size as usize).min(limit);
        if want == 0 {
            return Some(()); // 大きさだけを知りたいときに、つながりをたどらない
        }
        let mut done = 0;
        self.each_run(entry, |mut lba, mut sectors| {
            while sectors > 0 && done < want {
                let count = sectors.min((io.len() / SECTOR) as u64).min((want - done).div_ceil(SECTOR) as u64);
                let bytes = count as usize * SECTOR;
                disk::read_on(self.dev, lba, &mut io[..bytes])?;
                let len = bytes.min(want - done);
                consume(&io[..len]);
                done += len;
                lba += count;
                sectors -= count;
            }
            Some(done < want)
        })?;
        (done == want).then_some(())
    }

    // path のファイルを data の中身にする。なければ作る
    pub fn write_file(&self, path: &[u8], data: &[u8]) -> Option<()> {
        self.replace_file(path, data, false, false, &mut |_| {})
    }

    // wrote には、書けたバイト数をそのつど渡す
    pub fn install_update(&self, path: &[u8], data: &[u8], wrote: &mut dyn FnMut(usize)) -> Option<()> {
        self.replace_file(path, data, true, false, wrote)
    }

    pub fn seed_file(&self, path: &[u8], data: &[u8], wrote: &mut dyn FnMut(usize)) -> Option<()> {
        self.replace_file(path, data, true, true, wrote)
    }

    // path のファイルの後ろに data を書き足す。ファイルはあること
    // 新しいクラスタに書いてから、つないで大きさを変える（途中で抜かれても、前の中身は残る）
    pub fn append_file(&self, path: &[u8], data: &[u8]) -> Option<()> {
        let (dir, name) = self.split(path)?;
        let entry = self.find(&dir, name).filter(|entry| !entry.dir)?;
        let size = entry.size as usize;
        let total = u32::try_from(size.checked_add(data.len())?).ok()?;
        if data.is_empty() {
            return Some(());
        }
        let cluster_bytes = self.cluster_bytes();
        let mut cache = FatCache::new();
        let last = if size == 0 { 0 } else { self.last_cluster(&entry, &mut cache)? };

        // 最後のクラスタの空き（大きさより後ろは、どのファイルも使っていない）
        let used = if size == 0 { 0 } else { size - (size - 1) / cluster_bytes * cluster_bytes };
        let room = if last == 0 { 0 } else { (cluster_bytes - used).min(data.len()) };
        if room > 0 {
            let io = self.io_buffer()?;
            let mut lba = self.cluster_lba(last) + (used / SECTOR) as u64;
            let mut head = used % SECTOR;
            let mut done = 0;
            while done < room {
                let sectors = (head + room - done).div_ceil(SECTOR).min(io.len() / SECTOR);
                let bytes = sectors * SECTOR;
                if head > 0 {
                    disk::read_on(self.dev, lba, &mut io[..SECTOR])?; // 前の中身があるセクタ
                }
                let n = (bytes - head).min(room - done);
                io[head..head + n].copy_from_slice(&data[done..done + n]);
                io[head + n..bytes].fill(0);
                disk::write_on(self.dev, lba, &io[..bytes])?;
                done += n;
                lba += sectors as u64;
                head = 0;
            }
        }

        let rest = &data[room..];
        let mut end = last;
        let mut first = entry.cluster;
        if !rest.is_empty() {
            let count = rest.len().div_ceil(cluster_bytes);
            let added = self.alloc_chain(count, &mut cache)?;
            if self.flush(&mut cache).and_then(|()| self.write_data(added, rest, &mut |_| {})).is_none() {
                self.free_chain(added, &mut cache).and_then(|()| self.flush(&mut cache));
                return None;
            }
            if last == 0 {
                first = added;
            } else {
                self.set_fat(last, added, &mut cache)?;
                self.flush(&mut cache)?;
            }
            end = added;
            while let Some(next) = self.next_cluster(end, &mut cache) {
                end = next;
            }
        }
        self.update_entry(&entry, first, total)?;
        volume(self.dev).tail = Some(Tail { first, size: total, last: end });
        Some(())
    }

    // ファイルの最後のクラスタ。つながりの長さが大きさと合わなければ None
    fn last_cluster(&self, entry: &Entry, cache: &mut FatCache) -> Option<u32> {
        let want = (entry.size as usize).div_ceil(self.cluster_bytes());
        if let Some(tail) = volume(self.dev).tail.filter(|tail| tail.first == entry.cluster && tail.size == entry.size) {
            return Some(tail.last);
        }
        let mut cluster = entry.cluster;
        let mut count = 1;
        if !self.is_cluster(cluster) {
            return None;
        }
        while let Some(next) = self.next_cluster(cluster, cache) {
            cluster = next;
            count += 1;
            if count > want {
                return None;
            }
        }
        (count == want).then_some(cluster)
    }

    fn replace_file(&self, path: &[u8], data: &[u8], durable: bool, seed: bool, wrote: &mut dyn FnMut(usize)) -> Option<()> {
        let (dir, name) = self.split(path)?;
        let size = u32::try_from(data.len()).ok()?;
        let old = self.lookup(&dir, name)?;
        if seed && old.is_some() {
            return Some(());
        }
        if old.is_some_and(|old| old.dir) {
            return None;
        }

        // エントリを置けないときに、確保したクラスタが残らないように、先に場所を探す
        let place = match old {
            Some(_) => None,
            None => Some(self.entry_place(&dir, name)?),
        };

        // 新しいクラスタに書いてから、エントリを付け替える（途中で抜かれても、古い中身は残る）
        let mut cache = FatCache::new();
        let first = self.alloc_chain(data.len().div_ceil(self.cluster_bytes()), &mut cache)?;
        let staged = self.flush(&mut cache).and_then(|()| self.write_data(first, data, wrote));
        if staged.and_then(|()| if durable { disk::sync_on(self.dev) } else { Some(()) }).is_none() {
            if durable {
                self.free_chain(first, &mut cache).and_then(|()| self.flush(&mut cache));
            }
            return None;
        }
        match (old, place) {
            (Some(old), _) => {
                self.update_entry(&old, first, size)?;
                if durable {
                    disk::sync_on(self.dev)?;
                }
                self.free_chain(old.cluster, &mut cache)?;
                self.flush(&mut cache)?;
            }
            (None, place) => self.add_entry(&dir, name, &place?, ATTR_ARCHIVE, first, size)?,
        }
        if durable { disk::sync_on(self.dev) } else { Some(()) }
    }

    // ファイルか、空のディレクトリを消す
    pub fn delete(&self, path: &[u8]) -> Option<()> {
        let (dir, name) = self.split(path)?;
        let entry = self.find(&dir, name)?;
        if entry.dir {
            let mut empty = true;
            self.read_dir(&entry, |name, _| {
                empty = matches!(name, b"." | b"..");
                empty
            })?;
            if !empty {
                return None;
            }
        }
        self.remove_entry(&entry)?;
        let mut cache = FatCache::new();
        self.free_chain(entry.cluster, &mut cache)?;
        self.flush(&mut cache)
    }

    // from のファイルを to に移す。to にファイルがあれば置き換える（途中で抜かれても、to の中身は前のものか新しいもの）
    pub fn rename(&self, from: &[u8], to: &[u8]) -> Option<()> {
        let (dir, name) = self.split(from)?;
        let entry = self.find(&dir, name).filter(|entry| !entry.dir)?;
        let (dir, name) = self.split(to)?;
        match self.lookup(&dir, name)? {
            Some(old) => {
                if old.dir || (old.parent, old.slot) == (entry.parent, entry.slot) {
                    return None;
                }
                self.update_entry(&old, entry.cluster, entry.size)?;
                self.remove_entry(&entry)?;
                let mut cache = FatCache::new();
                self.free_chain(old.cluster, &mut cache)?;
                self.flush(&mut cache)
            }
            None => {
                let place = self.entry_place(&dir, name)?;
                self.add_entry(&dir, name, &place, ATTR_ARCHIVE, entry.cluster, entry.size)?;
                self.remove_entry(&entry)
            }
        }
    }

    // エントリを、入っているディレクトリから消す。中身のクラスタは放さない
    fn remove_entry(&self, entry: &Entry) -> Option<()> {
        let first = entry.slot - entry.long_slots;
        self.each_slot(entry.parent, |index, slot| {
            if index < first {
                return Step::Next;
            }
            slot[0] = DELETED;
            if index == entry.slot { Step::WriteStop } else { Step::Write }
        })?
        .then_some(())
    }

    pub fn create_dir(&self, path: &[u8]) -> Option<()> {
        let (dir, name) = self.split(path)?;
        if self.lookup(&dir, name)?.is_some() {
            return None;
        }
        let place = self.entry_place(&dir, name)?;
        let mut cache = FatCache::new();
        let cluster = self.alloc_chain(1, &mut cache)?;
        self.flush(&mut cache)?;

        // 先頭に "." （自分）と ".." （親。ルートなら 0）を置く
        let mut dots = [0u8; 2 * SLOT];
        let parent = if dir.cluster == self.root.cluster { 0 } else { dir.cluster };
        for (slot, (name, cluster)) in dots.chunks_mut(SLOT).zip([(b".".as_slice(), cluster), (b"..".as_slice(), parent)]) {
            slot[..11].fill(b' ');
            slot[..name.len()].copy_from_slice(name);
            fill_entry(slot, ATTR_DIRECTORY, cluster, 0, true);
        }
        self.write_data(cluster, &dots, &mut |_| {})?;
        self.add_entry(&dir, name, &place, ATTR_DIRECTORY, cluster, 0)
    }

    // 空いているクラスタを1つ探して、つながりの終わりにする
    fn alloc_cluster(&self, cache: &mut FatCache) -> Option<u32> {
        self.reset_free_count()?;
        let start = volume(self.dev).next_free.clamp(2, self.clusters + 1);
        for cluster in (start..self.clusters + 2).chain(2..start) {
            if self.fat_entry(cluster, cache)? == FREE {
                self.set_fat(cluster, LAST, cache)?;
                self.add_free(-1);
                volume(self.dev).next_free = cluster + 1;
                return Some(cluster);
            }
        }
        None
    }

    // count 個のクラスタをつないで、先頭を返す（0 個なら 0）
    fn alloc_chain(&self, count: usize, cache: &mut FatCache) -> Option<u32> {
        let mut first = 0;
        let mut last = 0;
        for _ in 0..count {
            let Some(cluster) = self.alloc_cluster(cache) else {
                self.free_chain(first, cache);
                return None;
            };
            if last == 0 {
                first = cluster;
            } else {
                self.set_fat(last, cluster, cache)?;
            }
            last = cluster;
        }
        Some(first)
    }

    fn free_chain(&self, first: u32, cache: &mut FatCache) -> Option<()> {
        // 放したクラスタが、ほかのファイルに使われるかもしれない
        volume(self.dev).tail = None;
        volume(self.dev).cursor = None;
        self.reset_free_count()?;
        let mut cluster = first;
        while self.is_cluster(cluster) {
            let next = self.fat_entry(cluster, cache)?;
            self.set_fat(cluster, FREE, cache)?;
            self.add_free(1);
            cluster = next;
        }
        Some(())
    }

    // (使用中, 全体) のセクタ数。空きは最初の1回だけ FAT を全部読んで数え、後は増減を足し引きする
    pub fn usage(&self) -> Option<(u64, u64)> {
        let free = match volume(self.dev).free_clusters {
            Some(free) => free,
            None => {
                let free = self.count_free()?;
                volume(self.dev).free_clusters = Some(free);
                free
            }
        };
        let total = self.clusters as u64 * self.cluster_sectors;
        Some((total - free as u64 * self.cluster_sectors, total))
    }

    fn count_free(&self) -> Option<u32> {
        let io = self.io_buffer()?;
        let end = self.clusters as usize + 2; // FAT の行の数
        let mut free = 0;
        for first in (0..end).step_by(io.len() / 4) {
            let rows = (end - first).min(io.len() / 4);
            let buf = &mut io[..(rows * 4).next_multiple_of(SECTOR)];
            disk::read_on(self.dev, self.fat + (first * 4 / SECTOR) as u64, buf)?;
            let skip = 2usize.saturating_sub(first); // 0番と1番はクラスタではない
            free += buf[..rows * 4].chunks_exact(4).skip(skip).filter(|row| u32_at(row, 0) & 0x0FFF_FFFF == FREE).count() as u32;
        }
        Some(free)
    }

    // FSInfo の空きの数を数え直さないといけないので、「分からない」にしておく
    fn reset_free_count(&self) -> Option<()> {
        if volume(self.dev).free_count_reset || self.fs_info == 0 {
            return Some(());
        }
        let mut sector = [0u8; SECTOR];
        disk::read_on(self.dev, self.fs_info, &mut sector)?;
        if u32_at(&sector, 0) == 0x4161_5252 {
            sector[488..492].copy_from_slice(&u32::MAX.to_le_bytes());
            disk::write_on(self.dev, self.fs_info, &sector)?;
        }
        volume(self.dev).free_count_reset = true;
        Some(())
    }

    // first からつながるクラスタに data を書く。最後のクラスタの残りは 0 で埋める（FAT は flush しておくこと）
    fn write_data(&self, first: u32, data: &[u8], wrote: &mut dyn FnMut(usize)) -> Option<()> {
        let io = self.io_buffer()?;
        let mut done = 0;
        self.each_run(&Entry { cluster: first, ..Entry::EMPTY }, |mut lba, mut sectors| {
            while sectors > 0 {
                let count = sectors.min((io.len() / SECTOR) as u64);
                let bytes = count as usize * SECTOR;
                let chunk = &data[done.min(data.len())..(done + bytes).min(data.len())];
                io[..chunk.len()].copy_from_slice(chunk);
                io[chunk.len()..bytes].fill(0);
                disk::write_on(self.dev, lba, &io[..bytes])?;
                wrote(chunk.len());
                done += bytes;
                lba += count;
                sectors -= count;
            }
            Some(true)
        })
    }

    // ファイルの中身を付け替えたことを、エントリに書く
    fn update_entry(&self, entry: &Entry, cluster: u32, size: u32) -> Option<()> {
        let attributes = if entry.dir { ATTR_DIRECTORY } else { ATTR_ARCHIVE };
        self.each_slot(entry.parent, |index, slot| {
            if index != entry.slot {
                return Step::Next;
            }
            fill_entry(slot, slot[11] | attributes, cluster, size, false);
            Step::WriteStop
        })?
        .then_some(())
    }

    // dir に name のエントリを置く場所を探す。8.3形式で書けない名前なら、長い名前のエントリも置けるだけ空ける
    fn entry_place(&self, dir: &Entry, name: &[u8]) -> Option<Place> {
        let long_len = core::str::from_utf8(name).ok()?.encode_utf16().count();
        let (short, case, long_slots) = match short_name(name) {
            Some((short, case)) => (short, case, 0),
            None => {
                let mut found = None;
                for n in 1..100_000 {
                    let alias = alias(name, n);
                    if !self.short_taken(dir.cluster, &alias)? {
                        found = Some(alias);
                        break;
                    }
                }
                (found?, 0, long_len.div_ceil(13) as u32)
            }
        };
        if long_slots == 0 && self.short_taken(dir.cluster, &short)? {
            return None; // 別のファイルの長い名前に添えた 8.3 形式の名前と同じ
        }
        Some(Place { start: self.free_slots(dir, long_slots + 1)?, short, case, long_slots })
    }

    // entry_place で探した場所に、name のエントリを作る
    fn add_entry(&self, dir: &Entry, name: &[u8], place: &Place, attributes: u8, cluster: u32, size: u32) -> Option<()> {
        // 長い名前は UTF-16 で書く
        let mut long_name = [0u16; NAME_LEN];
        let mut long_len = 0usize;
        for (slot, c) in long_name.iter_mut().zip(core::str::from_utf8(name).ok()?.encode_utf16()) {
            *slot = c;
            long_len += 1;
        }

        let &Place { start, short, case, long_slots } = place;
        let checksum = short_name_checksum(&short);
        self.each_slot(dir.cluster, |index, slot| {
            if index < start {
                return Step::Next;
            }
            slot.fill(0);
            let k = index - start;
            if k < long_slots {
                let order = (long_slots - k) as usize; // 名前の後ろの部分から並べる
                slot[0] = order as u8 | if k == 0 { 0x40 } else { 0 };
                slot[11] = ATTR_LONG_NAME;
                slot[13] = checksum;
                for (i, &at) in LONG_NAME_OFFSETS.iter().enumerate() {
                    let pos = (order - 1) * 13 + i;
                    let c = match pos.cmp(&long_len) {
                        core::cmp::Ordering::Less => long_name[pos],
                        core::cmp::Ordering::Equal => 0x0000, // 名前の終わり
                        core::cmp::Ordering::Greater => 0xFFFF,
                    };
                    slot[at..at + 2].copy_from_slice(&c.to_le_bytes());
                }
                return Step::Write;
            }
            slot[..11].copy_from_slice(&short);
            slot[12] = case;
            fill_entry(slot, attributes, cluster, size, true);
            Step::WriteStop
        })?
        .then_some(())
    }

    // 8.3形式の名前が、dir の中ですでに使われているか
    fn short_taken(&self, dir: u32, short: &[u8; 11]) -> Option<bool> {
        let mut taken = false;
        self.each_slot(dir, |_, slot| match slot[0] {
            0x00 => Step::Stop,
            _ if slot[11] != ATTR_LONG_NAME && slot[..11] == short[..] => {
                taken = true;
                Step::Stop
            }
            _ => Step::Next,
        })?;
        Some(taken)
    }

    // 空いているエントリが count 個続く場所の番号。足りなければディレクトリを伸ばす
    fn free_slots(&self, dir: &Entry, count: u32) -> Option<u32> {
        loop {
            let mut start = 0;
            let mut run = 0;
            let mut seen = 0;
            let found = self.each_slot(dir.cluster, |index, slot| {
                seen = index + 1;
                if slot[0] == 0x00 || slot[0] == DELETED {
                    if run == 0 {
                        start = index;
                    }
                    run += 1;
                    if run == count {
                        return Step::Stop;
                    }
                } else {
                    run = 0;
                }
                Step::Next
            })?;
            if found {
                return Some(start);
            }
            if seen >= MAX_SLOTS {
                return None;
            }
            self.extend(dir.cluster)?;
        }
    }

    // ディレクトリの最後に、0 で埋めたクラスタをつなぐ
    fn extend(&self, first: u32) -> Option<()> {
        let mut cache = FatCache::new();
        let mut last = first;
        loop {
            let next = self.fat_entry(last, &mut cache)?;
            if next >= END_OF_CHAIN || !self.is_cluster(next) {
                break;
            }
            last = next;
        }
        let cluster = self.alloc_cluster(&mut cache)?;
        self.flush(&mut cache)?;
        self.write_data(cluster, &[], &mut |_| {})?;
        self.set_fat(last, cluster, &mut cache)?;
        self.flush(&mut cache)
    }
}

// エントリに、属性・先頭クラスタ・大きさ・今の日時を書く（created なら作った日時も）
fn fill_entry(slot: &mut [u8], attributes: u8, cluster: u32, size: u32, created: bool) {
    let (date, time) = fat_time(rtc::now());
    slot[11] = attributes;
    slot[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
    slot[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
    slot[28..32].copy_from_slice(&size.to_le_bytes());
    if created {
        slot[14..16].copy_from_slice(&time.to_le_bytes());
        slot[16..18].copy_from_slice(&date.to_le_bytes());
    }
    slot[18..20].copy_from_slice(&date.to_le_bytes()); // 最後に使った日
    slot[22..24].copy_from_slice(&time.to_le_bytes());
    slot[24..26].copy_from_slice(&date.to_le_bytes());
}

// 名前を書いてあるエントリを、ボリュームラベルにする
pub fn fill_label(slot: &mut [u8]) {
    fill_entry(slot, ATTR_VOLUME, 0, 0, true);
}

// UNIX 時間を FAT の (日付, 時刻) にする
fn fat_time(unix: u64) -> (u16, u16) {
    let (year, month, day) = civil_from_days(unix / 86400);
    let seconds = unix % 86400;
    let date = (year.saturating_sub(1980).min(127) << 9 | month << 5 | day) as u16;
    let time = (seconds / 3600 << 11 | seconds / 60 % 60 << 5 | seconds % 60 / 2) as u16;
    (date, time)
}

// 1970年1月1日からの日数を、年月日にする（rtc の days_from_civil の逆）
pub(crate) fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;                                  // 400年周期の何日目か
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // 400年周期の何年目か
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);           // 3月1日から何日目か
    let mp = (5 * doy + 2) / 153;                                // 3月を0とした月
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (era * 400 + yoe + (month <= 2) as u64, month, day)
}

// アプリが付けられる名前か（UTF-16 で NAME_LEN 文字まで）
pub(crate) fn valid_name(name: &[u8]) -> bool {
    core::str::from_utf8(name).is_ok_and(|name| (1..=NAME_LEN).contains(&name.chars().map(char::len_utf16).sum()))
        && name.iter().all(|&c| !c.is_ascii() || (c.is_ascii_graphic() || c == b' ') && !b"\"*/:<>?\\|".contains(&c))
        && name[0] != b' '
        && !name.ends_with(b" ")
        && !name.ends_with(b".")
}

fn split_ext(name: &[u8]) -> (&[u8], &[u8]) {
    match name.iter().rposition(|&c| c == b'.') {
        Some(at) if at > 0 => (&name[..at], &name[at + 1..]),
        _ => (name, &[]),
    }
}

fn short_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"!#$%&'()-@^_`{}~".contains(&c)
}

// 8.3形式で書ける名前なら、その形（"HELLO   TXT"）と、小文字で表示する印を返す
fn short_name(name: &[u8]) -> Option<([u8; 11], u8)> {
    let (base, ext) = split_ext(name);
    if base.len() > 8 || ext.len() > 3 || base.len() + ext.len() + !ext.is_empty() as usize != name.len() {
        return None;
    }
    let mut short = [b' '; 11];
    let mut case = 0;
    for (part, at, lower_flag) in [(base, 0, 0x08), (ext, 8, 0x10)] {
        let lower = part.iter().any(u8::is_ascii_lowercase);
        if lower && part.iter().any(u8::is_ascii_uppercase) || !part.iter().all(|&c| short_char(c)) {
            return None;
        }
        if lower {
            case |= lower_flag;
        }
        for (i, &c) in part.iter().enumerate() {
            short[at + i] = c.to_ascii_uppercase();
        }
    }
    Some((short, case))
}

// 長い名前に添える8.3形式の名前（"LONGNA~1TXT"）。n は他と重ならないように変える番号
fn alias(name: &[u8], n: u32) -> [u8; 11] {
    let mut digits = [0u8; 10];
    let mut digits_len = 0;
    let mut rest = n;
    while rest > 0 || digits_len == 0 {
        digits[digits_len] = b'0' + (rest % 10) as u8;
        digits_len += 1;
        rest /= 10;
    }

    let (base, ext) = split_ext(name);
    let mut short = [b' '; 11];
    let mut len = 0;
    for c in base.iter().map(u8::to_ascii_uppercase).filter(|&c| short_char(c)).take(7 - digits_len) {
        short[len] = c;
        len += 1;
    }
    if len == 0 {
        short[0] = b'_';
        len = 1;
    }
    short[len] = b'~';
    for i in 0..digits_len {
        short[len + 1 + i] = digits[digits_len - 1 - i];
    }
    for (i, c) in ext.iter().map(u8::to_ascii_uppercase).filter(|&c| short_char(c)).take(3).enumerate() {
        short[8 + i] = c;
    }
    short
}

// 8.3形式の名前（"HELLO   BIN"）を "HELLO.BIN" にする
fn set_short_name(name: &mut Name, raw: &[u8]) {
    let lower_base = raw[12] & 0x08 != 0; // Windows などが付ける「小文字で表示してね」の印
    let lower_ext = raw[12] & 0x10 != 0;
    let mut push = |c: u8, lower: bool| {
        let c = if c.is_ascii() { c } else { b'?' }; // 8.3形式の名前の ASCII でない字は、UTF-8 ではない
        name.push(char::from(if lower { c.to_ascii_lowercase() } else { c }));
    };
    for &c in raw[0..8].iter().filter(|&&c| c != b' ') {
        push(c, lower_base);
    }
    if raw[8] != b' ' {
        push(b'.', false);
        for &c in raw[8..11].iter().filter(|&&c| c != b' ') {
            push(c, lower_ext);
        }
    }
}

// 長い名前が、どの8.3形式の名前のものかを確かめるための値
fn short_name_checksum(name: &[u8]) -> u8 {
    name.iter().fold(0u8, |sum, &c| (sum >> 1 | sum << 7).wrapping_add(c))
}
