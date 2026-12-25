// カーネルとドライバの境界。
// ドライバは USB メモリの system/drivers/ に置くファイルで、起動時にカーネルが、合う機器のあるものだけを読み込む。
//   abi: 両者の間を行き来する関数表
//   api: ドライバがカーネルに頼める用事（ドライバ側だけ）
#![no_std]

pub mod abi;
#[cfg(feature = "module")]
pub mod api;
#[cfg(feature = "module")]
mod device;
pub mod io;
mod pci;
pub mod usage;

#[cfg(feature = "module")]
pub use device::{AcpiDevice, AudioDevice, NetDevice, UsbKeyboard, UsbTouchpad, WifiDevice};
pub use pci::Pci;

// 機器の種類（PCI のクラス・サブクラス・インターフェース）
pub mod class {
    pub const ETHERNET: u32 = 0x02_00_00;
    pub const WIFI: u32 = 0x02_80_00;
    pub const DISPLAY: u32 = 0x03_00_00;
    pub const AC97: u32 = 0x04_01_00;
    pub const HD_AUDIO: u32 = 0x04_03_00;
    pub const ISA_BRIDGE: u32 = 0x06_01_00;
    pub const SIGNAL_PROCESSING: u32 = 0x11_80_00; // Intel の SPI・I2C のコントローラなど
}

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

// ドライバのファイルの先頭に書く。
// class の機器のうち、ids（(ベンダーID, デバイスID) の並び。空なら全部）に当たるものが見つかると、probe が呼ばれる。
// probe は機器を使えるようにして、できたら true を返す。false を返すドライバはメモリから消されるので、何も届け出ていないこと
#[cfg(feature = "module")]
#[macro_export]
macro_rules! driver {
    (class: $class:expr, ids: $ids:expr, probe: $probe:expr $(,)?) => {
        const _: () = {
            const IDS: &[(u16, u16)] = &$ids;

            #[used]
            #[unsafe(link_section = ".kdrv")]
            static HEADER: $crate::abi::Header<{ IDS.len() }> = $crate::abi::Header::new($class, IDS);

            #[unsafe(no_mangle)]
            unsafe extern "C" fn _start(api: &'static $crate::abi::Api, pci: $crate::Pci) -> bool {
                $crate::api::start(api);
                $probe(pci)
            }
        };
    };
}

#[cfg(feature = "module")]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    api::panic()
}

// 32bit 版は Linux 向けのターゲットを借りているので、OS のライブラリにあるはずの関数を用意する
#[cfg(all(feature = "module", target_arch = "x86"))]
#[path = "../../../shared/mem32.rs"]
mod mem32;

#[cfg(all(feature = "module", target_arch = "x86"))]
#[unsafe(no_mangle)]
pub extern "C" fn rust_eh_personality() {}
