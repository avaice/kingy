use crate::{disk, launcher, lock};
pub use crate::{
    entropy::random,
    memory::{alloc as alloc_dma, alloc_contiguous as alloc_dma_pages},
    net::wifi::found as found_network,
    paging::map_mmio,
    process::{free_pages as free_dma_pages, rest},
    timer::{delay_us, ticks as now},
};
use driver::abi::{Bytes, NetOps, WifiOps, WifiResult};
use driver::{FrameCounts, WifiError};
pub fn unmasked<T>(f: impl FnOnce() -> T) -> T {
    lock::leave();
    let result = f();
    lock::enter();
    result
}
pub fn read_file(path: &[u8], buf: &mut [u8]) -> Option<usize> {
    let fs = launcher::fs()?;
    disk::locked(|| {
        let entry = fs
            .open(path)
            .filter(|entry| !entry.dir && entry.size as usize <= buf.len())?;
        fs.read_into(&entry, buf)
    })
}
pub enum LogPart<'a> {
    Text(&'a [u8]),
    Number(u64),
    Hex(u64),
}

// parts をつなげて、ログに1行書く
pub fn log(parts: &[LogPart]) {
    let mut line = [0u8; 256];
    let mut len = 0;
    let mut push = |bytes: &[u8]| {
        let end = line.len().min(len + bytes.len());
        line[len..end].copy_from_slice(&bytes[..end - len]);
        len = end;
    };
    for part in parts {
        let (mut n, base) = match part {
            LogPart::Text(text) => {
                push(text);
                continue;
            }
            LogPart::Number(n) => (*n, 10),
            LogPart::Hex(n) => {
                push(b"0x");
                (*n, 16)
            }
        };
        let mut digits = [0u8; 20];
        let mut at = digits.len();
        loop {
            at -= 1;
            digits[at] = b"0123456789ABCDEF"[(n % base) as usize];
            n /= base;
            if n == 0 {
                break;
            }
        }
        push(&digits[at..]);
    }
    crate::log::text(&line[..len]);
}

pub trait NetDevice {
    fn mac(&self) -> [u8; 6];
    fn link_up(&self) -> bool;
    fn take_frame_counts(&self) -> FrameCounts;
    fn send(&mut self, frame: &[u8]) -> bool;
    fn recv(&mut self, buf: &mut [u8]) -> Option<usize>; // 届いていなければ None
}

pub trait WifiDevice: NetDevice {
    // まわりのネットワークを探して、見つけるたびに api::found_network を呼ぶ。つながっていたら、つながったまま探す
    fn scan(&mut self) -> Result<(), WifiError>;
    // つなぐ。前につないでいたネットワークからは離れる
    fn connect(&mut self, ssid: &[u8], password: &[u8]) -> Result<(), WifiError>;
    fn disconnect(&mut self);
}

static mut WIFI: Option<&'static mut dyn WifiDevice> = None;
pub fn register_wifi(device: &'static mut dyn WifiDevice, name: &'static [u8]) {
    unsafe {
        WIFI = Some(device);
    }
    crate::net::wifi::register(&WIFI_OPS, name)
}
fn wifi() -> &'static mut dyn WifiDevice {
    unsafe { (*(&raw mut WIFI)).as_deref_mut().unwrap() }
}
static WIFI_OPS: WifiOps = WifiOps::new(
    NetOps::new(mac, link_up, take_frame_counts, send, recv),
    scan,
    connect,
    disconnect,
);
extern "C" fn mac(out: &mut [u8; 6]) {
    *out = wifi().mac();
}

extern "C" fn link_up() -> bool {
    wifi().link_up()
}

extern "C" fn take_frame_counts(out: &mut FrameCounts) {
    *out = wifi().take_frame_counts();
}

extern "C" fn send(frame: Bytes) -> bool {
    wifi().send(unsafe { frame.get() })
}

extern "C" fn recv(buf: *mut u8, size: usize) -> isize {
    let buf = unsafe { core::slice::from_raw_parts_mut(buf, size) };
    wifi().recv(buf).map_or(-1, |len| len as isize)
}

extern "C" fn scan() -> WifiResult {
    WifiResult::new(wifi().scan())
}

extern "C" fn connect(ssid: Bytes, password: Bytes) -> WifiResult {
    WifiResult::new(wifi().connect(unsafe { ssid.get() }, unsafe { password.get() }))
}

extern "C" fn disconnect() {
    wifi().disconnect();
}
