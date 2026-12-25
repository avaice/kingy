// PCI の機器1つ。設定のレジスタを読み書きする
use crate::io::{inl, outl};

const CONFIG_ADDRESS: u16 = 0xCF8; // ここに「どの機器の何番目のレジスタか」を書くと
const CONFIG_DATA: u16 = 0xCFC;    // ここから読み書きできる

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct Pci {
    bus: u8,
    device: u8,
    function: u8,
}

impl Pci {
    pub const fn new(bus: u8, device: u8, function: u8) -> Pci {
        Pci { bus, device, function }
    }

    pub fn read(self, offset: u8) -> u32 {
        unsafe {
            outl(CONFIG_ADDRESS, self.address(offset));
            inl(CONFIG_DATA)
        }
    }

    pub fn write(self, offset: u8, value: u32) {
        unsafe {
            outl(CONFIG_ADDRESS, self.address(offset));
            outl(CONFIG_DATA, value);
        }
    }

    fn address(self, offset: u8) -> u32 {
        1 << 31 // 有効
            | (self.bus as u32) << 16
            | (self.device as u32) << 11
            | (self.function as u32) << 8
            | (offset & 0xFC) as u32
    }

    pub fn vendor(self) -> u16 {
        self.read(0x00) as u16
    }

    pub fn device_id(self) -> u16 {
        (self.read(0x00) >> 16) as u16
    }

    // クラス・サブクラス・インターフェース（何の機器か）
    pub fn class(self) -> u32 {
        self.read(0x08) >> 8
    }

    // BAR0: 機器のレジスタが置かれている番地
    pub fn bar0(self) -> usize {
        let low = self.read(0x10);
        let mut addr = (low & !0xF) as u64;
        if (low >> 1) & 0b11 == 0b10 {
            addr |= (self.read(0x14) as u64) << 32; // 64bit の番地
        }
        usize::try_from(addr).unwrap_or(0)
    }

    // BAR が I/O ポートなら、その番号
    pub fn io_bar(self, index: u8) -> Option<u16> {
        let bar = self.read(0x10 + index * 4);
        let port = (bar & 0xFFFC) as u16;
        (bar & 1 != 0 && port != 0).then_some(port)
    }

    // I/O ポートの読み書きと、機器からのメモリ読み書きを許可する
    pub fn enable_io(self) {
        self.write(0x04, (self.read(0x04) & 0xFFFF) | 0b101);
    }

    // レジスタの読み書き（Memory Space）と、機器からのメモリ読み書き（Bus Master）を許可する
    pub fn enable(self) {
        self.write(0x04, (self.read(0x04) & 0xFFFF) | 0b110);
    }

    // 初期化中はレジスタだけを使い、古い記述子への DMA を止めておく
    pub fn enable_memory_only(self) {
        self.write(0x04, ((self.read(0x04) & 0xFFFF) | (1 << 1)) & !(1 << 2));
    }

    pub fn disable_bus_master(self) {
        self.write(0x04, (self.read(0x04) & 0xFFFF) & !(1 << 2));
    }

    // 機能の一覧（Capabilities）から、番号が id のものを探して、その位置を返す
    pub fn capability(self, id: u8) -> Option<u8> {
        if self.read(0x04) & 1 << 20 == 0 {
            return None; // 一覧がない
        }
        let mut at = self.read(0x34) as u8 & 0xFC;
        for _ in 0..48 {
            if at == 0 {
                return None;
            }
            let head = self.read(at);
            if head as u8 == id {
                return Some(at);
            }
            at = (head >> 8) as u8 & 0xFC;
        }
        None
    }
}
