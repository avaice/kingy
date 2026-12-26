// ドライバに渡す関数表。ドライバはここ以外からカーネルを触らない（それぞれの意味は crates/driver の api.rs を参照）
use crate::{acpi, audio, disk, display, entropy, hid, launcher, light, lock, log, memory, mouse, net, paging, power, process, timer, touchpad, usb_keyboard::{self, Keys}, usb_touchpad};
use ::touchpad::{Frame, Size};
use driver::abi::{AcpiNode, AcpiOps, Api, AudioOps, Bytes, NetOps, UsbKeyboardOps, UsbTouchpadOps, WifiOps};
use driver::{Light, Network, Volume};

pub static API: Api = Api {
    map_mmio,
    alloc_dma,
    alloc_dma_pages,
    free_dma_pages,
    read_file,
    random,
    now,
    rest,
    lock,
    unlock,
    delay_us,
    log,
    panic,
    video_memory,
    register_panel,
    register_net,
    register_wifi,
    found_network,
    register_audio,
    register_volume,
    register_light,
    register_sleep,
    register_usb_keyboard,
    register_usb_touchpad,
    register_acpi,
    acpi_call,
    acpi_event,
    clear_acpi_event,
    keys,
    start_touchpad,
    touchpad: touchpad_frame,
};

extern "C" fn map_mmio(addr: usize, size: usize) -> usize {
    paging::map_mmio(addr, size).unwrap_or(0)
}

extern "C" fn alloc_dma() -> usize {
    memory::alloc().unwrap_or(0)
}

extern "C" fn alloc_dma_pages(count: usize) -> usize {
    memory::alloc_contiguous(count).unwrap_or(0)
}

extern "C" fn free_dma_pages(addr: usize, count: usize) {
    for page in 0..count {
        memory::free(addr + page * memory::PAGE_SIZE);
    }
}

extern "C" fn read_file(path: Bytes, buf: *mut u8, size: usize) -> isize {
    let (path, buf) = unsafe { (path.get(), core::slice::from_raw_parts_mut(buf, size)) };
    let read = launcher::fs().and_then(|fs| {
        disk::locked(|| {
            let entry = fs.open(path).filter(|entry| !entry.dir && entry.size as usize <= buf.len())?;
            fs.read_into(&entry, buf)
        })
    });
    read.map_or(-1, |len| len as isize)
}

extern "C" fn random(out: &mut [u8; 32]) {
    *out = entropy::random();
}

extern "C" fn now() -> u64 {
    timer::ticks()
}

extern "C" fn rest() {
    process::rest();
}

extern "C" fn lock() {
    lock::enter();
}

extern "C" fn unlock() {
    lock::leave();
}

extern "C" fn delay_us(us: u64) {
    timer::delay_us(us);
}

extern "C" fn log(line: Bytes) {
    log::text(unsafe { line.get() });
}

extern "C" fn panic() -> ! {
    panic!()
}

extern "C" fn video_memory() -> usize {
    display::video_memory()
}

extern "C" fn register_panel(width: u16, height: u16, pitch: u16, enable: extern "C" fn() -> bool) {
    display::register_panel(width, height, pitch, enable);
}

// 名前はドライバのメモリにある。届け出たドライバはメモリに残り続ける
extern "C" fn register_net(ops: &'static NetOps, name: Bytes) {
    net::register(ops, unsafe { name.get() });
}

extern "C" fn register_wifi(ops: &'static WifiOps, name: Bytes) {
    net::wifi::register(ops, unsafe { name.get() });
}

extern "C" fn found_network(network: &Network) {
    net::wifi::found(*network);
}

extern "C" fn register_audio(ops: &'static AudioOps, name: Bytes) {
    audio::register(ops, unsafe { name.get() });
}

static mut READ_VOLUME: Option<extern "C" fn(&mut Volume) -> bool> = None;

fn read_volume() -> Option<Volume> {
    let mut volume = Volume { level: 0, max: 0, muted: false };
    (unsafe { READ_VOLUME }?)(&mut volume).then_some(volume)
}

extern "C" fn register_volume(read: extern "C" fn(&mut Volume) -> bool) {
    unsafe { READ_VOLUME = Some(read) };
    audio::register_volume(read_volume);
}

extern "C" fn register_light(light: Light, change: extern "C" fn(light: Light, change: isize)) {
    light::register(light, change);
}

extern "C" fn register_sleep(change: extern "C" fn(asleep: bool)) {
    power::register(change);
}

extern "C" fn register_usb_keyboard(ops: &'static UsbKeyboardOps) {
    hid::register(ops);
}

extern "C" fn register_usb_touchpad(ops: &'static UsbTouchpadOps) {
    usb_touchpad::register(ops);
}

extern "C" fn register_acpi(id: &[u8; 7], ops: &'static AcpiOps) {
    acpi::register(id, ops);
}

extern "C" fn acpi_call(node: AcpiNode, name: &[u8; 4], argument: Option<&u64>, out: &mut u64) -> bool {
    acpi::driver_call(node, name, argument.copied()).map(|value| *out = value).is_some()
}

extern "C" fn acpi_event(number: u32) -> bool {
    acpi::event(number)
}

extern "C" fn clear_acpi_event(number: u32) {
    acpi::clear_event(number);
}

extern "C" fn keys(report: &[u8; 8]) {
    static mut KEYS: Keys = Keys::NONE;
    usb_keyboard::report(unsafe { &mut *(&raw mut KEYS) }, report);
}

extern "C" fn start_touchpad(size: &Size) {
    touchpad::start(mouse::connect(), *size);
}

extern "C" fn touchpad_frame(frame: &Frame) {
    touchpad::frame(frame);
}
