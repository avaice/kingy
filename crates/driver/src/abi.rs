// カーネルとドライバの間を行き来するもの。
// 別々にコンパイルしたバイナリどうしなので、並びの決まった形（repr(C)）と extern "C" の関数だけを使う
use crate::{FrameCounts, Light, Network, Pci, Volume, WifiError};
use touchpad::{Frame, Size};

// ここにあるものの並びや意味を変えたら増やす。合わないドライバは読み込まれない
pub const VERSION: u32 = 5;

pub const MAGIC: [u8; 4] = *b"KDRV";

// ドライバの先頭に置く見出し（driver! が作る）。tools/pack_driver.py が読んで、ファイルの先頭に書く
#[repr(C)]
pub struct Header<const N: usize> {
    magic: [u8; 4],
    version: u32,
    class: u32,
    id_count: u32,
    ids: [[u16; 2]; N],
}

impl<const N: usize> Header<N> {
    pub const fn new(class: u32, ids: &[(u16, u16)]) -> Self {
        let mut list = [[0; 2]; N];
        let mut i = 0;
        while i < N {
            list[i] = [ids[i].0, ids[i].1];
            i += 1;
        }
        Header { magic: MAGIC, version: VERSION, class, id_count: N as u32, ids: list }
    }
}

// ドライバの入口。機器を使えるようにできたら true
pub type Entry = unsafe extern "C" fn(api: &'static Api, pci: Pci) -> bool;

// &[u8] の代わり
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Bytes {
    ptr: *const u8,
    len: usize,
}

impl Bytes {
    pub fn new(bytes: &[u8]) -> Bytes {
        Bytes { ptr: bytes.as_ptr(), len: bytes.len() }
    }

    // 作ったときの &[u8] が生きている間だけ使える
    pub unsafe fn get<'a>(self) -> &'a [u8] {
        unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
    }
}

// カーネルがドライバに渡す関数表。意味は api.rs の同じ名前の関数を参照
#[repr(C)]
pub struct Api {
    pub map_mmio: extern "C" fn(addr: usize, size: usize) -> usize, // 失敗は 0
    pub alloc_dma: extern "C" fn() -> usize,                        // 失敗は 0
    pub alloc_dma_pages: extern "C" fn(count: usize) -> usize,      // 失敗は 0
    pub free_dma_pages: extern "C" fn(addr: usize, count: usize),
    pub read_file: extern "C" fn(path: Bytes, buf: *mut u8, size: usize) -> isize, // 失敗は負
    pub random: extern "C" fn(out: &mut [u8; 32]),
    pub now: extern "C" fn() -> u64,
    pub rest: extern "C" fn(),
    pub lock: extern "C" fn(),
    pub unlock: extern "C" fn(),
    pub delay_us: extern "C" fn(us: u64),
    pub log: extern "C" fn(line: Bytes),
    pub panic: extern "C" fn() -> !,
    pub video_memory: extern "C" fn() -> usize,
    pub register_panel: extern "C" fn(width: u16, height: u16, pitch: u16, enable: extern "C" fn() -> bool),
    pub register_net: extern "C" fn(ops: &'static NetOps, name: Bytes),
    pub register_wifi: extern "C" fn(ops: &'static WifiOps, name: Bytes),
    pub found_network: extern "C" fn(network: &Network),
    pub register_audio: extern "C" fn(ops: &'static AudioOps, name: Bytes),
    pub register_volume: extern "C" fn(read: extern "C" fn(out: &mut Volume) -> bool),
    pub register_light: extern "C" fn(light: Light, change: extern "C" fn(light: Light, change: isize)),
    pub register_sleep: extern "C" fn(change: extern "C" fn(asleep: bool)),
    pub register_usb_keyboard: extern "C" fn(ops: &'static UsbKeyboardOps),
    pub register_usb_touchpad: extern "C" fn(ops: &'static UsbTouchpadOps),
    pub register_acpi: extern "C" fn(id: &[u8; 7], ops: &'static AcpiOps),
    pub acpi_call: extern "C" fn(node: AcpiNode, name: &[u8; 4], argument: Option<&u64>, out: &mut u64) -> bool,
    pub acpi_event: extern "C" fn(number: u32) -> bool,
    pub clear_acpi_event: extern "C" fn(number: u32),
    pub keys: extern "C" fn(report: &[u8; 8]),
    pub start_touchpad: extern "C" fn(size: &Size),
    pub touchpad: extern "C" fn(frame: &Frame),
}

// ACPI の表にある機器
#[repr(transparent)]
#[derive(Clone, Copy, PartialEq)]
pub struct AcpiNode(pub u16);

// ドライバがカーネルに渡す関数表。それぞれ NetDevice・WifiDevice・AudioDevice の同じ名前の関数にあたる
#[repr(C)]
pub struct NetOps {
    pub(crate) mac: extern "C" fn(out: &mut [u8; 6]),
    pub(crate) link_up: extern "C" fn() -> bool,
    pub(crate) take_frame_counts: extern "C" fn(out: &mut FrameCounts),
    pub(crate) send: extern "C" fn(frame: Bytes) -> bool,
    pub(crate) recv: extern "C" fn(buf: *mut u8, size: usize) -> isize, // 届いていなければ負
}

#[repr(C)]
pub struct WifiOps {
    pub(crate) net: NetOps,
    pub(crate) scan: extern "C" fn() -> WifiResult,
    pub(crate) connect: extern "C" fn(ssid: Bytes, password: Bytes) -> WifiResult,
    pub(crate) disconnect: extern "C" fn(),
}

// Result<(), WifiError> の代わり
#[repr(C)]
pub struct WifiResult {
    code: u32,     // 0 = うまくいった。あとは WifiError の順に 1〜
    reason: Bytes, // WifiError::Device の理由
}

#[repr(C)]
pub struct AudioOps {
    pub(crate) buffer: extern "C" fn(len: &mut usize) -> *mut u8,
    pub(crate) position: extern "C" fn() -> usize,
    pub(crate) set_volume: extern "C" fn(level: usize, max: usize),
}

#[repr(C)]
pub struct UsbKeyboardOps {
    pub(crate) supports: extern "C" fn(vendor: u16, product: u16) -> bool,
    pub(crate) open: extern "C" fn(descriptor: Bytes) -> bool,
    pub(crate) keys: extern "C" fn(report: Bytes, out: &mut [u8; 8]) -> bool,
}

#[repr(C)]
pub struct UsbTouchpadOps {
    pub(crate) supports: extern "C" fn(vendor: u16, product: u16) -> bool,
    pub(crate) pad: extern "C" fn(size: &mut Size) -> u8,
    pub(crate) wait: extern "C" fn(tries: usize) -> i64, // もう試さないなら負
    pub(crate) switch: extern "C" fn(control: &mut Control) -> bool,
    pub(crate) fingers: extern "C" fn(report: Bytes, out: &mut Frame) -> bool,
}

#[repr(C)]
pub struct AcpiOps {
    pub(crate) found: extern "C" fn(node: AcpiNode, parent: u32) -> bool,
    pub(crate) tick: extern "C" fn(),
}

// USB の機器に、制御用のリクエストを送る口。カーネルが作ってドライバに貸す
#[repr(C)]
pub struct Control {
    context: *mut (),
    buffer: *mut u8, // やりとりに使う1ページ
    request: unsafe extern "C" fn(context: *mut (), request_type: u8, request: u8, value: u16, index: u16, length: u16) -> bool,
}

impl Control {
    // request は、context を渡して呼ばれる。どちらも buffer も、Control がある間は使えること
    pub unsafe fn new(context: *mut (), buffer: *mut u8, request: unsafe extern "C" fn(*mut (), u8, u8, u16, u16, u16) -> bool) -> Control {
        Control { context, buffer, request }
    }

    // data を送る（request_type の 0x80 が立っていたら、data に受け取る）
    pub fn send(&mut self, request_type: u8, request: u8, value: u16, index: u16, data: &mut [u8]) -> Option<()> {
        const PAGE: usize = 4096;
        if data.len() > PAGE {
            return None;
        }
        unsafe {
            if request_type & 0x80 == 0 {
                core::ptr::copy_nonoverlapping(data.as_ptr(), self.buffer, data.len());
            }
            if !(self.request)(self.context, request_type, request, value, index, data.len() as u16) {
                return None;
            }
            if request_type & 0x80 != 0 {
                core::ptr::copy_nonoverlapping(self.buffer, data.as_mut_ptr(), data.len());
            }
        }
        Some(())
    }
}

// ここから下は、カーネルがドライバを呼ぶための関数

impl UsbKeyboardOps {
    pub fn supports(&self, vendor: u16, product: u16) -> bool {
        (self.supports)(vendor, product)
    }

    pub fn open(&self, descriptor: &[u8]) -> bool {
        (self.open)(Bytes::new(descriptor))
    }

    pub fn keys(&self, report: &[u8]) -> Option<[u8; 8]> {
        let mut out = [0; 8];
        (self.keys)(Bytes::new(report), &mut out).then_some(out)
    }
}

impl UsbTouchpadOps {
    pub fn supports(&self, vendor: u16, product: u16) -> bool {
        (self.supports)(vendor, product)
    }

    pub fn pad(&self) -> (u8, Size) {
        let mut size = Size { width: 0, height: 0 };
        let endpoint = (self.pad)(&mut size);
        (endpoint, size)
    }

    pub fn wait(&self, tries: usize) -> Option<u64> {
        (self.wait)(tries).try_into().ok()
    }

    pub fn switch(&self, control: &mut Control) -> bool {
        (self.switch)(control)
    }

    pub fn fingers(&self, report: &[u8]) -> Option<Frame> {
        let mut out = Frame::new(false);
        (self.fingers)(Bytes::new(report), &mut out).then_some(out)
    }
}

impl AcpiOps {
    pub fn found(&self, node: AcpiNode, parent: u32) -> bool {
        (self.found)(node, parent)
    }

    pub fn tick(&self) {
        (self.tick)();
    }
}

impl NetOps {
    pub const fn new(mac: extern "C" fn(&mut [u8;6]), link_up: extern "C" fn() -> bool, take_frame_counts: extern "C" fn(&mut FrameCounts), send: extern "C" fn(Bytes) -> bool, recv: extern "C" fn(*mut u8,usize) -> isize) -> Self {
        Self {mac, link_up, take_frame_counts, send, recv}
    }

    pub fn mac(&self) -> [u8; 6] {
        let mut mac = [0; 6];
        (self.mac)(&mut mac);
        mac
    }

    pub fn link_up(&self) -> bool {
        (self.link_up)()
    }

    pub fn take_frame_counts(&self) -> FrameCounts {
        let mut counts = FrameCounts { good_tx: 0, good_rx: 0 };
        (self.take_frame_counts)(&mut counts);
        counts
    }

    pub fn send(&self, frame: &[u8]) -> bool {
        (self.send)(Bytes::new(frame))
    }

    pub fn recv(&self, buf: &mut [u8]) -> Option<usize> {
        usize::try_from((self.recv)(buf.as_mut_ptr(), buf.len())).ok()
    }
}

impl WifiOps {
    // 無線LANを、LANの機器として使うための関数表
    pub fn net(&'static self) -> &'static NetOps {
        &self.net
    }

    pub fn scan(&self) -> Result<(), WifiError> {
        (self.scan)().get()
    }

    pub fn connect(&self, ssid: &[u8], password: &[u8]) -> Result<(), WifiError> {
        (self.connect)(Bytes::new(ssid), Bytes::new(password)).get()
    }

    pub fn disconnect(&self) {
        (self.disconnect)()
    }
}

impl WifiResult {
    pub fn new(result: Result<(), WifiError>) -> WifiResult {
        let (code, reason): (u32, &[u8]) = match result {
            Ok(()) => (0, b""),
            Err(WifiError::NoFirmware) => (1, b""),
            Err(WifiError::NotFound) => (2, b""),
            Err(WifiError::Password) => (3, b""),
            Err(WifiError::Device(reason)) => (4, reason),
        };
        WifiResult { code, reason: Bytes::new(reason) }
    }

    fn get(&self) -> Result<(), WifiError> {
        Err(match self.code {
            0 => return Ok(()),
            1 => WifiError::NoFirmware,
            2 => WifiError::NotFound,
            3 => WifiError::Password,
            _ => WifiError::Device(unsafe { self.reason.get() }), // ドライバはメモリに残り続けるので、理由の文字も残る
        })
    }
}

impl AudioOps {
    pub const fn new(buffer: extern "C" fn(&mut usize) -> *mut u8, position: extern "C" fn() -> usize, set_volume: extern "C" fn(usize, usize)) -> Self {
        Self { buffer, position, set_volume }
    }

    pub fn buffer(&self) -> &'static mut [u8] {
        let mut len = 0;
        let buffer = (self.buffer)(&mut len);
        unsafe { core::slice::from_raw_parts_mut(buffer, len) }
    }

    pub fn position(&self) -> usize {
        (self.position)()
    }

    pub fn set_volume(&self, level: usize, max: usize) {
        (self.set_volume)(level, max)
    }
}
