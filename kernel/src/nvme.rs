// NVMe: PCIe につながった SSD を読み書きする
//
// 命令の列（SQ）と返事の列（CQ）を1組にしてメモリに置き、命令を書いたらドアベル（レジスタ）で知らせる
// 管理用の組で SSD を調べ、読み書き用の組を1つ作る。どちらも命令は1つずつ出し、返事は割り込みを使わずに読みに行く
use crate::{log, memory, paging, pci::Pci, timer, usb::{read32, read64, wait_until, write32, write64}};
use core::sync::atomic::{fence, Ordering};

// 大容量記憶・不揮発メモリ・NVMe。Apple の SSD は、サブクラスが「その他」（0x80）になっている
pub const PCI_CLASSES: [u32; 2] = [0x010802, 0x018002];

const SECTOR: usize = 512;
const PAGE: usize = memory::PAGE_SIZE;

// レジスタ
const CAP: usize = 0x00;
const INTMS: usize = 0x0C; // 割り込みを止める
const CC: usize = 0x14;
const CSTS: usize = 0x1C;
const AQA: usize = 0x24; // 管理用の列の大きさ
const ASQ: usize = 0x28;
const ACQ: usize = 0x30;
const DOORBELLS: usize = 0x1000;

const CC_EN: u32 = 1 << 0;
const CC_ENTRIES: u32 = 6 << 16 | 4 << 20; // 命令は 64 バイト、返事は 16 バイト
const CC_SHN: u32 = 0b11 << 14; // 電源を切る前の知らせ
const CC_SHN_NORMAL: u32 = 0b01 << 14;
const CSTS_RDY: u32 = 1 << 0;
const CSTS_CFS: u32 = 1 << 1; // コントローラが動けなくなった
const CSTS_SHST: u32 = 0b11 << 2;
const CSTS_SHST_DONE: u32 = 0b10 << 2;

// 管理用の命令
const CREATE_SQ: u8 = 0x01;
const CREATE_CQ: u8 = 0x05;
const IDENTIFY: u8 = 0x06;
const SET_FEATURES: u8 = 0x09;
const QUEUE_COUNT: u32 = 0x07;
const IDENTIFY_NAMESPACE: u32 = 0;
const IDENTIFY_CONTROLLER: u32 = 1;

// 読み書き用の命令
const FLUSH: u8 = 0x00;
const WRITE: u8 = 0x01;
const READ: u8 = 0x02;

const COMMAND_TIMEOUT: u64 = 10_000; // ミリ秒
const FLUSH_TIMEOUT: u64 = 30_000;
const MAX_ENTRIES: u32 = 64; // 列の長さ（命令は 64 バイトなので、1 ページに収まる）
const MAX_TRANSFER: usize = 1 << 20; // 1 回で読み書きする上限（場所の一覧が 1 ページに収まる）
const MAX_NAMESPACES: u32 = 16; // 調べる番号の上限

// 借りるページ。列は管理用と読み書き用で 2 組
const PAGES: usize = 6;
const LIST: usize = 4; // データの場所の一覧
const DATA: usize = 5; // 直接渡せないデータと、IDENTIFY の返事

#[derive(Clone, Copy)]
struct Queue {
    id: usize, // 0 = 管理用
    tail: u32,
    head: u32,
    phase: u32, // 新しい返事に付く印。列を1周するたびに反転する
}

impl Queue {
    const fn new(id: usize) -> Queue {
        Queue { id, tail: 0, head: 0, phase: 1 }
    }
}

pub struct Nvme {
    regs: usize,
    pages: usize, // PAGES ページ
    entries: u32,
    admin: Queue,
    io: Queue,
    pub namespace: u32,
    block: usize,        // SSD が一度に読み書きする単位（バイト）。512 か 4096
    max: usize,          // 1 回に渡せる大きさ
    pub sectors: u64,    // 大きさ（512 バイト単位）
    pub model: [u8; 40], // 型番（後ろは空白）
}

impl Nvme {
    // 開けなければ、理由をログに書く
    pub fn open(pci: Pci) -> Option<Nvme> {
        match Nvme::try_open(pci) {
            Ok(nvme) => Some(nvme),
            Err(reason) => {
                log::line(&[log::Part::Text(b"nvme: "), log::Part::Text(reason)]);
                None
            }
        }
    }

    fn try_open(pci: Pci) -> Result<Nvme, &'static [u8]> {
        let bar = pci.bar0();
        let regs = paging::map_mmio(bar, 2 * DOORBELLS).ok_or(b"cannot map BAR0".as_slice())?;
        pci.enable();
        pci.write(0x04, (pci.read(0x04) & 0xFFFF) | 1 << 10); // INTx を出させない
        let pages = memory::alloc_contiguous(PAGES).ok_or(b"out of memory".as_slice())?;
        let mut nvme = Nvme {
            regs,
            pages,
            entries: 0,
            admin: Queue::new(0),
            io: Queue::new(1),
            namespace: 0,
            block: SECTOR,
            max: MAX_TRANSFER,
            sectors: 0,
            model: [b' '; 40],
        };
        if let Err(reason) = nvme.init() {
            nvme.close();
            return Err(reason);
        }
        log::line(&[
            log::Part::Text(b"nvme: namespace "), log::Part::Number(nvme.namespace as u64),
            log::Part::Text(b" block size "), log::Part::Number(nvme.block as u64),
        ]);
        Ok(nvme)
    }

    fn page(&self, index: usize) -> usize {
        self.pages + index * PAGE
    }

    // block が 512 バイトのセクタ何個分か
    pub fn unit(&self) -> u64 {
        (self.block / SECTOR) as u64
    }

    // 止めてから、列を作り直して動かす
    fn init(&mut self) -> Result<(), &'static [u8]> {
        let cap = read64(self.regs + CAP);
        if cap == u64::MAX || cap >> 37 & 1 == 0 || cap >> 48 & 0xF != 0 {
            return Err(b"unsupported controller"); // NVM の命令か、4KB のページが使えない
        }
        let stride = (cap >> 32 & 0xF) as usize;
        if 4 * (4 << stride) > DOORBELLS {
            return Err(b"unsupported doorbell stride");
        }
        self.stop().ok_or(b"controller did not stop".as_slice())?;
        self.entries = ((cap as u32 & 0xFFFF) + 1).min(MAX_ENTRIES);
        (self.admin, self.io) = (Queue::new(0), Queue::new(1));
        for index in 0..LIST {
            unsafe { core::ptr::write_bytes(self.page(index) as *mut u8, 0, PAGE) };
        }
        write32(self.regs + INTMS, u32::MAX);
        write32(self.regs + AQA, (self.entries - 1) << 16 | (self.entries - 1));
        write64(self.regs + ASQ, self.page(0) as u64);
        write64(self.regs + ACQ, self.page(1) as u64);
        write32(self.regs + CC, CC_ENTRIES | CC_EN);
        self.wait_ready(true).ok_or(b"controller did not start".as_slice())?;

        self.identify()?;
        // 読み書き用の列は1組だけ使う
        self.admin(SET_FEATURES, 0, 0, [QUEUE_COUNT, 0]).ok_or(b"cannot set the queue count".as_slice())?;
        let size = (self.entries - 1) << 16 | self.io.id as u32;
        self.admin(CREATE_CQ, 0, self.page(3), [size, 1]).ok_or(b"cannot create the completion queue".as_slice())?;
        self.admin(CREATE_SQ, 0, self.page(2), [size, (self.io.id as u32) << 16 | 1]).ok_or(b"cannot create the submission queue".as_slice())
    }

    // 型番と、最初の領域（namespace）の大きさを調べる
    fn identify(&mut self) -> Result<(), &'static [u8]> {
        let data = self.page(DATA);
        self.admin(IDENTIFY, 0, data, [IDENTIFY_CONTROLLER, 0]).ok_or(b"IDENTIFY failed".as_slice())?;
        self.model = unsafe { *((data + 24) as *const [u8; 40]) };
        let count = read32(data + 516);
        self.max = match unsafe { *((data + 77) as *const u8) } {
            0 => MAX_TRANSFER, // 上限がない
            shift => PAGE.checked_shl(shift as u32).filter(|&max| max != 0).map_or(MAX_TRANSFER, |max| max.min(MAX_TRANSFER)),
        };
        for namespace in 1..=count.min(MAX_NAMESPACES) {
            if self.admin(IDENTIFY, namespace, data, [IDENTIFY_NAMESPACE, 0]).is_none() {
                continue;
            }
            let blocks = read64(data);
            if blocks == 0 {
                continue; // 使っていない番号
            }
            let formatted = unsafe { *((data + 26) as *const u8) } as usize;
            let format = read32(data + 128 + 4 * (formatted & 0xF | formatted >> 1 & 0x30));
            let (metadata, shift) = (format & 0xFFFF, format >> 16 & 0xFF);
            if metadata != 0 || !matches!(shift, 9 | 12) {
                return Err(b"unsupported block format");
            }
            self.namespace = namespace;
            self.block = 1 << shift;
            self.sectors = blocks.checked_mul(self.unit()).ok_or(b"unsupported size".as_slice())?;
            return Ok(());
        }
        Err(b"no namespace")
    }

    fn wait_ready(&self, ready: bool) -> Option<()> {
        let timeout = (read64(self.regs + CAP) >> 24 & 0xFF) * 500; // 500ms 単位
        let end = timer::ticks() + timeout.max(500);
        loop {
            let status = read32(self.regs + CSTS);
            if status & CSTS_RDY == ready as u32 {
                return Some(());
            }
            if timer::ticks() > end || ready && status & CSTS_CFS != 0 {
                return None;
            }
            core::hint::spin_loop();
        }
    }

    fn stop(&self) -> Option<()> {
        let config = read32(self.regs + CC);
        if config & CC_EN != 0 {
            // 動き始める途中で止めてはいけない
            wait_until(|| read32(self.regs + CSTS) & (CSTS_RDY | CSTS_CFS) != 0);
            write32(self.regs + CC, config & !CC_EN);
        }
        self.wait_ready(false)
    }

    // 止められなかったら、まだ書き込まれるかもしれないので、メモリは返さない
    pub fn close(self) {
        if self.stop().is_none() {
            log::text(b"nvme: did not stop, keeping its memory");
            return;
        }
        for index in 0..PAGES {
            memory::free(self.page(index));
        }
    }

    // lba（512 バイト単位）から buf の長さ分（512 の倍数）読む
    pub fn read(&mut self, lba: u64, buf: &mut [u8]) -> Result<(), &'static [u8]> {
        self.transfer(READ, lba, buf.as_mut_ptr() as usize, buf.len())
    }

    // lba から buf の長さ分（512 の倍数）書く
    pub fn write(&mut self, lba: u64, buf: &[u8]) -> Result<(), &'static [u8]> {
        self.transfer(WRITE, lba, buf.as_ptr() as usize, buf.len())
    }

    // SSD のキャッシュに残っている分を書き込ませる
    pub fn sync(&mut self) -> Result<(), &'static [u8]> {
        self.retry(FLUSH, 0, 0, 0)
    }

    // 電源を切ることを知らせて、SSD の片付けが終わるまで待つ
    pub fn shutdown(&mut self) {
        write32(self.regs + CC, read32(self.regs + CC) & !CC_SHN | CC_SHN_NORMAL);
        let end = timer::ticks() + COMMAND_TIMEOUT;
        loop {
            let status = read32(self.regs + CSTS);
            if status & CSTS_SHST == CSTS_SHST_DONE {
                return;
            }
            if timer::ticks() > end || status & CSTS_CFS != 0 {
                log::text(b"nvme: did not shut down");
                return;
            }
            core::hint::spin_loop();
        }
    }

    fn transfer(&mut self, command: u8, lba: u64, addr: usize, len: usize) -> Result<(), &'static [u8]> {
        let block = self.block;
        let mut done = 0;
        while done < len {
            let (at, left) = (addr + done, len - done);
            let position = lba + (done / SECTOR) as u64;
            let (number, offset) = (position / self.unit(), (position % self.unit()) as usize * SECTOR);
            // カーネルからは物理番地がそのまま見えるので、直接渡す
            if offset == 0 && left >= block && at % 4 == 0 {
                let bytes = (left / block * block).min(self.max);
                self.retry(command, number, at, bytes)?;
                done += bytes;
                continue;
            }
            // block の一部だけか、渡せない番地なら、data を経由する。一部を書くときは、残りを読んでから書き戻す
            let data = self.page(DATA);
            let bytes = (block - offset).min(left);
            if command == READ || bytes < block {
                self.retry(READ, number, data, block)?;
            }
            let (outside, inside) = (at as *mut u8, (data + offset) as *mut u8);
            if command == READ {
                unsafe { core::ptr::copy_nonoverlapping(inside, outside, bytes) };
            } else {
                unsafe { core::ptr::copy_nonoverlapping(outside, inside, bytes) };
                self.retry(WRITE, number, data, block)?;
            }
            done += bytes;
        }
        Ok(())
    }

    // 失敗したら、コントローラを動かし直して、もう一度だけ試す
    fn retry(&mut self, command: u8, number: u64, addr: usize, bytes: usize) -> Result<(), &'static [u8]> {
        if self.issue(command, number, addr, bytes).is_some() {
            return Ok(());
        }
        // 動かし直すときに data を使うので、書く中身がそこにあれば残しておく
        let data = self.page(DATA);
        let mut kept = None;
        if command == WRITE && addr == data {
            let copy = memory::alloc().ok_or(b"out of memory".as_slice())?;
            unsafe { core::ptr::copy_nonoverlapping(data as *const u8, copy as *mut u8, PAGE) };
            kept = Some(copy);
        }
        let format = (self.namespace, self.block, self.sectors);
        let restarted = self.init().is_ok();
        if let Some(copy) = kept {
            unsafe { core::ptr::copy_nonoverlapping(copy as *const u8, data as *mut u8, PAGE) };
            memory::free(copy);
        }
        if !restarted || format != (self.namespace, self.block, self.sectors) {
            return Err(b"NVMe controller did not restart");
        }
        self.issue(command, number, addr, bytes).ok_or(b"NVMe command failed".as_slice())
    }

    fn issue(&mut self, command: u8, number: u64, addr: usize, bytes: usize) -> Option<()> {
        let mut entry = [0u32; 16];
        entry[0] = command as u32;
        entry[1] = self.namespace;
        if bytes > 0 {
            // 最初のページと、残り（1 ページならその番地、もっとあれば一覧の番地）
            let first = PAGE - addr % PAGE;
            put64(&mut entry, 6, addr as u64);
            if bytes > first {
                let rest = addr + first;
                let count = (bytes - first).div_ceil(PAGE);
                let list = self.page(LIST);
                if count > 1 {
                    for i in 0..count {
                        write64(list + i * 8, (rest + i * PAGE) as u64);
                    }
                }
                put64(&mut entry, 8, if count > 1 { list } else { rest } as u64);
            }
            put64(&mut entry, 10, number);
            entry[12] = (bytes / self.block - 1) as u32;
        }
        let timeout = if command == FLUSH { FLUSH_TIMEOUT } else { COMMAND_TIMEOUT };
        let mut queue = self.io;
        let result = self.submit(&mut queue, entry, timeout);
        self.io = queue;
        result
    }

    // addr は、命令が使う 1 ページ
    fn admin(&mut self, command: u8, namespace: u32, addr: usize, options: [u32; 2]) -> Option<()> {
        let mut entry = [0u32; 16];
        entry[0] = command as u32;
        entry[1] = namespace;
        put64(&mut entry, 6, addr as u64);
        entry[10..12].copy_from_slice(&options);
        let mut queue = self.admin;
        let result = self.submit(&mut queue, entry, COMMAND_TIMEOUT);
        self.admin = queue;
        result
    }

    // 命令を1つ書いて、終わるまで待つ
    fn submit(&self, queue: &mut Queue, mut entry: [u32; 16], timeout: u64) -> Option<()> {
        let stride = 4 << (read32(self.regs + CAP + 4) & 0xF);
        let doorbell = self.regs + DOORBELLS + 2 * queue.id * stride;
        let (commands, replies) = (self.page(2 * queue.id), self.page(2 * queue.id + 1));
        entry[0] |= queue.tail << 16; // 命令の番号
        for (i, &word) in entry.iter().enumerate() {
            write32(commands + queue.tail as usize * 64 + i * 4, word);
        }
        queue.tail = (queue.tail + 1) % self.entries;
        fence(Ordering::SeqCst); // ここまでに書いたメモリを、SSD から見えるようにしてから知らせる
        write32(doorbell, queue.tail);
        let reply = replies + queue.head as usize * 16;
        let end = timer::ticks() + timeout;
        let status = loop {
            let status = read32(reply + 12);
            if status >> 16 & 1 == queue.phase {
                break status;
            }
            if timer::ticks() > end || read32(self.regs + CSTS) & CSTS_CFS != 0 {
                log::line(&[log::Part::Text(b"nvme: no reply to command "), log::Part::Hex(entry[0] as u64 & 0xFF)]);
                return None;
            }
            core::hint::spin_loop();
        };
        fence(Ordering::SeqCst);
        queue.head += 1;
        if queue.head == self.entries {
            (queue.head, queue.phase) = (0, queue.phase ^ 1);
        }
        write32(doorbell + stride, queue.head);
        let error = status >> 17 & 0x7FF; // 種類（3bit）と番号（8bit）
        if error != 0 {
            log::line(&[log::Part::Text(b"nvme: command "), log::Part::Hex(entry[0] as u64 & 0xFF), log::Part::Text(b" error "), log::Part::Hex(error as u64)]);
            return None;
        }
        Some(())
    }
}

fn put64(entry: &mut [u32; 16], at: usize, value: u64) {
    entry[at] = value as u32;
    entry[at + 1] = (value >> 32) as u32;
}
