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
    fn joined(&self) -> bool;
    fn firmware(&mut self, _op: u64, _arg: u64) -> Result<u64, &'static [u8]> {
        Err(b"no firmware")
    }
    fn power(&mut self) -> Result<(), WifiError>;
    fn scan_channels(&self, _index: usize) -> Option<u32> {
        None
    }
    fn discover(
        &mut self,
        index: usize,
        _packet: &mut [u8],
        ssid: &[u8],
        secured: bool,
    ) -> Result<bool, &'static [u8]>;
    fn prepare(&mut self, ssid: &[u8], password: &[u8]) -> Result<(), WifiError>;
    fn link_info(&self, _field: u64) -> Option<u32> {
        None
    }
    fn link_step(&mut self, step: u8, data: &[u8]) -> Result<(), &'static [u8]>;
    fn request(&mut self, assoc: bool, ms: u64) -> Result<u64, &'static [u8]>;
    fn handshake(&mut self, ms: u64) -> Result<(), WifiError>;
    fn online(&mut self) -> Result<(), &'static [u8]>;
    fn shutdown(&mut self);
    fn disconnect(&mut self);
}

static mut WIFI: Option<&'static mut dyn WifiDevice> = None;
pub fn register_wifi(kind: u8, device: &'static mut dyn WifiDevice, name: &'static [u8]) {
    unsafe {
        KIND = kind;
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

static mut KIND: u8 = 0;

extern "C" fn scan() -> WifiResult {
    WifiResult::new(control(0, &[], &[]))
}
extern "C" fn connect(ssid: Bytes, password: Bytes) -> WifiResult {
    WifiResult::new(control(1, unsafe { ssid.get() }, unsafe { password.get() }))
}
extern "C" fn disconnect() {
    if control(2, &[], &[]).is_err() {
        wifi().disconnect();
    }
}

fn control(action: u8, ssid: &[u8], password: &[u8]) -> Result<(), WifiError> {
    use crate::process;
    let error = WifiError::Device(b"radio controller unavailable");
    let (app, binary, entry) = super::super::host(b"configure").ok_or(error)?;
    let request = [
        unsafe { KIND },
        action,
        super::super::profiles::attempts() as u8,
    ];
    let mut failed = None;
    let mut count = 0;
    let mut finished = false;
    let mut packet = [0u8; 1952];
    let success = process::drive(app, binary, entry, &request, |[op, arg, a, b, c, d]| {
        count += 1;
        if count > 256 || failed.is_some() {
            return None;
        }
        if op == 99 {
            return Some(request[0] as u64);
        }
        // 署名済みホストが組み立てた命令を 16 バイトずつ受け取る。
        let result = match op {
            3 => {
                let found = wifi().discover(arg as usize, &mut packet, ssid, !password.is_empty());
                packet.fill(0);
                found.map(u64::from).map_err(WifiError::Device)
            }
            53 if arg < 51 => wifi()
                .scan_channels(arg as usize)
                .map(u64::from)
                .ok_or(error),
            51 => wifi().link_info(arg).map(u64::from).ok_or(error),
            52 if arg <= 1936 && arg % 16 == 0 => {
                for (dst, value) in packet[arg as usize..].chunks_exact_mut(4).zip([a, b, c, d]) {
                    dst.copy_from_slice(&(value as u32).to_le_bytes());
                }
                Ok(0)
            }
            20..=35 if arg <= packet.len() as u64 => {
                let result = wifi().link_step(op as u8, &packet[..arg as usize]);
                packet.fill(0);
                result.map(|_| 0).map_err(WifiError::Device)
            }
            _ => operation(op, arg, ssid, password),
        };
        match result {
            Ok(value) => {
                if matches!((action, op), (1, 13) | (2, 5) | (0, 3) | (0, 4))
                    || (action == 0 && op == 1 && value == 1)
                {
                    finished = true;
                }
                Some(value)
            }
            Err(reason) => {
                failed = Some(reason);
                None
            }
        }
    });
    if success && finished && failed.is_none() {
        return Ok(());
    }
    if action != 0 || !wifi().joined() {
        wifi().shutdown();
    }
    Err(failed.unwrap_or(error))
}

fn operation(op: u64, arg: u64, ssid: &[u8], password: &[u8]) -> Result<u64, WifiError> {
    use WifiError::Device;
    let w = wifi();
    match op {
        1 => return Ok(w.joined() as u64),
        2 => w.power()?,
        4 => w.shutdown(),
        5 => w.disconnect(),
        6 => return Err(WifiError::NotFound),
        7 => w.prepare(ssid, password)?,
        8 | 9 if arg <= 1000 => return w.request(op == 9, arg).map_err(Device),
        10 => return Err(Device(b"authentication failed")),
        11 => return Err(Device(b"association refused")),
        12 if arg <= 5000 => w.handshake(arg)?,
        13 => w.online().map_err(Device)?,
        40..=50 => return w.firmware(op, arg).map_err(Device),
        _ => return Err(Device(b"invalid radio operation")),
    }
    Ok(0)
}
