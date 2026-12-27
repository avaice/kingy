#![no_std]
pub mod abi;
pub mod io;
mod pci;
pub mod usage;
pub use pci::Pci;

#[repr(C)]
pub struct FrameCounts {
    pub good_tx: u32,
    pub good_rx: u32,
}

#[derive(Clone, Copy, PartialEq)]
pub enum WifiError {
    NoFirmware, // 機器はあるが、ファームウェアのファイルがない
    NotFound,   // ネットワークが見つからない
    Password,
    Device(&'static [u8]), // 機器がうまく動かない。理由はログに書く
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Network {
    pub ssid: [u8; 32],
    pub ssid_len: usize,
    pub signal: i32, // dBm
    pub security: Security,
}

impl Network {
    pub const EMPTY: Network = Network { ssid: [0; 32], ssid_len: 0, signal: 0, security: Security::Open };

    pub fn ssid(&self) -> &[u8] {
        &self.ssid[..self.ssid_len]
    }
}

#[repr(u32)]
#[derive(Clone, Copy, PartialEq)]
pub enum Security {
    Open,
    Password,
    Unsupported,
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub struct Volume {
    pub level: usize,
    pub max: usize,
    pub muted: bool,
}

// 明るさを変えられるもの
#[repr(u32)]
#[derive(Clone, Copy, PartialEq)]
pub enum Light {
    Screen,
    Keys, // キーボードバックライト
}

impl Light {
    pub const COUNT: usize = 2;
}

pub mod class {
    pub const ETHERNET: u32 = 0x02_00_00;
    pub const WIFI: u32 = 0x02_80_00;
    pub const DISPLAY: u32 = 0x03_00_00;
    pub const AC97: u32 = 0x04_01_00;
    pub const HD_AUDIO: u32 = 0x04_03_00;
    pub const ISA_BRIDGE: u32 = 0x06_01_00;
    pub const SIGNAL_PROCESSING: u32 = 0x11_80_00; // Intel の SPI・I2C のコントローラなど
}
