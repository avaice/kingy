// USB メモリ（マスストレージ）を読み書きする
//
// Bulk-Only Transport という決まりで、SCSI のコマンドをやりとりする
//   1. CBW（コマンドを包んだ31バイト）を送る
//   2. データを受け取る（書くときは送る）
//   3. CSW（結果の13バイト）を受け取る
use crate::{memory, timer, usb::{self, Endpoint, Host}};

pub const SECTOR: usize = 512;

const CBW_SIGNATURE: u32 = 0x4342_5355; // "USBC"
const CSW_SIGNATURE: u32 = 0x5342_5355; // "USBS"

// SCSI のコマンド
const TEST_UNIT_READY: u8 = 0x00;
const REQUEST_SENSE: u8 = 0x03;
const INQUIRY: u8 = 0x12;
const READ_CAPACITY: u8 = 0x25;
const READ: u8 = 0x28;
const WRITE: u8 = 0x2A;
const SYNCHRONIZE_CACHE: u8 = 0x35;

const COMMAND_FAILED: u8 = 1; // CSW の状態
const ILLEGAL_REQUEST: u8 = 0x05; // センスキー

pub struct Storage<H: Host> {
    device: H::Device,
    bulk_in: u8,
    bulk_out: u8,
    data: usize, // 読んだデータを受け取る1ページ
    tag: u32,
    model: [u8; 16], // 製品名（後ろは空白）
    sectors: u64,
    cache: bool, // SYNCHRONIZE CACHE を受け付ける
}

impl<H: Host> Storage<H> {
    // 機器がマスストレージなら、読めるようにする
    pub fn open(host: &mut H, mut device: H::Device) -> Option<Storage<H>> {
        let Some((bulk_in, bulk_out)) = configure(host, &mut device) else {
            host.close(device);
            return None;
        };
        usb::progress(4);
        let Some(data) = memory::alloc() else {
            host.close(device);
            return None;
        };
        let mut storage = Storage { device, bulk_in, bulk_out, data, tag: 0, model: [b' '; 16], sectors: 0, cache: true };
        if storage.wait_ready(host).is_none() {
            storage.close(host);
            return None;
        }
        Some(storage)
    }

    pub fn close(self, host: &mut H) {
        memory::free(self.data);
        host.close(self.device);
    }

    fn wait_ready(&mut self, host: &mut H) -> Option<()> {
        self.command(host, &[INQUIRY, 0, 0, 0, 36, 0], self.data, 36, false)?;
        self.model = self.data_bytes(16..32).try_into().unwrap();
        let mut ready = false;
        for _ in 0..20 {
            if self.command(host, &[TEST_UNIT_READY, 0, 0, 0, 0, 0], self.data, 0, false).is_some() {
                ready = true;
                break;
            }
            self.command(host, &[REQUEST_SENSE, 0, 0, 0, 18, 0], self.data, 18, false); // 失敗の理由を読むと、次のコマンドを受け付けてくれる
            timer::sleep(100);
        }
        if !ready {
            return None;
        }
        if self.command(host, &[READ_CAPACITY, 0, 0, 0, 0, 0, 0, 0, 0, 0], self.data, 8, false)? != 8 {
            return None;
        }
        self.sectors = u32::from_be_bytes(self.data_bytes(0..4).try_into().unwrap()) as u64 + 1;
        let sector_size = u32::from_be_bytes(self.data_bytes(4..8).try_into().unwrap());
        (sector_size as usize == SECTOR).then_some(())
    }

    pub fn model(&self) -> [u8; 16] {
        self.model
    }

    // 2^32 なら、2TB 以上
    pub fn sectors(&self) -> u64 {
        self.sectors
    }

    // lba から buf の長さ分（512 の倍数）読む
    //   カーネルからは物理番地がそのまま見えるので、buf の番地を xHCI に渡して直接書き込んでもらう
    pub fn read(&mut self, host: &mut H, lba: u64, buf: &mut [u8]) -> Option<()> {
        self.transfer_sectors(host, READ, lba, buf.as_mut_ptr() as usize, buf.len())
    }

    // lba から buf の長さ分（512 の倍数）書く
    pub fn write(&mut self, host: &mut H, lba: u64, buf: &[u8]) -> Option<()> {
        self.transfer_sectors(host, WRITE, lba, buf.as_ptr() as usize, buf.len())
    }

    // 多くの USB メモリは SYNCHRONIZE CACHE に対応しておらず（任意のコマンド）、書いたものはそのまま残る
    pub fn sync(&mut self, host: &mut H) -> Option<()> {
        if !self.cache {
            return Some(());
        }
        match self.exchange(host, &[SYNCHRONIZE_CACHE, 0, 0, 0, 0, 0, 0, 0, 0, 0], self.data, 0, false)? {
            (_, 0) => return Some(()),
            (_, COMMAND_FAILED) => {
                if self.command(host, &[REQUEST_SENSE, 0, 0, 0, 18, 0], self.data, 18, false)? >= 3
                    && self.data_bytes(2..3)[0] & 0x0F == ILLEGAL_REQUEST
                {
                    self.cache = false;
                    return Some(());
                }
            }
            _ => {}
        }
        usb::fail(b"USB command failed");
        None
    }

    fn transfer_sectors(&mut self, host: &mut H, operation: u8, lba: u64, addr: usize, len: usize) -> Option<()> {
        let max = H::MAX_TRANSFER / SECTOR * SECTOR; // 1回で送れる最大
        for done in (0..len).step_by(max) {
            let bytes = (len - done).min(max);
            let [a, b, c, d] = ((lba + (done / SECTOR) as u64) as u32).to_be_bytes();
            let [e, f] = ((bytes / SECTOR) as u16).to_be_bytes();
            let moved = self.command(host, &[operation, 0, a, b, c, d, 0, e, f, 0], addr + done, bytes, operation == WRITE)?;
            if moved != bytes {
                usb::at(if operation == WRITE { b"write" } else { b"read" }, moved);
                usb::fail(b"USB short");
                return None;
            }
        }
        Some(())
    }

    fn data_bytes(&self, range: core::ops::Range<usize>) -> &[u8] {
        let page = unsafe { core::slice::from_raw_parts(self.data as *const u8, memory::PAGE_SIZE) };
        &page[range]
    }

    // SCSI のコマンドを送って、length バイトを data に受け取る（out なら data から送る）
    fn command(&mut self, host: &mut H, command: &[u8], data: usize, length: usize, out: bool) -> Option<usize> {
        let (received, status) = self.exchange(host, command, data, length, out)?;
        if status != 0 {
            usb::fail(b"USB command failed");
            return None;
        }
        Some(received)
    }

    // command と同じ。CSW の状態も返す
    fn exchange(&mut self, host: &mut H, command: &[u8], data: usize, length: usize, out: bool) -> Option<(usize, u8)> {
        self.tag = self.tag.wrapping_add(1);
        let buffer = H::buffer(&self.device);
        let cbw = unsafe { core::slice::from_raw_parts_mut(buffer as *mut u8, 31) };
        cbw.fill(0);
        cbw[0..4].copy_from_slice(&CBW_SIGNATURE.to_le_bytes());
        cbw[4..8].copy_from_slice(&self.tag.to_le_bytes());
        cbw[8..12].copy_from_slice(&(length as u32).to_le_bytes());
        cbw[12] = if out { 0x00 } else { 0x80 }; // データの向き（0x80 = 機器 → こちら）
        cbw[14] = command.len() as u8;
        cbw[15..15 + command.len()].copy_from_slice(command);
        usb::at(b"cbw", 0);
        if host.transfer(&mut self.device, self.bulk_out, buffer, 31)? != 31 {
            usb::fail(b"USB short");
            return None;
        }

        let received = if length > 0 {
            usb::at(match command[0] { READ => b"read", WRITE => b"write", _ => b"data" }, length);
            host.transfer(&mut self.device, if out { self.bulk_out } else { self.bulk_in }, data, length)?
        } else {
            0
        };

        usb::at(b"csw", 0);
        if host.transfer(&mut self.device, self.bulk_in, buffer, 13)? != 13 {
            usb::fail(b"USB short");
            return None;
        }
        let csw = unsafe { core::slice::from_raw_parts(buffer as *const u8, 13) };
        if csw[0..4] != CSW_SIGNATURE.to_le_bytes() || csw[4..8] != self.tag.to_le_bytes() {
            usb::fail(b"USB out of sync"); // 前のコマンドの返事がずれて届いている
            return None;
        }
        Some((received, csw[12]))
    }
}

// 設定の一覧から、マスストレージの Bulk IN / OUT を探して使えるようにする
fn configure<H: Host>(host: &mut H, device: &mut H::Device) -> Option<(u8, u8)> {
    let desc = usb::read_configuration(host, device)?;
    let configuration = desc[5];

    let mut storage = false;
    let mut bulk_in = None;
    let mut bulk_out = None;
    for desc in usb::descriptors(desc) {
        match desc[1] {
            // インターフェース: マスストレージ・SCSI・Bulk-Only か
            4 if desc.len() >= 9 => storage = desc[5..8] == [0x08, 0x06, 0x50],
            // エンドポイント
            5 if storage => {
                let Some(endpoint) = Endpoint::parse(desc).filter(|e| e.attributes & 0b11 == 2) else { continue };
                if endpoint.address & 0x80 != 0 {
                    bulk_in.get_or_insert(endpoint);
                } else {
                    bulk_out.get_or_insert(endpoint);
                }
            }
            _ => {}
        }
    }
    let (bulk_in, bulk_out) = (bulk_in?, bulk_out?);
    host.configure(device, configuration, &[bulk_in, bulk_out])?;
    Some((bulk_in.address, bulk_out.address))
}
