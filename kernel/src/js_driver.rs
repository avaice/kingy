// 署名を確かめた JS ホストに、機種ごとの処理を組み立ててもらう。
// ホストの終了後に使う値はカーネルに写す。ユーザー空間のポインタを持ち越さない。
mod codec;
mod ethernet;
mod input;
mod linked;
mod pcm;
mod spi;
use crate::{audio, display, launcher, lock, log, paging, pci, power, process, update, user};
use driver::{
    Volume,
    io::{inb, outb},
};

pub fn boot() {
    let success = lock::with(start).is_some();
    lock::with(|| {
        pcm::finish(success);
        codec::finish(success);
        ethernet::finish(success);
        linked::finish(success);
    });
    if !success {
        log::text(b"js: setup failed");
    }
}

fn start() -> Option<()> {
    let app = launcher::index(b"driverhost")?;
    configure(app, launcher::read(b"driverhost")?, b"desktop")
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
        .and_then(|_| lock::with(|| configure(usize::MAX, bytes, b"installer")));
    process::free_pages(addr, pages);
    result
}

fn configure(app: usize, file: &[u8], mode: &[u8]) -> Option<()> {
    let binary = update::verified_host(file)?;
    let (entry, 0) = user::connector(binary, b"configure")? else {
        return None;
    };
    lock::with(|| {
        process::call(app, binary, entry, 0, &[mode], 0, 0)?;
        input::finish();
        spi::finish();
        if unsafe { EC_ENABLED } {
            audio::register_volume(volume);
        }
        let p = unsafe { PANEL };
        if p.power.is_some() {
            power::register(sleep);
            if let Some((w, h, pitch)) = p.mode {
                display::register_panel(w, h, pitch, enable);
            }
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

pub fn setup([op, index, a, b, c, d]: [u64; 6]) -> Option<u64> {
    if (60..=67).contains(&op) {
        return codec::setup([op, index, a, b, c, d]);
    }
    if (50..=53).contains(&op) {
        return input::setup([op, index, a, b, c, d]);
    }
    if (55..=57).contains(&op) {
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
        0 if a <= 0xfc && a % 4 == 0 => return Some(pci::function(index)?.read(a as u8) as u64),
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
