// AHCI: SATA のディスク（内蔵 SSD など）を読み書きする
//
// ポートごとに「コマンドリスト」（32 個の枠）をメモリに置き、枠に ATA のコマンドを書いて CI レジスタで知らせる
// データの場所は PRDT（番地と長さの一覧）で渡し、ディスクが直接読み書きする（DMA）
use crate::{log, memory, paging, pci::Pci, timer, usb::{read32, wait_until, write32}};
use core::sync::atomic::{fence, Ordering};

pub const PCI_CLASS: u32 = 0x010601; // 大容量記憶・SATA・AHCI

const SECTOR: usize = 512;

// HBA 全体のレジスタ
const CAP: usize = 0x00;
const GHC: usize = 0x04;
const PI: usize = 0x0C; // 使えるポート
const CAP2: usize = 0x24;
const BOHC: usize = 0x28; // BIOS からの引き継ぎ

const CAP_S64A: u32 = 1 << 31; // 4GiB より上の番地を扱える
const GHC_AE: u32 = 1 << 31;
const GHC_IE: u32 = 1 << 1;
const CAP2_BOH: u32 = 1 << 0;
const CAP2_SDS: u32 = 1 << 3; // DevSleep がある
const BOHC_BOS: u32 = 1 << 0;
const BOHC_OOS: u32 = 1 << 1;

// ポートのレジスタ（ポート1つにつき 0x80 バイト）
const PORTS: usize = 0x100;
const CLB: usize = 0x00; // コマンドリストの場所
const FB: usize = 0x08; // ディスクからの返事（FIS）を受け取る場所
const IS: usize = 0x10;
const IE: usize = 0x14;
const CMD: usize = 0x18;
const TFD: usize = 0x20; // ディスクの状態
const SIG: usize = 0x24; // つながっている機器の種類
const SSTS: usize = 0x28;
const SCTL: usize = 0x2C;
const DEVSLP: usize = 0x44;
const SERR: usize = 0x30;
const CI: usize = 0x38;

const CMD_ST: u32 = 1 << 0;
const CMD_SUD: u32 = 1 << 1;
const CMD_POD: u32 = 1 << 2;
const CMD_FRE: u32 = 1 << 4;
const CMD_FR: u32 = 1 << 14;
const CMD_CR: u32 = 1 << 15;
const CMD_ALPE: u32 = 1 << 26; // 使っていないとき、つながりを省電力の状態にする
const CMD_ASP: u32 = 1 << 27;
const IS_TFES: u32 = 1 << 30; // コマンドが失敗した
const TFD_ERR: u32 = 1 << 0;
const TFD_DRQ: u32 = 1 << 3;
const TFD_BSY: u32 = 1 << 7;
const DET_PRESENT: u32 = 3; // 機器があり、通信できている
const SIG_ATA: u32 = 0x0000_0101; // ディスク（CD などは別の値）

// ATA のコマンド
const IDENTIFY: u8 = 0xEC;
const READ_DMA_EXT: u8 = 0x25;
const WRITE_DMA_EXT: u8 = 0x35;
const FLUSH_CACHE_EXT: u8 = 0xEA;

// 1 ページの中の置き場所。枠は 0 番だけを使う
const LIST: usize = 0x000; // コマンドリスト（32 バイト × 32）
const RECEIVED: usize = 0x400; // 受け取った FIS（256 バイト）
const TABLE: usize = 0x800; // コマンドテーブル（コマンド 64 バイト + PRDT）
const PRDT: usize = TABLE + 0x80;
const IDENTITY: usize = 0xC00; // IDENTIFY の返事（512 バイト）。data は再試行のときに書く中身が入っているので使わない

const COMMAND_TIMEOUT: u64 = 10_000; // コマンドが終わるまで待つ時間（ミリ秒）。止まっていた HDD は回り始めるのに数秒かかる
const FLUSH_TIMEOUT: u64 = 30_000; // 書き込みがたまっていると長くかかる

const MAX_SECTORS: usize = 8192; // 1 回で読み書きする上限（PRDT 1 行で渡せる 4MiB）

pub struct Ahci {
    port: usize, // ポートのレジスタの番地
    page: usize, // コマンドリスト・FIS・コマンドテーブル
    data: usize, // DMA に直接渡せないバッファを経由させる 1 ページ
    wide: bool,  // 4GiB より上の番地を渡せる
    pub index: usize,      // ポートの番号
    pub sectors: u64,      // ディスクの大きさ
    pub model: [u8; 40],   // 型番（後ろは空白）
}

// コントローラにつながっているディスクごとに f を呼ぶ。f が Some を返したらそこで終わる
//   使わなかったポートは止めたままにする（ファームウェアが置いた場所に書き込まれないように）
pub fn find<T>(pci: Pci, mut f: impl FnMut(&mut Ahci) -> Option<T>) -> Option<(Ahci, T)> {
    let mut found = None;
    open_ports(pci, |mut ahci| match f(&mut ahci) {
        Some(value) => {
            log::line(&[log::Part::Text(b"ahci: boot disk on port "), log::Part::Number(ahci.index as u64)]);
            found = Some((ahci, value));
            false
        }
        None => {
            ahci.close();
            true
        }
    });
    found
}

// つながっているディスクを順に開いて f に渡す。f が false を返したらそこで終わる
//   開けなかったポートは、理由をログに書く（実機で見つからないときに調べられるように）
pub fn open_ports(pci: Pci, mut f: impl FnMut(Ahci) -> bool) {
    let bar = (pci.read(0x24) & !0xF) as usize; // BAR5
    let Some(base) = paging::map_mmio(bar, 0x1100) else {
        log::line(&[log::Part::Text(b"ahci: cannot map BAR5 "), log::Part::Hex(bar as u64)]);
        return;
    };
    pci.enable();
    pci.write(0x04, (pci.read(0x04) & 0xFFFF) | 1 << 10); // INTx を出させない
    take_from_bios(base);
    // 終わったかは読みに行って調べるので、割り込みは使わない（ファームウェアが有効にしたままのことがある）
    write32(base + GHC, (read32(base + GHC) | GHC_AE) & !GHC_IE);
    let cap = read32(base + CAP);
    let cap2 = read32(base + CAP2);
    let wide = cap & CAP_S64A != 0;
    let implemented = read32(base + PI);
    for index in 0..32 {
        if implemented & 1 << index == 0 {
            continue;
        }
        let port = base + PORTS + index * 0x80;
        // 止まらなければ、つながりをリセットしてからもう一度
        if stop(port).is_none() && (comreset(port).is_none() || stop(port).is_none()) {
            log::line(&[log::Part::Text(b"ahci: port "), log::Part::Number(index as u64), log::Part::Text(b" did not stop")]);
            continue;
        }
        // つながっていないように見えても、ファームウェアが省電力の状態で渡したことがある（内蔵 SSD から起動した Mac）。
        // 起こしてリセットし、少し待つ。それでもつながらなければ、何もつながっていない
        let before = read32(port + SSTS);
        if before & 0xF == 0 {
            wake(port, cap2);
            if !linked_within(port, WAKE_TIMEOUT) {
                continue;
            }
        }
        let status = read32(port + SSTS);
        let ahci = match Ahci::open(port, wide, index) {
            Ok(ahci) => ahci,
            Err(reason) => {
                log::line(&[
                    log::Part::Text(b"ahci: port "),
                    log::Part::Number(index as u64),
                    log::Part::Text(b": "),
                    log::Part::Text(reason),
                    log::Part::Text(b" (SSTS "),
                    log::Part::Hex(status as u64),
                    log::Part::Text(b" SIG "),
                    log::Part::Hex(read32(port + SIG) as u64),
                    log::Part::Text(b" TFD "),
                    log::Part::Hex(read32(port + TFD) as u64),
                    log::Part::Text(b")"),
                ]);
                continue;
            }
        };
        if !f(ahci) {
            return;
        }
    }
}

// ファームウェアがコントローラを使っていたら、手放してもらう
fn take_from_bios(base: usize) {
    if read32(base + CAP2) & CAP2_BOH == 0 {
        return;
    }
    write32(base + BOHC, read32(base + BOHC) | BOHC_OOS);
    wait_until(|| read32(base + BOHC) & BOHC_BOS == 0);
}

// コマンドの処理と FIS の受け取りを止める
fn stop(port: usize) -> Option<()> {
    write32(port + CMD, read32(port + CMD) & !CMD_ST);
    wait_until(|| read32(port + CMD) & CMD_CR == 0)?;
    write32(port + CMD, read32(port + CMD) & !CMD_FRE);
    wait_until(|| read32(port + CMD) & CMD_FR == 0)
}

const READY_TIMEOUT: u64 = 10_000; // リセットのあと、ディスクが準備できるまで待つ時間（ミリ秒）。直前までファームウェアが使っていると秒単位でかかる

fn start(port: usize) -> Option<()> {
    write32(port + SERR, u32::MAX);
    write32(port + IS, u32::MAX);
    let ready = || read32(port + TFD) & (TFD_BSY | TFD_DRQ) == 0;
    let end = timer::ticks() + READY_TIMEOUT;
    while !ready() {
        if timer::ticks() > end {
            return None;
        }
        core::hint::spin_loop();
    }
    write32(port + CMD, read32(port + CMD) | CMD_ST);
    Some(())
}

const WAKE_TIMEOUT: u64 = 100; // 起こしたポートがつながるまで待つ時間（ミリ秒）。何もつながっていないポートでも、これだけ待つ

// COMRESET: つながりを一度切って、ディスクに初めからやり直させる（ファームウェアが残した状態を持ち込まない）。
// ディスクとつながるまで待つ。ST が 0 のときに呼ぶ
fn comreset(port: usize) -> Option<()> {
    send_comreset(port);
    wait_until(|| read32(port + SSTS) & 0xF == DET_PRESENT)?;
    write32(port + SERR, u32::MAX);
    Some(())
}

fn send_comreset(port: usize) {
    write32(port + SCTL, 0x301); // DET=1 で COMRESET を送る。IPM=3 で省電力の状態に移らせない
    let end = timer::ticks() + 2; // 1ms 以上
    while timer::ticks() <= end {
        core::hint::spin_loop();
    }
    write32(port + SCTL, 0x300);
}

// 省電力の状態（DevSleep を含む）から起こし、電源を入れさせて、COMRESET を送る
fn wake(port: usize, cap2: u32) {
    write32(port + CMD, (read32(port + CMD) & !(CMD_ALPE | CMD_ASP)) | CMD_SUD | CMD_POD);
    if cap2 & CAP2_SDS != 0 {
        write32(port + DEVSLP, read32(port + DEVSLP) & !1);
    }
    send_comreset(port);
}

fn linked_within(port: usize, ms: u64) -> bool {
    let end = timer::ticks() + ms;
    while read32(port + SSTS) & 0xF != DET_PRESENT {
        if timer::ticks() > end {
            return false;
        }
        core::hint::spin_loop();
    }
    write32(port + SERR, u32::MAX);
    true
}

impl Ahci {
    fn open(port: usize, wide: bool, index: usize) -> Result<Ahci, &'static [u8]> {
        let page = memory::alloc().ok_or(b"out of memory".as_slice())?;
        let Some(data) = memory::alloc() else {
            memory::free(page);
            return Err(b"out of memory");
        };
        let mut ahci = Ahci { port, page, data, wide, index, sectors: 0, model: [b' '; 40] };
        if let Err(reason) = ahci.init() {
            ahci.close();
            return Err(reason);
        }
        Ok(ahci)
    }

    fn init(&mut self) -> Result<(), &'static [u8]> {
        let port = self.port;
        unsafe { core::ptr::write_bytes(self.page as *mut u8, 0, memory::PAGE_SIZE) };
        write32(port + CLB, (self.page + LIST) as u32);
        write32(port + CLB + 4, ((self.page + LIST) as u64 >> 32) as u32);
        write32(port + FB, (self.page + RECEIVED) as u32);
        write32(port + FB + 4, ((self.page + RECEIVED) as u64 >> 32) as u32);
        write32(port + IE, 0);
        // 省電力の状態には入らせない（DevSleep も）
        write32(port + CMD, (read32(port + CMD) & !(CMD_ALPE | CMD_ASP)) | CMD_FRE | CMD_SUD | CMD_POD);
        let base = port - PORTS - self.index * 0x80;
        if read32(base + CAP2) & CAP2_SDS != 0 {
            write32(port + DEVSLP, read32(port + DEVSLP) & !1);
        }
        comreset(port).ok_or(b"no link".as_slice())?;
        start(port).ok_or(b"device busy".as_slice())?;
        if read32(port + SIG) != SIG_ATA {
            return Err(b"not a disk");
        }
        self.identify()
    }

    // 512 バイトのセクタで、48bit の番地を使えるディスクか。大きさと型番を覚える
    fn identify(&mut self) -> Result<(), &'static [u8]> {
        self.issue(IDENTIFY, 0, 0, self.page + IDENTITY, SECTOR, false).ok_or(b"IDENTIFY failed".as_slice())?;
        let word = |i: usize| unsafe { *((self.page + IDENTITY) as *const u16).add(i) };
        let lba48 = word(83) & 1 << 10 != 0;
        let large_sector = word(106) & 0xC000 == 0x4000 && word(106) & 1 << 12 != 0;
        self.sectors = (0..4).map(|i| (word(100 + i) as u64) << (16 * i)).sum();
        for i in 0..20 {
            self.model[i * 2..i * 2 + 2].copy_from_slice(&word(27 + i).to_be_bytes()); // 1 語の中で、前の文字が上位
        }
        if !lba48 {
            return Err(b"no 48-bit LBA");
        }
        if large_sector {
            return Err(b"sector is not 512 bytes");
        }
        Ok(())
    }

    // 止められなかったら、コントローラがまだ書き込むかもしれないので、メモリは返さない
    pub fn close(self) {
        if stop(self.port).is_none() {
            log::line(&[log::Part::Text(b"ahci: port "), log::Part::Number(self.index as u64), log::Part::Text(b" did not stop, keeping its memory")]);
            return;
        }
        memory::free(self.page);
        memory::free(self.data);
    }

    // lba から buf の長さ分（512 の倍数）読む
    pub fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), &'static [u8]> {
        self.transfer(READ_DMA_EXT, lba, buf.as_mut_ptr() as usize, buf.len())
    }

    // lba から buf の長さ分（512 の倍数）書く
    pub fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), &'static [u8]> {
        self.transfer(WRITE_DMA_EXT, lba, buf.as_ptr() as usize, buf.len())
    }

    // ディスクのキャッシュに残っている分を書き込ませる
    pub fn sync(&mut self) -> Result<(), &'static [u8]> {
        self.retry(FLUSH_CACHE_EXT, 0, 0, 0, 0)
    }

    fn transfer(&mut self, command: u8, lba: u64, addr: usize, len: usize) -> Result<(), &'static [u8]> {
        let write = command == WRITE_DMA_EXT;
        // カーネルからは物理番地がそのまま見える。DMA に渡せない番地なら 1 ページずつ data を経由する
        if addr % 2 != 0 || !self.wide && (addr + len) as u64 > 1 << 32 {
            for done in (0..len).step_by(memory::PAGE_SIZE) {
                let bytes = (len - done).min(memory::PAGE_SIZE);
                let (from, to) = ((addr + done) as *mut u8, self.data as *mut u8);
                if write {
                    unsafe { core::ptr::copy_nonoverlapping(from, to, bytes) };
                }
                self.retry(command, lba + (done / SECTOR) as u64, bytes / SECTOR, self.data, bytes)?;
                if !write {
                    unsafe { core::ptr::copy_nonoverlapping(to, from, bytes) };
                }
            }
            return Ok(());
        }
        for done in (0..len).step_by(MAX_SECTORS * SECTOR) {
            let bytes = (len - done).min(MAX_SECTORS * SECTOR);
            self.retry(command, lba + (done / SECTOR) as u64, bytes / SECTOR, addr + done, bytes)?;
        }
        Ok(())
    }

    // 失敗したら、ポートを止めて動かし直し、もう一度だけ試す
    fn retry(&mut self, command: u8, lba: u64, count: usize, addr: usize, bytes: usize) -> Result<(), &'static [u8]> {
        let write = command != READ_DMA_EXT;
        if self.issue(command, lba, count, addr, bytes, write).is_some() {
            return Ok(());
        }
        stop(self.port).ok_or(b"AHCI port did not stop".as_slice())?;
        self.init().map_err(|_| b"AHCI port did not restart".as_slice())?;
        self.issue(command, lba, count, addr, bytes, write).ok_or(b"AHCI command failed".as_slice())
    }

    // 枠 0 にコマンドを書いて、終わるまで待つ
    fn issue(&self, command: u8, lba: u64, count: usize, addr: usize, bytes: usize, write: bool) -> Option<()> {
        let port = self.port;
        let table = self.page + TABLE;
        unsafe { core::ptr::write_bytes(table as *mut u8, 0, PRDT + 16 - TABLE) };
        let fis = unsafe { core::slice::from_raw_parts_mut(table as *mut u8, 20) };
        let [l0, l1, l2, l3, l4, l5, ..] = lba.to_le_bytes();
        let [c0, c1, ..] = (count as u32).to_le_bytes();
        // Register FIS（こちら → ディスク）
        fis.copy_from_slice(&[0x27, 0x80, command, 0, l0, l1, l2, 1 << 6, l3, l4, l5, 0, c0, c1, 0, 0, 0, 0, 0, 0]);
        let prdtl = if bytes > 0 {
            let prd = self.page + PRDT;
            write32(prd, addr as u32);
            write32(prd + 4, (addr as u64 >> 32) as u32);
            write32(prd + 12, (bytes - 1) as u32);
            1
        } else {
            0
        };
        let header = self.page + LIST;
        write32(header, prdtl << 16 | (write as u32) << 6 | 5); // FIS は 5 dword
        write32(header + 4, 0);
        write32(header + 8, table as u32);
        write32(header + 12, (table as u64 >> 32) as u32);
        fence(Ordering::SeqCst); // ここまでに書いたメモリを、コントローラから見えるようにしてから知らせる
        write32(port + IS, u32::MAX);
        write32(port + CI, 1);
        let end = timer::ticks() + if command == FLUSH_CACHE_EXT { FLUSH_TIMEOUT } else { COMMAND_TIMEOUT };
        while read32(port + CI) & 1 != 0 && read32(port + IS) & IS_TFES == 0 {
            if timer::ticks() > end {
                return None;
            }
            core::hint::spin_loop();
        }
        fence(Ordering::SeqCst);
        (read32(port + IS) & IS_TFES == 0 && read32(port + TFD) & TFD_ERR == 0).then_some(())
    }
}
