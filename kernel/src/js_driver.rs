// 署名を確かめた JS ホストに、機種ごとの処理を組み立ててもらう。
// ホストの終了後に使う値はカーネルに写す。ユーザー空間のポインタを持ち越さない。
mod codec;
mod ethernet;
mod input;
mod linked;
mod pcm;
pub mod profiles;
mod radio;
mod spi;
use crate::{audio, display, launcher, lock, log, paging, pci, power, process, update, user};
use driver::{
    Volume,
    io::{inb, outb},
};

pub fn boot() {
    if lock::with(start).is_none() {
        log::text(b"js: setup failed");
    }
}

// launcher::read の共有領域は別のタスクがアプリを読むと再利用される。
// 複数のプローブと起動後の処理には、検証した同じイメージを使い続ける。
static mut HOST: Option<&'static [u8]> = None;
pub fn image() -> Option<&'static [u8]> {
    unsafe { HOST }
}
fn host(entry: &[u8]) -> Option<(usize, &'static [u8], usize)> {
    let app = launcher::index(b"driverhost")?;
    let binary = image()?;
    let (entry, 0) = user::connector(binary, entry)? else {
        return None;
    };
    Some((app, binary, entry))
}

fn start() -> Option<()> {
    use crate::memory;
    let app = launcher::index(b"driverhost")?;
    let file = launcher::read(b"driverhost")?;
    if file.is_empty() {
        return None;
    }
    let pages = file.len().div_ceil(memory::PAGE_SIZE);
    let addr = memory::alloc_contiguous(pages)?;
    let copy = unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, file.len()) };
    copy.copy_from_slice(file);
    let Some(binary) = update::verified_host(copy) else {
        process::free_pages(addr, pages);
        return None;
    };
    unsafe {
        HOST = Some(binary);
    }
    configure(app, binary, &[1, 3, 50, 55, 20, 60, 30, 40, 70, 71])
}

// インストーラーはランチャーを起動しない。キーボード用の設定だけを読み込む。
#[cfg(feature = "installer")]
pub fn installer(fs: &crate::fat32::Fat32) -> Option<()> {
    use crate::{memory, process};
    let file = fs
        .open(b"apps/driverhost")
        .filter(|e| !e.dir && e.size > 0 && e.size as usize <= user::APP_SIZE)?;
    let len = file.size as usize;
    let pages = len.div_ceil(memory::PAGE_SIZE);
    let addr = memory::alloc_contiguous(pages)?;
    let bytes = unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, len) };
    let result = fs
        .read_file(&file, bytes)
        .and_then(|_| update::verified_host(bytes))
        .and_then(|binary| lock::with(|| configure(usize::MAX, binary, &[55])));
    process::free_pages(addr, pages);
    result
}

fn configure(app: usize, binary: &[u8], mode: &[u8]) -> Option<()> {
    let (entry, 0) = user::connector(binary, b"configure")? else {
        return None;
    };
    lock::with(|| {
        let mut ok = true;
        for &kind in mode {
            let success = process::drive(app, binary, entry, &[kind], |args| setup(kind, args));
            if !success {
                log::line(&[
                    log::Part::Text(b"js: failed probe "),
                    log::Part::Number(kind as u64),
                ]);
                ok = false;
            }
            match kind {
                20 => pcm::finish(success),
                30 => ethernet::finish(success),
                40 => linked::finish(success),
                60 => codec::finish(success),
                70 | 71 => radio::finish(success),
                50 if success => input::finish(),
                55 if success => spi::finish(),
                1 if success && unsafe { EC_ENABLED } => audio::register_volume(volume),
                3 if success => {
                    let p = unsafe { PANEL };
                    if p.power.is_some() {
                        power::register(sleep);
                        if let Some((w, h, pitch)) = p.mode {
                            display::register_panel(w, h, pitch, enable);
                        }
                    }
                }
                _ => {}
            }
        }
        if mode.len() > 1 {
            profiles::boot(app, binary);
        }
        if !ok {
            return None;
        }
        log::text(b"js: configured");
        Some(())
    })
}

// EC の 1 バイトで決まる音量。変換表は JS で作る。
static mut VOLUMES: [Option<Volume>; 256] = [None; 256];
static mut EC_REGISTER: u8 = 0;
static mut EC_ENABLED: bool = false;

fn volume() -> Option<Volume> {
    if crate::acpi::ec_busy() {
        return None;
    }
    let wait = |mask: u8, want: u8| (0..5000).any(|_| unsafe { inb(0x66) } & mask == want);
    unsafe {
        if !wait(2, 0) {
            return None;
        }
        outb(0x66, 0x80);
        if !wait(2, 0) {
            return None;
        }
        outb(0x62, EC_REGISTER);
        if !wait(1, 1) {
            return None;
        }
        VOLUMES[inb(0x62) as usize]
    }
}

#[derive(Clone, Copy)]
struct Register(usize);
impl Register {
    fn read(self) -> u32 {
        unsafe { (self.0 as *const u32).read_volatile() }
    }
    fn write(self, n: u32) {
        unsafe { (self.0 as *mut u32).write_volatile(n) }
    }
}
#[derive(Clone, Copy)]
struct Panel {
    base: usize,
    len: usize,
    power: Option<(Register, u32)>,
    saved: u32,
    mode: Option<(u16, u16, u16)>,
    // 書き換え前に、プローブ時の前提がまだ成り立つか確認する。
    checks: [Option<(Register, u32, u32)>; 16],
    writes: [Option<(Register, u32, u32)>; 16],
}
impl Panel {
    fn register(&self, offset: usize) -> Option<Register> {
        (offset % 4 == 0 && offset.checked_add(4)? <= self.len)
            .then(|| Register(self.base + offset))
    }
}
static mut PANEL: Panel = Panel {
    base: 0,
    len: 0,
    power: None,
    saved: 0,
    mode: None,
    checks: [None; 16],
    writes: [None; 16],
};

extern "C" fn sleep(asleep: bool) {
    let p = unsafe { &mut *(&raw mut PANEL) };
    if let Some((reg, mask)) = p.power {
        let value = reg.read();
        if asleep {
            p.saved = value & mask;
            reg.write(value & !mask);
        } else if p.saved != 0 {
            reg.write(value | p.saved);
        }
    }
}

extern "C" fn enable() -> bool {
    let p = unsafe { &*(&raw const PANEL) };
    for &(reg, mask, expected) in p.checks.iter().flatten() {
        if reg.read() & mask != expected {
            return false;
        }
    }
    for &(reg, mask, value) in p.writes.iter().flatten() {
        reg.write((reg.read() & !mask) | (value & mask));
    }
    true
}

fn setup(kind: u8, [op, index, a, b, c, d]: [u64; 6]) -> Option<u64> {
    if kind == 70 && (81..=83).contains(&op) {
        return radio::setup([op, index, a, b, c, d]);
    }
    if kind == 40 && op == 80 {
        return linked::setup([op, index, a, b, c, d]);
    }
    let allowed = match kind {
        1 => 1..=2,
        3 => 3..=9,
        20 => 20..=28,
        30 => 30..=39,
        40 => 40..=49,
        50 => 50..=54,
        55 => 55..=59,
        60 => 60..=69,
        70 | 71 => 70..=79,
        _ => return None,
    };
    if op == 99 {
        return Some(kind as u64);
    }
    if op != 0 && !allowed.contains(&op) {
        return None;
    }
    if (70..=79).contains(&op) {
        return radio::setup([op, index, a, b, c, d]);
    }
    if (60..=69).contains(&op) {
        return codec::setup([op, index, a, b, c, d]);
    }
    if (50..=54).contains(&op) {
        return input::setup([op, index, a, b, c, d]);
    }
    if (55..=59).contains(&op) {
        return spi::setup([op, index, a, b, c, d]);
    }
    if (40..=49).contains(&op) {
        return linked::setup([op, index, a, b, c, d]);
    }
    if (30..=39).contains(&op) {
        return ethernet::setup([op, index, a, b, c, d]);
    }
    if (20..=28).contains(&op) {
        return pcm::setup([op, index, a, b, c, d]);
    }
    let index = usize::try_from(index).ok()?;
    let a = usize::try_from(a).ok()?;
    let p = unsafe { &mut *(&raw mut PANEL) };
    match op {
        0 if matches!(a, 0x0c | 0x2c | 0x40) => {
            return Some(pci::function(index)?.read(a as u8) as u64);
        }
        1 if index < 256 && a <= b as usize && (1..=255).contains(&b) => unsafe {
            VOLUMES[index] = Some(Volume {
                level: a,
                max: b as usize,
                muted: c != 0,
            });
        },
        2 if index < 256 => unsafe {
            EC_REGISTER = index as u8;
            EC_ENABLED = volume().is_some();
            return Some(EC_ENABLED as u64);
        },
        3 if p.power.is_none() && (4..=1 << 20).contains(&a) => {
            let device = pci::function(index)?;
            if device.class() >> 16 != 3 || device.read(0x10) & 1 != 0 {
                return None;
            }
            p.base = paging::map_mmio(device.bar0(), a)?;
            p.len = a;
        }
        4 => return Some(p.register(index)?.read() as u64),
        5 => p.power = Some((p.register(index)?, a as u32)),
        6 | 7 => {
            let reg = p.register(index)?;
            let slots = if op == 6 {
                &mut p.checks
            } else {
                &mut p.writes
            };
            *slots.iter_mut().find(|s| s.is_none())? = Some((reg, a as u32, b as u32));
        }
        8 if index > 0
            && a > 0
            && index <= 4096
            && a <= 4096
            && b >= index as u64 * 4
            && b * a as u64 <= display::video_memory() as u64 =>
        {
            p.mode = Some((index as u16, a as u16, u16::try_from(b).ok()?));
        }
        9 => return Some(display::video_memory() as u64),
        _ => return None,
    }
    Some(0)
}
