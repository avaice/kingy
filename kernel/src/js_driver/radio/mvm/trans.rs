// Intel の無線LAN（AX200）と PCIe でやりとりする部分
//   機器への命令（コマンド）と送るフレームは、TFD という表を輪っか状に並べて渡す（キューごとに1つ）
//   機器から届くもの（命令の返事・知らせ・受け取ったフレーム）は、4KB のバッファ（RB）に書かれる
//   ファームウェアは、置き場所を書いた表（context info）を渡すと機器が自分で読み込む
use crate::js_driver::radio::api;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, compiler_fence};
use wifi::ucode::{Section, Ucode};

pub const REGS_SIZE: usize = 0x4000;

// レジスタ（CSR）の位置
const HW_IF_CONFIG: usize = 0x000;
const INT: usize = 0x008;
const INT_MASK: usize = 0x00C;
const FH_INT: usize = 0x010;
const RESET: usize = 0x020;
const GP_CNTRL: usize = 0x024;
const HW_REV: usize = 0x028;
const GIO_REG: usize = 0x03C;
const CTXT_INFO_BA: usize = 0x040;
const UCODE_DRV_GP1_CLR: usize = 0x05C;
const MBOX_SET: usize = 0x088;
const MAC_SHADOW_REG_CTRL: usize = 0x0A8;
const LTR_LONG_VAL_AD: usize = 0x0D4;
const GIO_CHICKEN_BITS: usize = 0x100;
const DBG_HPET_MEM: usize = 0x240;
const DBG_LINK_PWR_MGMT: usize = 0x250;
const MAC_ADDR_OTP: usize = 0x380;
const MAC_ADDR_STRAP: usize = 0x388;
const MEM_RADDR: usize = 0x40C;
const MEM_RDAT: usize = 0x41C;
const PRPH_WADDR: usize = 0x444;
const PRPH_RADDR: usize = 0x448;
const PRPH_WDAT: usize = 0x44C;
const PRPH_RDAT: usize = 0x450;
const TARG_WRPTR: usize = 0x460; // キューに入れた位置を機器に教える
const RX_WIDX: usize = 0x1C80; // 受信: 空きバッファを表のどこまで並べたか

const PCI_OWN_SET: u32 = 0x0040_0000;
const HAP_WAKE: u32 = 0x0008_0000;
const WAKE_ME: u32 = 0x0800_0000;
const OS_ALIVE: u32 = 1 << 5;
const MAC_CLOCK_READY: u32 = 0x1;
const INIT_DONE: u32 = 0x4;
const MAC_ACCESS_REQ: u32 = 0x8;
const GOING_TO_SLEEP: u32 = 0x10;
const RF_KILL_SW: u32 = 0x0800_0000; // 0 なら無線のスイッチが切れている
const SW_RESET: u32 = 0x80;
const MASTER_DISABLED: u32 = 0x100;
const STOP_MASTER: u32 = 0x200;
const L1A_NO_L0S_RX: u32 = 0x0080_0000;
const L0S_DISABLED: u32 = 0x2;
const LINK_PWR_MGMT_DISABLED: u32 = 0x8000_0000;

// CSR_INT
const INT_ALIVE: u32 = 1 << 0;
const INT_SW_ERR: u32 = 1 << 25;
const INT_HW_ERR: u32 = 1 << 29;
const INT_FH_RX: u32 = 1 << 31;

// 機器の中のレジスタ（PRPH）
const UREG_CHICK: u32 = 0xA0_5C00;
const UREG_CHICK_MSI_ENABLE: u32 = 0x0100_0000;
const UREG_CPU_INIT_RUN: u32 = 0xA0_5C44;
const RFH_GEN_STATUS: u32 = 0xA0_9808;
const RXF_DMA_IDLE: u32 = 1 << 31;
const RFH_RXF_DMA_CFG: u32 = 0xA0_9820;
const HPM_DEBUG: u32 = 0xA0_3440;
const WPROT: u32 = 0xA0_4D00; // HPM_DEBUG に書けるか
const PERSISTENCE: u32 = 1 << 12;
const PRPH_MASK: u32 = 0x000F_FFFF;

// 受信
const RX_SLOTS: usize = 512; // 空きバッファの表の行数
const RX_BUFS: usize = 256; // バッファの数
const RB_SIZE: usize = 4096;
const RB_INVALID: u32 = 0x5555_0000; // RB の中の最後の印
const RB_SIZE_4K: u32 = 4;

// 送信
const TFD_SIZE: usize = 256;
const SLOT_SIZE: usize = 2048; // キューの1行ぶんのバッファ
const FIRST_TB: usize = 20; // 1つ目の切れ端の長さ
const CMD_QUEUE_SIZE: usize = 32;
const WRAP: usize = 256; // 書いた位置はここで0に戻る
pub const BODY: usize = 128; // 送るフレームの中身を置く位置（行のバッファの先頭から）

const CTXT_INFO_SIZE: usize = 1792;

// 機器から届いた1つ。data は、次に next を呼ぶまで使える
pub struct Packet {
    pub cmd: u8,
    pub group: u8,
    pub seq: u16,
    pub data: &'static [u8],
}

impl Packet {
    // 命令の返事なら true（知らせは false）
    pub fn is_response(&self) -> bool {
        self.seq & 0x8000 == 0
    }
}

pub struct Queue {
    pub id: u16,
    size: usize,
    tfds: usize,
    bc: usize, // 送る量の表（送信のキューだけ）
    bufs: usize,
    write: usize,
    read: usize,
}

impl Queue {
    const fn empty() -> Queue {
        Queue { id: 0, size: 0, tfds: 0, bc: 0, bufs: 0, write: 0, read: 0 }
    }

    pub fn ready(&self) -> bool {
        self.size != 0
    }

    pub fn has_room(&self) -> bool {
        (self.write + WRAP - self.read) % WRAP < self.size - 1
    }

    pub fn tfds(&self) -> usize {
        self.tfds
    }

    pub fn bc(&self) -> usize {
        self.bc
    }

    pub fn set_pointer(&mut self, ptr: usize) {
        self.write = ptr % WRAP;
        self.read = ptr % WRAP;
    }

    // 次に使う行のバッファ
    fn slot(&self) -> usize {
        self.bufs + (self.write % self.size) * SLOT_SIZE
    }

    // ssn より前に送ったものを片付ける
    pub fn reclaim(&mut self, ssn: usize) {
        while self.read != self.write && self.read % self.size != ssn % self.size {
            self.read = (self.read + 1) % WRAP;
        }
    }
}

// 他のタスクに譲りながら待つ
fn sleep(ms: u64) {
    let end = api::now() + ms + 1;
    while api::now() < end {
        api::rest();
    }
}

fn pages(bytes: usize) -> usize {
    bytes.div_ceil(4096)
}

// 機器に渡したメモリ（番地とページ数）。止めたら返す
struct Blocks {
    list: [(usize, usize); 2 * wifi::ucode::MAX_SECTIONS],
    count: usize,
}

impl Blocks {
    const EMPTY: Blocks = Blocks { list: [(0, 0); 2 * wifi::ucode::MAX_SECTIONS], count: 0 };

    fn alloc(&mut self, count: usize) -> Option<usize> {
        let slot = self.list.get_mut(self.count)?;
        *slot = (api::alloc_dma_pages(count)?, count);
        self.count += 1;
        Some(slot.0)
    }

    fn free(&mut self) {
        for &(addr, count) in &self.list[..self.count] {
            api::free_dma_pages(addr, count);
        }
        self.count = 0;
    }
}

pub struct Trans {
    regs: usize, // 0 なら止まっている
    pub hw_rev: u32,
    rx_free: usize,   // 空きバッファの表（8byte ずつ: 番地 | 番号）
    rx_used: usize,   // 書き終えたバッファの番号の表（4byte ずつ）
    rx_status: usize, // 機器が書く「どこまで書き終えたか」
    rx_bufs: usize,   // バッファの先頭（RB_SIZE ずつ）
    rx_read: usize,
    rx_write: usize,
    rb: usize,     // 読んでいる途中の RB の番号（0 なら無し）
    offset: usize, // その RB の中の、次に読む位置
    pub cmd: Queue,
    pub mgmt: Queue,
    pub data: Queue,
    ctxt: usize,
    memory: Blocks, // 動いている間ずっと使う
    images: Blocks, // ファームウェアが動き出したら返す
}

impl Trans {
    pub const fn new() -> Trans {
        Trans {
            regs: 0,
            hw_rev: 0,
            rx_free: 0,
            rx_used: 0,
            rx_status: 0,
            rx_bufs: 0,
            rx_read: 0,
            rx_write: 0,
            rb: 0,
            offset: 0,
            cmd: Queue::empty(),
            mgmt: Queue::empty(),
            data: Queue::empty(),
            ctxt: 0,
            memory: Blocks::EMPTY,
            images: Blocks::EMPTY,
        }
    }

    fn read32(&self, reg: usize) -> u32 {
        unsafe { read_volatile((self.regs + reg) as *const u32) }
    }

    fn write32(&self, reg: usize, value: u32) {
        unsafe { write_volatile((self.regs + reg) as *mut u32, value) }
    }

    fn set_bits(&self, reg: usize, bits: u32) {
        self.write32(reg, self.read32(reg) | bits);
    }

    // reg & mask が value になるまで待つ（us マイクロ秒まで）
    fn poll(&self, reg: usize, mask: u32, value: u32, us: u64) -> bool {
        for _ in 0..us / 10 + 1 {
            if self.read32(reg) & mask == value {
                return true;
            }
            api::delay_us(10);
        }
        false
    }

    // 機器の中のレジスタを触る間、機器が眠らないようにする
    fn grab(&self) -> bool {
        self.set_bits(GP_CNTRL, MAC_ACCESS_REQ);
        api::delay_us(2);
        if self.poll(GP_CNTRL, MAC_CLOCK_READY | GOING_TO_SLEEP, MAC_CLOCK_READY, 15_000) {
            return true;
        }
        self.release();
        false
    }

    fn release(&self) {
        self.write32(GP_CNTRL, self.read32(GP_CNTRL) & !MAC_ACCESS_REQ);
    }

    fn write_prph(&self, addr: u32, value: u32) -> bool {
        if !self.grab() {
            return false;
        }
        self.write32(PRPH_WADDR, (addr & PRPH_MASK) | 3 << 24);
        self.write32(PRPH_WDAT, value);
        self.release();
        true
    }

    fn read_prph(&self, addr: u32) -> Option<u32> {
        if !self.grab() {
            return None;
        }
        self.write32(PRPH_RADDR, (addr & PRPH_MASK) | 3 << 24);
        let value = self.read32(PRPH_RDAT);
        self.release();
        Some(value)
    }

    // 機器のメモリを読む（読むたびに次へ進む）
    pub fn read_memory<const N: usize>(&self, addr: u32) -> Option<[u32; N]> {
        if addr == 0 || !self.grab() {
            return None;
        }
        self.write32(MEM_RADDR, addr);
        let words = core::array::from_fn(|_| self.read32(MEM_RDAT));
        self.release();
        Some(words)
    }

    // 前に動いていたときの設定がリセットの後も残るようになっていたら、残らないようにする（眠っていても読み書きできる場所）
    fn clear_persistence(&self) -> bool {
        let read = |addr: u32| {
            self.write32(PRPH_RADDR, (addr & PRPH_MASK) | 3 << 24);
            self.read32(PRPH_RDAT)
        };
        let debug = read(HPM_DEBUG);
        if debug & 0xFFFF_FFF0 == 0xA5A5_A5A0 || debug & PERSISTENCE == 0 {
            return true;
        }
        if read(WPROT) & PERSISTENCE != 0 {
            return false;
        }
        self.write32(PRPH_WADDR, (HPM_DEBUG & PRPH_MASK) | 3 << 24);
        self.write32(PRPH_WDAT, debug & !PERSISTENCE);
        true
    }

    // 機器を OS が使うと宣言する
    fn prepare_card(&self) -> bool {
        let try_own = || {
            self.set_bits(HW_IF_CONFIG, PCI_OWN_SET);
            if self.poll(HW_IF_CONFIG, PCI_OWN_SET, PCI_OWN_SET, 50) {
                self.set_bits(MBOX_SET, OS_ALIVE);
                return true;
            }
            false
        };
        if try_own() {
            return true;
        }
        self.set_bits(DBG_LINK_PWR_MGMT, LINK_PWR_MGMT_DISABLED);
        api::delay_us(2000);
        for _ in 0..10 {
            self.set_bits(HW_IF_CONFIG, WAKE_ME);
            let end = api::now() + 150;
            while api::now() < end {
                if try_own() {
                    return true;
                }
                api::rest();
            }
            sleep(25);
        }
        false
    }

    fn reset(&self) -> bool {
        self.set_bits(RESET, SW_RESET);
        sleep(6);
        self.prepare_card()
    }

    // 電源を入れて、機器の中に触れるようにする
    fn power_up(&self) -> bool {
        self.set_bits(GIO_CHICKEN_BITS, L1A_NO_L0S_RX);
        self.write32(DBG_HPET_MEM, 0xFFFF_0000);
        self.set_bits(HW_IF_CONFIG, HAP_WAKE);
        self.set_bits(GIO_REG, L0S_DISABLED);
        api::delay_us(2000); // 前のリセットが終わるのを待つ
        self.set_bits(GP_CNTRL, INIT_DONE);
        if !self.poll(GP_CNTRL, MAC_CLOCK_READY, MAC_CLOCK_READY, 25_000) {
            return false;
        }
        api::delay_us(200);
        true
    }

    // 機器から読んだ MAC アドレス
    pub fn mac(&self) -> [u8; 6] {
        let read = |reg: usize| {
            let a = self.read32(reg).to_le_bytes();
            let b = self.read32(reg + 4).to_le_bytes();
            [a[3], a[2], a[1], a[0], b[1], b[0]]
        };
        let valid = |mac: &[u8; 6]| mac[0] & 1 == 0 && mac.iter().any(|&b| b != 0) && mac.iter().any(|&b| b != 0xFF);
        let strap = read(MAC_ADDR_STRAP);
        if valid(&strap) { strap } else { read(MAC_ADDR_OTP) }
    }

    pub fn rf_kill(&self) -> bool {
        self.read32(GP_CNTRL) & RF_KILL_SW == 0
    }

    // ファームウェアの異常
    pub fn crashed(&self) -> bool {
        self.regs != 0 && self.read32(INT) & (INT_SW_ERR | INT_HW_ERR) != 0
    }

    fn alloc_rx(&mut self) -> Option<()> {
        self.rx_free = self.memory.alloc(1)?; // 512 行 × 8byte
        self.rx_used = self.memory.alloc(1)?; // 512 行 × 4byte（前半）と、書き終えた位置（後半）
        self.rx_status = self.rx_used + 2048;
        self.rx_bufs = self.memory.alloc(pages(RX_BUFS * RB_SIZE))?;
        (self.rx_read, self.rx_write, self.rb, self.offset) = (0, 0, 0, 0);
        for vid in 1..=RX_BUFS {
            self.post(vid);
        }
        Some(())
    }

    fn rx_buf(&self, vid: usize) -> usize {
        self.rx_bufs + (vid - 1) * RB_SIZE
    }

    // 空きバッファを表に並べる（番号は 1 から）
    fn post(&mut self, vid: usize) {
        let buf = self.rx_buf(vid);
        unsafe { write_volatile((self.rx_free + self.rx_write * 8) as *mut u64, (buf | vid) as u64) };
        self.rx_write = (self.rx_write + 1) % RX_SLOTS;
    }

    fn kick_rx(&self) {
        compiler_fence(Ordering::SeqCst);
        self.write32(RX_WIDX, (self.rx_write & !7) as u32);
    }

    // 区画を1つずつページにコピーして、その番地を表に書く
    fn put_sections(&mut self, at: usize, sections: &[Section], keep: bool) -> Option<()> {
        for (i, section) in sections.iter().enumerate() {
            let count = pages(section.data.len()).max(1);
            let addr = if keep { &mut self.memory } else { &mut self.images }.alloc(count)?;
            unsafe {
                core::ptr::copy_nonoverlapping(section.data.as_ptr(), addr as *mut u8, section.data.len());
                write_volatile((self.ctxt + at + i * 8) as *mut u64, addr as u64);
            }
        }
        Some(())
    }

    // 機器を起こして、ファームウェアを動かす。ALIVE の知らせが届くまで待つ
    pub fn start(&mut self, regs: usize, ucode: &Ucode) -> Result<(), &'static [u8]> {
        self.regs = regs;
        // リセットすると、OS が使うという宣言も消える
        if !self.prepare_card() || !self.clear_persistence() || !self.reset() {
            return Err(b"device not ready");
        }
        if !self.power_up() {
            return Err(b"no clock");
        }
        self.hw_rev = self.read32(HW_REV);
        if self.rf_kill() {
            return Err(b"radio switched off");
        }
        self.write32(UCODE_DRV_GP1_CLR, 0x2); // RF-kill の受け渡しを消す
        self.write32(UCODE_DRV_GP1_CLR, 0x4); // コマンドを止める印を消す
        self.write32(INT, 0xFFFF_FFFF);
        self.write32(INT_MASK, 0);
        self.write_prph(UREG_CHICK, UREG_CHICK_MSI_ENABLE);

        // 無線部の種類
        let phy = ucode.phy_config;
        let radio = (phy & 3) << 10 | (phy >> 2 & 3) << 14 | (phy >> 4 & 3) << 12;
        let old = self.read32(HW_IF_CONFIG);
        self.write32(HW_IF_CONFIG, (old & !0xFF0F) | (self.hw_rev & 0xF) | radio);

        self.alloc_rx().ok_or(b"out of memory".as_slice())?;
        self.cmd = self.alloc_queue(CMD_QUEUE_SIZE, false).ok_or(b"out of memory".as_slice())?;
        self.set_bits(MAC_SHADOW_REG_CTRL, 0x800F_FFFF);
        self.write32(INT, 0xFFFF_FFFF);
        self.write32(INT_MASK, INT_ALIVE | INT_FH_RX); // 割り込みは使わない（CSR_INT を見に行く）

        // 置き場所の表
        self.ctxt = self.images.alloc(1).ok_or(b"out of memory".as_slice())?;
        let c = self.ctxt;
        let cb_size = RX_SLOTS.trailing_zeros();
        unsafe {
            core::ptr::write_bytes(c as *mut u8, 0, CTXT_INFO_SIZE);
            write_volatile(c as *mut u16, self.hw_rev as u16);
            write_volatile((c + 4) as *mut u16, (CTXT_INFO_SIZE / 4) as u16);
            write_volatile((c + 8) as *mut u32, 0x100 | cb_size << 4 | RB_SIZE_4K << 9);
            write_volatile((c + 24) as *mut u64, self.rx_free as u64);
            write_volatile((c + 32) as *mut u64, self.rx_used as u64);
            write_volatile((c + 40) as *mut u64, self.rx_status as u64);
            write_volatile((c + 48) as *mut u64, self.cmd.tfds as u64);
            write_volatile((c + 56) as *mut u8, (CMD_QUEUE_SIZE.trailing_zeros() - 3) as u8);
        }
        let none = || b"out of memory".as_slice();
        self.put_sections(192, &ucode.umac[..ucode.umac_count], false).ok_or_else(none)?;
        self.put_sections(704, &ucode.lmac[..ucode.lmac_count], false).ok_or_else(none)?;
        self.put_sections(1216, &ucode.paging[..ucode.paging_count], true).ok_or_else(none)?; // 動いている間ずっと使う
        compiler_fence(Ordering::SeqCst);
        self.write32(CTXT_INFO_BA, c as u32);
        self.write32(CTXT_INFO_BA + 4, (c as u64 >> 32) as u32);
        self.write32(LTR_LONG_VAL_AD, 0x88FA_88FA); // 起動中の遅延を 250us にする
        self.write_prph(UREG_CPU_INIT_RUN, 1);

        // 起動を待つ
        let mut alive = false;
        let end = api::now() + 1000;
        while api::now() < end {
            let int = self.read32(INT);
            if int & (INT_SW_ERR | INT_HW_ERR) != 0 {
                return Err(b"firmware error while loading");
            }
            if int & INT_ALIVE != 0 {
                self.write32(INT, INT_ALIVE);
                alive = true;
                break;
            }
            api::rest();
        }
        if !alive {
            return Err(b"firmware did not start");
        }
        self.kick_rx(); // ファームウェアが受信の設定を終えたので、空きバッファを教える
        Ok(())
    }

    // 起動に使った表とコピーを返す
    pub fn free_images(&mut self) {
        self.images.free();
    }

    // 機器を止める。この後は、free まで渡したメモリに触らない
    pub fn stop(&mut self) {
        if self.regs == 0 {
            return;
        }
        self.mask_interrupts();
        // 受信の書き込みを止める
        if self.write_prph(RFH_RXF_DMA_CFG, 0) {
            for _ in 0..100 {
                if self.read_prph(RFH_GEN_STATUS).is_none_or(|status| status & RXF_DMA_IDLE != 0) {
                    break;
                }
                api::delay_us(10);
            }
        }
        self.release();
        // 機器からのメモリの読み書きを止めて、リセットする
        self.set_bits(RESET, STOP_MASTER);
        self.poll(RESET, MASTER_DISABLED, MASTER_DISABLED, 100);
        self.set_bits(RESET, SW_RESET);
        sleep(6);
        self.write32(GP_CNTRL, self.read32(GP_CNTRL) & !INIT_DONE);
        self.reset();
        self.mask_interrupts();
        self.regs = 0;
    }

    fn mask_interrupts(&self) {
        self.write32(INT_MASK, 0);
        self.write32(INT, 0xFFFF_FFFF);
        self.write32(FH_INT, 0xFFFF_FFFF);
    }

    // 渡していたメモリを返す（止めた後に呼ぶ）
    pub fn free(&mut self) {
        self.images.free();
        self.memory.free();
        (self.cmd, self.mgmt, self.data) = (Queue::empty(), Queue::empty(), Queue::empty());
    }

    // 届いているものを1つ取り出す
    pub fn next(&mut self) -> Option<Packet> {
        loop {
            if self.rb == 0 {
                let closed = unsafe { read_volatile(self.rx_status as *const u16) } as usize % RX_SLOTS;
                if self.rx_read == closed {
                    self.write32(INT, INT_FH_RX);
                    return None;
                }
                compiler_fence(Ordering::SeqCst);
                let vid = unsafe { read_volatile((self.rx_used + self.rx_read * 4) as *const u32) } as usize & 0xFFF;
                self.rx_read = (self.rx_read + 1) % RX_SLOTS;
                if vid == 0 || vid > RX_BUFS {
                    continue;
                }
                self.rb = vid;
                self.offset = 0;
            }
            let buf = self.rx_buf(self.rb);
            if self.offset + 8 < RB_SIZE {
                let at = buf + self.offset;
                let len_n_flags = unsafe { read_volatile(at as *const u32) };
                let len = (len_n_flags & 0x3FFF) as usize;
                if len_n_flags != RB_INVALID && len >= 4 && self.offset + 4 + len <= RB_SIZE {
                    self.offset += (len + 4).next_multiple_of(64);
                    let header = unsafe { read_volatile((at + 4) as *const u32) };
                    return Some(Packet {
                        cmd: header as u8,
                        group: (header >> 8) as u8,
                        seq: (header >> 16) as u16,
                        data: unsafe { core::slice::from_raw_parts((at + 8) as *const u8, len - 4) },
                    });
                }
            }
            // この RB は読み終えた。空きバッファとして返す
            let vid = self.rb;
            self.rb = 0;
            self.post(vid);
            self.kick_rx();
        }
    }

    // TFD に切れ端を並べて、キューを1つ進める
    fn push(&self, queue: &mut Queue, tbs: &[(usize, usize)]) {
        let tfd = queue.tfds + (queue.write % queue.size) * TFD_SIZE;
        unsafe {
            core::ptr::write_bytes(tfd as *mut u8, 0, TFD_SIZE);
            for (i, &(addr, len)) in tbs.iter().enumerate() {
                let tb = tfd + 2 + i * 10;
                write_volatile(tb as *mut u16, len as u16);
                core::ptr::write_unaligned((tb + 2) as *mut u64, addr as u64);
            }
            write_volatile(tfd as *mut u16, tbs.len() as u16);
        }
        queue.write = (queue.write + 1) % WRAP;
        compiler_fence(Ordering::SeqCst);
        self.write32(TARG_WRPTR, queue.write as u32 | (queue.id as u32) << 16);
    }

    // 命令を送る。返事と照らし合わせる番号を返す
    // グループ 0 の命令は 1 として送る（0 だと、長さのない短いヘッダとして読まれて中身がずれる）
    pub fn send_cmd(&mut self, group: u8, id: u8, data: &[u8]) -> Option<u16> {
        let len = 8 + data.len();
        if len > SLOT_SIZE {
            return None;
        }
        let mut queue = core::mem::replace(&mut self.cmd, Queue::empty());
        let buf = queue.slot();
        let seq = (queue.write & 0xFF) as u16; // キュー 0
        unsafe {
            let header = [id, group.max(1), seq as u8, (seq >> 8) as u8, data.len() as u8, (data.len() >> 8) as u8, 0, 0];
            core::ptr::copy_nonoverlapping(header.as_ptr(), buf as *mut u8, 8);
            core::ptr::copy_nonoverlapping(data.as_ptr(), (buf + 8) as *mut u8, data.len());
        }
        let first = len.min(FIRST_TB);
        if len > first {
            self.push(&mut queue, &[(buf, first), (buf + first, len - first)]);
        } else {
            self.push(&mut queue, &[(buf, first)]);
        }
        queue.read = queue.write; // 返事を待ってから次を送るので、すぐ空いたことにする
        self.cmd = queue;
        Some(seq)
    }

    // 送信のキューを使えるようにする
    pub fn alloc_tx(&mut self, size: usize) -> Option<Queue> {
        self.alloc_queue(size, true)
    }

    fn alloc_queue(&mut self, size: usize, bc: bool) -> Option<Queue> {
        Some(Queue {
            size,
            tfds: self.memory.alloc(pages(size * TFD_SIZE))?,
            bc: if bc { self.memory.alloc(1)? } else { 0 },
            bufs: self.memory.alloc(pages(size * SLOT_SIZE))?,
            ..Queue::empty()
        })
    }

    // フレームを送る。header は命令（TX_CMD）と 802.11 のヘッダ、body はその後ろ
    pub fn send_frame(&mut self, mgmt: bool, header: &[u8], body: &[u8], frame_len: usize) -> bool {
        let mut queue = core::mem::replace(if mgmt { &mut self.mgmt } else { &mut self.data }, Queue::empty());
        let ok = queue.ready() && queue.has_room() && header.len() <= BODY && body.len() <= SLOT_SIZE - BODY;
        if ok {
            let slot = queue.write % queue.size;
            let buf = queue.slot();
            unsafe {
                core::ptr::copy_nonoverlapping(header.as_ptr(), buf as *mut u8, header.len());
                // 2〜3byte 目は、返事と照らし合わせる番号
                write_volatile((buf + 2) as *mut u16, (queue.id & 0x1F) << 8 | slot as u16);
                core::ptr::copy_nonoverlapping(body.as_ptr(), (buf + BODY) as *mut u8, body.len());
                // 送る量の表: 4byte 単位の長さと、TFD を何回に分けて読むか
                let tbs: usize = if body.is_empty() { 2 } else { 3 };
                let chunks = (2 + tbs * 10).div_ceil(64) - 1;
                write_volatile((queue.bc + slot * 2) as *mut u16, (frame_len.div_ceil(4) | chunks << 12) as u16);
            }
            if body.is_empty() {
                self.push(&mut queue, &[(buf, FIRST_TB), (buf + FIRST_TB, header.len() - FIRST_TB)]);
            } else {
                self.push(&mut queue, &[(buf, FIRST_TB), (buf + FIRST_TB, header.len() - FIRST_TB), (buf + BODY, body.len())]);
            }
        }
        *(if mgmt { &mut self.mgmt } else { &mut self.data }) = queue;
        ok
    }
}
