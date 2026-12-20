// Intel e1000 系のLANカード
// 送受信は「ディスクリプタ」という16byteの表を輪っか状に並べて、カードとやりとりする
//   受信: 空きバッファを表に並べておくと、カードが届いたフレームを書き込んで status に DD を立てる
//   送信: 表にフレームの番地と長さを書いて TDT を進めると、カードが送って status に DD を立てる
#![no_std]
#![no_main]

use driver::{FrameCounts, NetDevice, Pci, api};
use driver::api::LogPart;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, compiler_fence};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Pci,  // 82540（PCI。PHY は M88 系の作り）
    Igp,  // 82541EI/ER（PHY は IGP）
    Igp2, // 82541GI/ER の改版（PHY は IGP）
    E,    // 82574L（PCI Express）
    Ich8, // チップセット内蔵
}

const MODELS: [(u16, Kind, &[u8]); 15] = [
    (0x100E, Kind::Pci, b"Intel 82540EM"), // QEMU の e1000
    (0x1015, Kind::Pci, b"Intel 82540EM"),
    (0x1016, Kind::Pci, b"Intel 82540EP"),
    (0x1017, Kind::Pci, b"Intel 82540EP"),
    (0x101E, Kind::Pci, b"Intel 82540EP"), // ThinkPad T40〜T42・X31
    (0x1013, Kind::Igp, b"Intel 82541EI"),
    (0x1018, Kind::Igp, b"Intel 82541EI"),
    (0x1014, Kind::Igp, b"Intel 82541ER"),
    (0x1078, Kind::Igp2, b"Intel 82541ER"),
    (0x1076, Kind::Igp2, b"Intel 82541GI"),
    (0x1077, Kind::Igp2, b"Intel 82541GI"), // ThinkPad X40
    (0x107C, Kind::Igp2, b"Intel 82541GI"),
    (0x10D3, Kind::E, b"Intel 82574L"), // QEMU の e1000e
    (0x1049, Kind::Ich8, b"Intel 82566MM"), // ThinkPad X61
    (0x104A, Kind::Ich8, b"Intel 82566DM"),
];

const fn ids() -> [(u16, u16); MODELS.len()] {
    let mut ids = [(0x8086, 0); MODELS.len()];
    let mut i = 0;
    while i < MODELS.len() {
        ids[i].1 = MODELS[i].0;
        i += 1;
    }
    ids
}

driver::driver! {
    class: driver::class::ETHERNET,
    ids: ids(),
    probe: probe,
}

// レジスタの位置
const CTRL: usize = 0x0000;
const STATUS: usize = 0x0008;
const CTRL_EXT: usize = 0x0018;
const KMRNCTRLSTA: usize = 0x0034; // MAC と PHY の間（Kumeran）の設定
const ICR: usize = 0x00C0;
const IMC: usize = 0x00D8; // 割り込みを止める
const EXTCNF_CTRL: usize = 0x0F00;
const RCTL: usize = 0x0100;
const TCTL: usize = 0x0400;
const TCTL_MULR: u32 = 1 << 28;
const TIPG: usize = 0x0410;
const PBA: usize = 0x1000;
const PBS: usize = 0x1008;
const KABGTXD: usize = 0x3004;
const RDBAL: usize = 0x2800;
const RDBAH: usize = 0x2804;
const RDLEN: usize = 0x2808;
const RDH: usize = 0x2810;
const RDT: usize = 0x2818;
const RXDCTL: usize = 0x2828;
const TDBAL: usize = 0x3800;
const TDBAH: usize = 0x3804;
const TDLEN: usize = 0x3808;
const TDH: usize = 0x3810;
const TDT: usize = 0x3818;
const TXDCTL: usize = 0x3828;
const TARC: usize = 0x3840;
const GPRC: usize = 0x4074; // 正常に受信したフレーム数（読むと0に戻る）
const GPTC: usize = 0x4080; // 正常に送信したフレーム数（読むと0に戻る）
const RFCTL: usize = 0x5008;
const MTA: usize = 0x5200; // マルチキャストの表
const RAL: usize = 0x5400; // MACアドレスの下位4byte
const RAH: usize = 0x5404; // MACアドレスの上位2byte
const GCR: usize = 0x5B00;
const MDIC: usize = 0x0020; // PHY のレジスタの読み書き

// PHY のレジスタ
const BMCR: u32 = 0;
const PHY_ID1: u32 = 2;
const PHY_ID2: u32 = 3;
const IGP_PAGE: u32 = 0x1F;

const NO_MEMORY: &[u8] = b"could not allocate memory";

const REGS_SIZE: usize = 0x20000;

// 表の大きさは128byte（8行）の倍数にする
const RX_COUNT: usize = 256; // 受信はタイマー割り込み（1ms ごと）で読む。描画などで割り込みが遅れても、あふれない数にする
const TX_COUNT: usize = 32;
const BUF_SIZE: usize = 2048;
const DESC_SIZE: usize = 16;

const DD: u8 = 1 << 0;  // status: 処理済み
const EOP: u8 = 1 << 1; // 受信の status: フレームの最後

#[repr(C)]
struct RxDesc {
    addr: u64,
    length: u16,
    checksum: u16,
    status: u8,
    errors: u8,
    special: u16,
}

#[repr(C)]
struct TxDesc {
    addr: u64,
    length: u16,
    cso: u8,
    cmd: u8,
    status: u8,
    css: u8,
    special: u16,
}

struct E1000 {
    regs: usize,
    rx: usize, // 受信の表
    tx: usize, // 送信の表
    rx_bufs: [usize; RX_COUNT],
    tx_bufs: [usize; TX_COUNT],
    rx_next: usize, // 次に届くはずの行
    tx_next: usize, // 次に使う行
    mac: [u8; 6],
}

static mut DEVICE: E1000 = E1000 {
    regs: 0,
    rx: 0,
    tx: 0,
    rx_bufs: [0; RX_COUNT],
    tx_bufs: [0; TX_COUNT],
    rx_next: 0,
    tx_next: 0,
    mac: [0; 6],
};

fn probe(pci: Pci) -> bool {
    let Some(&(id, kind, name)) = MODELS.iter().find(|model| model.0 == pci.device_id()) else {
        return false;
    };
    let fail = |reason: &[u8]| {
        api::log(&[LogPart::Text(b"e1000: "), LogPart::Text(name), LogPart::Text(b" ("), LogPart::Hex(id as u64), LogPart::Text(b") "), LogPart::Text(reason)]);
        false
    };
    let base = pci.bar0();
    if pci.read(0x10) & 1 != 0 || base == 0 {
        return fail(b"has no register BAR");
    }
    power_on(pci);
    pci.enable_memory_only();
    let Some(regs) = api::map_mmio(base, REGS_SIZE) else {
        return fail(b"could not map registers");
    };
    let device = unsafe { &mut *(&raw mut DEVICE) };
    if let Err(reason) = device.init(pci, regs, kind) {
        return fail(reason);
    }
    let mac = device.mac.iter().fold(0u64, |mac, &byte| mac << 8 | byte as u64);
    let phy = if kind == Kind::Ich8 { 0 } else { (device.read_phy(PHY_ID1) as u64) << 16 | device.read_phy(PHY_ID2) as u64 };
    api::log(&[
        LogPart::Text(b"e1000: "), LogPart::Text(name), LogPart::Text(b" ("), LogPart::Hex(id as u64),
        LogPart::Text(b") ready, MAC "), LogPart::Hex(mac), LogPart::Text(b", PHY "), LogPart::Hex(phy),
    ]);
    api::register_net(device, name);
    true
}

// 省電力の状態（D3 など）で残されていたら、動く状態（D0）に戻す
fn power_on(pci: Pci) {
    const CAPABILITIES: u32 = 1 << 20; // status: 機能の一覧がある
    const POWER: u32 = 0x01;
    if pci.read(0x04) & CAPABILITIES == 0 {
        return;
    }
    let mut at = pci.read(0x34) as u8 & 0xFC;
    for _ in 0..48 {
        if at == 0 {
            return;
        }
        let head = pci.read(at);
        if head & 0xFF == POWER {
            let control = pci.read(at + 4);
            if control & 0b11 != 0 {
                // D3 から戻ると BAR が消えることがあるので、控えて書き戻す
                let bars: [u32; 6] = core::array::from_fn(|i| pci.read(0x10 + i as u8 * 4));
                let interrupt = pci.read(0x3C);
                pci.write(at + 4, control & !0b11 & !(1 << 15));
                api::delay_us(10_000);
                for (i, bar) in bars.into_iter().enumerate() {
                    pci.write(0x10 + i as u8 * 4, bar);
                }
                pci.write(0x3C, interrupt);
                api::log(&[LogPart::Text(b"e1000: woke from D"), LogPart::Number((control & 0b11) as u64)]);
            }
            return;
        }
        at = (head >> 8) as u8 & 0xFC;
    }
}

// 2KBのバッファを2つずつ、ページから切り出す
fn alloc_buffers(bufs: &mut [usize]) -> Option<()> {
    for pair in bufs.chunks_mut(2) {
        let page = api::alloc_dma()?;
        for (i, buf) in pair.iter_mut().enumerate() {
            *buf = page + i * BUF_SIZE;
        }
    }
    Some(())
}

impl E1000 {
    fn read(&self, reg: usize) -> u32 {
        unsafe { read_volatile((self.regs + reg) as *const u32) }
    }

    fn write(&self, reg: usize, value: u32) {
        unsafe { write_volatile((self.regs + reg) as *mut u32, value) }
    }

    fn rx_desc(&self, i: usize) -> *mut RxDesc {
        (self.rx + i * DESC_SIZE) as *mut RxDesc
    }

    fn tx_desc(&self, i: usize) -> *mut TxDesc {
        (self.tx + i * DESC_SIZE) as *mut TxDesc
    }

    // ICH8 の共有資源（PHY と Kumeran）を、管理用ファームウェアから借りる
    fn acquire_swflag(&self) -> bool {
        const SWFLAG: u32 = 1 << 5;
        for _ in 0..100 {
            if self.read(EXTCNF_CTRL) & SWFLAG == 0 {
                break;
            }
            api::delay_us(1000);
        }
        self.write(EXTCNF_CTRL, self.read(EXTCNF_CTRL) | SWFLAG);
        for _ in 0..1000 {
            if self.read(EXTCNF_CTRL) & SWFLAG != 0 {
                return true;
            }
            api::delay_us(1000);
        }
        false
    }

    fn release_swflag(&self) {
        const SWFLAG: u32 = 1 << 5;
        self.write(EXTCNF_CTRL, self.read(EXTCNF_CTRL) & !SWFLAG);
    }

    fn read_kmrn(&self, offset: u32) -> u32 {
        const REN: u32 = 1 << 21;
        self.write(KMRNCTRLSTA, (offset << 16) & 0x1F_0000 | REN);
        self.read(STATUS);
        api::delay_us(2);
        self.read(KMRNCTRLSTA) & 0xFFFF
    }

    fn write_kmrn(&self, offset: u32, data: u32) {
        self.write(KMRNCTRLSTA, (offset << 16) & 0x1F_0000 | (data & 0xFFFF));
        self.read(STATUS);
        api::delay_us(2);
    }

    // ICH8 は送受信バッファの割り当て（PBA）を変えたら、MAC をリセットして反映させる
    fn reset_ich8(&self) {
        const PSP: u32 = 1 << 3;
        const RST: u32 = 1 << 26;
        const BGSQLBIAS: u32 = 0x0005_0000;
        self.write(TCTL, PSP);
        self.read(STATUS);
        api::delay_us(10_000);

        // ICH8 の FIFO 破損対策。送受信に 8 KiB ずつ割り当てる。
        self.write(PBA, 8);
        self.write(PBS, 16);

        self.acquire_swflag(); // リセットで手放される
        self.write(CTRL, self.read(CTRL) | RST);
        api::delay_us(20_000);
        for _ in 0..100 {
            if self.read(CTRL) & RST == 0 {
                break;
            }
            api::delay_us(1000);
        }
        self.write(IMC, 0xFFFF_FFFF);
        self.read(ICR);
        self.write(KABGTXD, self.read(KABGTXD) | BGSQLBIAS);
    }

    fn init_ich8(&self) {
        const DRV_LOAD: u32 = 1 << 28;
        const DISABLE_RELAXED_ORDERING: u32 = 1 << 17;
        const ICH8_SNOOP_ALL: u32 = 0x3F;
        const RX_EXTENDED: u32 = 1 << 15;
        const DISABLE_NFS_FILTER: u32 = (1 << 6) | (1 << 7);
        const DISABLE_IPV6_EXT_FILTER: u32 = (1 << 16) | (1 << 17);
        self.write(CTRL_EXT, self.read(CTRL_EXT) | DRV_LOAD | (1 << 22) | DISABLE_RELAXED_ORDERING);
        self.write(GCR, self.read(GCR) | ICH8_SNOOP_ALL);
        self.write(RFCTL, (self.read(RFCTL) & !RX_EXTENDED) | DISABLE_NFS_FILTER | DISABLE_IPV6_EXT_FILTER);

        // MAC が PHY を問い合わせる間隔と回数を最大にし、Kumeran の帯域内設定を有効にする
        const TIMEOUTS: u32 = 0x4;
        const INBAND_PARAM: u32 = 0x9;
        if self.acquire_swflag() {
            self.write_kmrn(TIMEOUTS, 0xFFFF);
            self.write_kmrn(INBAND_PARAM, self.read_kmrn(INBAND_PARAM) | 0x3F);
            self.release_swflag();
        }

        // ICH8 の送信調停と、記述子を1つずつ書き戻す設定。
        self.write(TARC, self.read(TARC) | (1 << 23) | (1 << 24) | (1 << 26) | (1 << 27) | (1 << 28) | (1 << 29));
        // TARC1 の bit28 は、TCTL.MULR（複数の読み出し要求）と逆にする
        let tarc1 = self.read(TARC + 0x100) | (1 << 24) | (1 << 26) | (1 << 30);
        let tarc1 = if self.read(TCTL) & TCTL_MULR != 0 { tarc1 & !(1 << 28) } else { tarc1 | (1 << 28) };
        self.write(TARC + 0x100, tarc1);
        // ICH8 は記述子の先読みの閾値（PTHRESH）を最大にする。0 のままだと記述子を取りに来ない
        const WRITEBACK_THRESHOLD: u32 = 0x3F << 16;
        const PREFETCH_THRESHOLD: u32 = 0x3F;
        const DESC_WRITEBACK: u32 = (1 << 22) | (1 << 24) | (1 << 16) | 0x1F;
        self.write(TXDCTL, (self.read(TXDCTL) & !(WRITEBACK_THRESHOLD | PREFETCH_THRESHOLD)) | DESC_WRITEBACK);
        self.write(TXDCTL + 0x100, (self.read(TXDCTL + 0x100) & !WRITEBACK_THRESHOLD) | (1 << 22) | (1 << 24) | (1 << 16));
        // ポーリングで単発の応答も読めるよう、受信記述子の書き戻しをためない。
        self.write(RXDCTL, self.read(RXDCTL) & !WRITEBACK_THRESHOLD);
    }

    // 8254x を電源を入れた直後の状態に戻す。BIOS や PXE が動かしていた送受信も止まる
    fn reset_8254x(&self, pci: Pci, kind: Kind) {
        const RST: u32 = 1 << 26;
        const PHY_RST: u32 = 1 << 31;
        api::delay_us(10_000); // 送受信を止めてから、残っている DMA が終わるのを待つ
        let ctrl = self.read(CTRL);
        if kind == Kind::Igp {
            // PHY を先にリセットする
            self.write(CTRL, ctrl | PHY_RST);
            self.read(STATUS);
            api::delay_us(5_000);
        }
        // 82540・82541 は、MMIO で書いたリセットに応えられないことがあるので、I/O ポートの窓（IOADDR・IODATA）から書く
        match (1..6).find_map(|bar| pci.io_bar(bar)) {
            Some(port) => {
                let command = pci.read(0x04) & 0xFFFF;
                pci.write(0x04, command | 1);
                unsafe {
                    api::outl(port, CTRL as u32);
                    api::outl(port + 4, ctrl | RST);
                }
                api::delay_us(1);
                pci.write(0x04, command);
            }
            None => self.write(CTRL, ctrl | RST),
        }
        api::delay_us(20_000); // EEPROM を読み直す
        for _ in 0..100 {
            if self.read(CTRL) & RST == 0 {
                break;
            }
            api::delay_us(1000);
        }
        // 管理用ファームウェアが ARP に答えないようにする
        const MANC: usize = 0x5820;
        const ARP_EN: u32 = 1 << 13;
        self.write(MANC, self.read(MANC) & !ARP_EN);
        self.write(IMC, 0xFFFF_FFFF);
        self.read(ICR);
    }

    // PHY のレジスタを読む。答えがなければ None
    fn mdic(&self, request: u32) -> Option<u16> {
        const READY: u32 = 1 << 28;
        const ERROR: u32 = 1 << 30;
        self.write(MDIC, request | 1 << 21); // PHY は 1 番
        for _ in 0..2000 {
            api::delay_us(50);
            let value = self.read(MDIC);
            if value & READY != 0 {
                return (value & ERROR == 0).then_some(value as u16);
            }
        }
        None
    }

    fn try_read_phy(&self, reg: u32) -> Option<u16> {
        self.mdic(2 << 26 | (reg & 0x1F) << 16)
    }

    fn read_phy(&self, reg: u32) -> u16 {
        self.try_read_phy(reg).unwrap_or(0xFFFF)
    }

    fn write_phy(&self, reg: u32, value: u16) {
        self.mdic(1 << 26 | (reg & 0x1F) << 16 | value as u32);
    }

    // IGP の PHY は、0x1F より先のレジスタを「ページ」に分けている
    fn write_igp(&self, reg: u32, value: u16) {
        if reg > 0xF {
            self.write_phy(IGP_PAGE, reg as u16);
        }
        self.write_phy(reg, value);
    }

    fn read_igp(&self, reg: u32) -> u16 {
        if reg > 0xF {
            self.write_phy(IGP_PAGE, reg as u16);
        }
        self.read_phy(reg)
    }

    // 82541 の PHY（IGP）をリセットして、Intel の決めた初期設定を書く（Linux の e1000_phy_init_script と同じ）
    fn init_igp(&self, kind: Kind) {
        const PHY_RST: u32 = 1 << 31;
        let ctrl = self.read(CTRL);
        self.write(CTRL, ctrl | PHY_RST);
        self.read(STATUS);
        api::delay_us(10_000);
        self.write(CTRL, ctrl & !PHY_RST);
        self.read(STATUS);
        api::delay_us(20_000);

        let saved = self.read_igp(0x2F5B);
        self.write_igp(0x2F5B, 0x0003); // 送信を止める
        api::delay_us(20_000);
        self.write_igp(BMCR, 0x0140);
        api::delay_us(5_000);
        if kind == Kind::Igp {
            for (reg, value) in [
                (0x1F95, 0x0001), (0x1F71, 0xBD21), (0x1F79, 0x0018), (0x1F30, 0x1600), (0x1F31, 0x0014),
                (0x1F32, 0x161C), (0x1F94, 0x0003), (0x1F96, 0x003F), (0x2010, 0x0008),
            ] {
                self.write_igp(reg, value);
            }
        } else {
            self.write_igp(0x1F73, 0x0099);
        }
        self.write_igp(BMCR, 0x3300);
        api::delay_us(20_000);
        self.write_igp(0x2F5B, saved); // 送信を戻す
        api::delay_us(15_000);

        // 動作中は 10Mbps から試す省電力のつなぎ方（LPLU）を使わない
        const GMII_FIFO: u32 = 0x14;
        const FLEX_SPEED: u16 = 1 << 4;
        if kind == Kind::Igp2 {
            self.write_igp(GMII_FIFO, self.read_igp(GMII_FIFO) & !FLEX_SPEED);
        }
        // ケーブルの向き（MDI/MDI-X）: 新しい版は自動、古い版は MDI に固定
        const PORT_CTRL: u32 = 0x12;
        const AUTO_MDIX: u16 = 1 << 12;
        const FORCE_MDIX: u16 = 1 << 13;
        let port = self.read_igp(PORT_CTRL) & !(AUTO_MDIX | FORCE_MDIX);
        self.write_igp(PORT_CTRL, if kind == Kind::Igp2 { port | AUTO_MDIX } else { port });
        // LED は 3 番を「動いている」の表示に使う
        const LEDCTL: usize = 0x0E00;
        self.write(LEDCTL, (self.read(LEDCTL) & 0xFFFF_F0FF) | 0x0300 | 0x0700_0000);
    }

    // PHY が電源を切られていたら入れて、相手と速度を決め直させる
    fn start_phy(&self) -> Result<(), &'static [u8]> {
        const RESTART: u16 = 1 << 9;
        const ISOLATE: u16 = 1 << 10;
        const POWER_DOWN: u16 = 1 << 11;
        const AUTO: u16 = 1 << 12;
        let control = self.try_read_phy(BMCR).ok_or(b"PHY does not answer".as_slice())?;
        if control & (POWER_DOWN | ISOLATE) != 0 || control & AUTO == 0 {
            self.write_phy(BMCR, (control & !(POWER_DOWN | ISOLATE)) | AUTO | RESTART);
        }
        Ok(())
    }

    // EEPROM の word 番目の 16bit を、EERD から読む（82541 は印の位置が違う）
    fn read_eeprom(&self, word: u32, kind: Kind) -> Option<u16> {
        const EERD: usize = 0x0014;
        let (shift, done) = if matches!(kind, Kind::Igp | Kind::Igp2) { (2, 1 << 1) } else { (8, 1 << 4) };
        self.write(EERD, word << shift | 1);
        for _ in 0..1000 {
            let value = self.read(EERD);
            if value & done != 0 {
                return Some((value >> 16) as u16);
            }
            api::delay_us(10);
        }
        None
    }

    fn init(&mut self, pci: Pci, regs: usize, kind: Kind) -> Result<(), &'static [u8]> {
        self.regs = regs;
        self.write(IMC, 0xFFFF_FFFF); // 割り込みは使わず、自分から見に行く
        self.read(ICR);
        self.write(RCTL, 0);
        self.write(TCTL, 0);
        self.read(STATUS); // 書き込みを反映してからリングを設定する

        // リセットで MAC アドレスが読み直されなかったときのために控えておく
        let (low, high) = (self.read(RAL), self.read(RAH));
        let ich8 = kind == Kind::Ich8;
        match kind {
            Kind::Ich8 => self.reset_ich8(),
            Kind::Pci | Kind::Igp | Kind::Igp2 => self.reset_8254x(pci, kind),
            Kind::E => {}
        }
        if self.read(RAH) & (1 << 31) == 0 && high & (1 << 31) != 0 {
            self.write(RAL, low);
            self.write(RAH, high);
        }
        if ich8 {
            self.init_ich8();
        }

        // リンクを上げる
        const ASDE: u32 = 1 << 5;     // 速度を自動で合わせる
        const SLU: u32 = 1 << 6;      // リンクを上げる
        const LRST: u32 = 1 << 3;     // リンクのリセット
        const ILOS: u32 = 1 << 7;     // 信号の向きを反転
        const FORCE_LINK: u32 = (1 << 11) | (1 << 12); // 速度・全二重設定の固定
        const VME: u32 = 1 << 30;     // VLAN
        const PHY_RST: u32 = 1 << 31; // PHYのリセット
        let link = if ich8 { SLU } else { SLU | ASDE };
        self.write(CTRL, (self.read(CTRL) | link) & !(LRST | ILOS | FORCE_LINK | VME | PHY_RST));
        if matches!(kind, Kind::Igp | Kind::Igp2) {
            self.init_igp(kind);
        }
        if matches!(kind, Kind::Pci | Kind::Igp | Kind::Igp2) {
            self.start_phy()?;
        }

        // MACアドレスは、電源を入れたときにカードが RAL/RAH に読み込んでくれている。なければ EEPROM から読む
        if self.read(RAH) & (1 << 31) == 0 && kind != Kind::Ich8 {
            let mut words = [0u16; 3];
            for (i, word) in words.iter_mut().enumerate() {
                *word = self.read_eeprom(i as u32, kind).ok_or(b"could not read EEPROM".as_slice())?;
            }
            let [a, b, c] = words.map(u16::to_le_bytes);
            self.write(RAL, u32::from_le_bytes([a[0], a[1], b[0], b[1]]));
            self.write(RAH, u32::from_le_bytes([c[0], c[1], 0, 0]) | 1 << 31);
        }
        let low = self.read(RAL);
        let high = self.read(RAH);
        if high & (1 << 31) == 0 {
            return Err(b"has no MAC address"); // 有効な印（AV）がない
        }
        self.mac = [low as u8, (low >> 8) as u8, (low >> 16) as u8, (low >> 24) as u8, high as u8, (high >> 8) as u8];
        if self.mac == [0; 6] || self.mac == [0xFF; 6] || self.mac[0] & 1 != 0 {
            return Err(b"has an invalid MAC address");
        }

        let mta_count = if ich8 { 32 } else { 128 };
        for i in 0..mta_count {
            self.write(MTA + i * 4, 0);
        }

        // 受信の表
        self.rx = api::alloc_dma().ok_or(NO_MEMORY)?;
        alloc_buffers(&mut self.rx_bufs).ok_or(NO_MEMORY)?;
        for i in 0..RX_COUNT {
            unsafe { write_volatile(&raw mut (*self.rx_desc(i)).addr, self.rx_bufs[i] as u64) };
        }
        self.write(RDBAL, self.rx as u32);
        self.write(RDBAH, (self.rx as u64 >> 32) as u32);
        self.write(RDLEN, (RX_COUNT * DESC_SIZE) as u32);
        self.write(RDH, 0);
        self.write(RDT, 0);
        // 送信の表
        self.tx = api::alloc_dma().ok_or(NO_MEMORY)?;
        alloc_buffers(&mut self.tx_bufs).ok_or(NO_MEMORY)?;
        for i in 0..TX_COUNT {
            unsafe { write_volatile(&raw mut (*self.tx_desc(i)).status, DD) }; // 最初は全部空き
        }
        self.write(TDBAL, self.tx as u32);
        self.write(TDBAH, (self.tx as u64 >> 32) as u32);
        self.write(TDLEN, (TX_COUNT * DESC_SIZE) as u32);
        self.write(TDH, 0);
        self.write(TDT, 0);
        let ipgt = if ich8 { 8 } else { 10 };
        self.write(TIPG, ipgt | 8 << 10 | 6 << 20); // フレームの間隔
        self.read(STATUS);

        // 新しいリングを設定してから、DMA と送受信を有効にする
        pci.enable();
        const RX_EN: u32 = 1 << 1;
        const BAM: u32 = 1 << 15;   // ブロードキャストも受け取る
        const SECRC: u32 = 1 << 26; // 末尾のCRCを取り除く
        self.write(RCTL, RX_EN | BAM | SECRC); // バッファの大きさは 2048byte（BSIZE = 0）
        self.write(RDT, (RX_COUNT - 1) as u32);
        const TX_EN: u32 = 1 << 1;
        const PSP: u32 = 1 << 3; // 短いフレームを60byteまで埋める
        const CT: u32 = 0xFF << 4;
        const COLD: u32 = 0x3FF << 12;
        const RTLC: u32 = 1 << 24; // 遅延衝突のあとも送り直す
        if ich8 {
            // ICH8 はリセット後の値（MULR など）を残し、必要なところだけ変える
            self.write(TCTL, (self.read(TCTL) & !(CT | COLD)) | TX_EN | PSP | RTLC | (0x0F << 4) | (0x3F << 12));
        } else {
            self.write(TCTL, TX_EN | PSP | (0x0F << 4) | (0x40 << 12));
        }
        self.read(STATUS);
        Ok(())
    }
}

impl NetDevice for E1000 {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn link_up(&self) -> bool {
        self.read(STATUS) & (1 << 1) != 0
    }

    fn take_frame_counts(&self) -> FrameCounts {
        FrameCounts { good_tx: self.read(GPTC), good_rx: self.read(GPRC) }
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        if frame.len() > BUF_SIZE {
            return false;
        }
        let i = self.tx_next;
        let desc = self.tx_desc(i);
        // 割り込みが止まっている終了処理からも呼ばれるので、空きがなければ失敗を返す
        if unsafe { read_volatile(&raw const (*desc).status) } & DD == 0 {
            return false;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(frame.as_ptr(), self.tx_bufs[i] as *mut u8, frame.len());
            const TX_EOP: u8 = 1 << 0; // フレームの最後
            const IFCS: u8 = 1 << 1;   // CRCを付ける
            const RS: u8 = 1 << 3;     // 終わったら status を書いてもらう
            write_volatile(desc, TxDesc {
                addr: self.tx_bufs[i] as u64,
                length: frame.len() as u16,
                cso: 0,
                cmd: TX_EOP | IFCS | RS,
                status: 0,
                css: 0,
                special: 0,
            });
        }
        compiler_fence(Ordering::Release); // バッファと記述子を書いてから DMA に渡す
        self.tx_next = (i + 1) % TX_COUNT;
        self.write(TDT, self.tx_next as u32); // カードに「ここまで送って」と伝える
        true
    }

    fn recv(&mut self, buf: &mut [u8]) -> Option<usize> {
        for _ in 0..RX_COUNT {
            let i = self.rx_next;
            let desc = self.rx_desc(i);
            let status = unsafe { read_volatile(&raw const (*desc).status) };
            if status & DD == 0 {
                return None; // まだ何も届いていない
            }
            compiler_fence(Ordering::Acquire); // DD を確認してから DMA の結果を読む
            let (length, errors) = unsafe { (read_volatile(&raw const (*desc).length) as usize, read_volatile(&raw const (*desc).errors)) };
            let ok = status & EOP != 0 && errors == 0 && length <= buf.len();
            if ok {
                unsafe { core::ptr::copy_nonoverlapping(self.rx_bufs[i] as *const u8, buf.as_mut_ptr(), length) };
            }
            compiler_fence(Ordering::Release); // コピーを終えてから記述子を返す
            unsafe { write_volatile(&raw mut (*desc).status, 0) };
            self.write(RDT, i as u32); // 読み終わった行をカードに返す
            self.rx_next = (i + 1) % RX_COUNT;
            if ok {
                return Some(length);
            }
        }
        None
    }
}
