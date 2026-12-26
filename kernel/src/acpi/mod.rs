// ACPI: BIOS が用意した表（DSDT・SSDT）の手順を実行して、AC アダプターとバッテリーの状態を読む。
// ドライバが届け出た機器も、ここで探して渡す
pub mod aml;

use crate::io;
use crate::{lock, log, memory, paging, process, timer};
use aml::{Aml, Host, Node, Obj, Value};
use driver::abi::{AcpiNode, AcpiOps};

#[derive(Clone, Copy)]
pub struct Power {
    pub ac: bool,
    pub percent: Option<u8>,  // バッテリーが外されていれば None
    pub minutes: Option<u16>, // 使える残り時間。AC につながっているか、放電の速さが分からなければ None
}

const INTERVAL: u64 = 3000; // 状態を読み直す間隔（ms）
const LID_INTERVAL: u64 = 500; // ふたの開け閉めを見に行く間隔（ms）
const DRAIN_SAMPLES: i64 = 40; // 放電の速さを、およそ何回分でならすか（INTERVAL ごとに 1 回）
const NODES: usize = 8192;
const BYTES: usize = 64 * 1024;
const VALUES: usize = 4096;
const STACK_PAGES: usize = 96; // AML の実行は深く入れ子になるので、専用のスタックで動かす（aml.rs の MAX_NEST）
const MAX_BATTERIES: usize = 4;
const MAX_ADAPTERS: usize = 2;
const EC_TIMEOUT: u64 = 100; // EC が 1 バイトに応えるまで待つ時間（ms）
const EC_EVENTS: usize = 32;  // 1 回に動かす _Qxx の数の上限
const EC_GAP: u64 = 100;      // EC の知らせを見に行く間隔の最小（ms）
const SCI_EVT: u8 = 0x20;     // EC の状態: 知らせたいことがある
const SLOW: u64 = 1000;       // これより時間のかかった評価はログに出す（ms）

#[derive(Clone, Copy, PartialEq)]
enum State {
    Starting,
    Ready,
    None, // 表がないか、扱うものがない
}

#[derive(Clone, Copy)]
struct Battery {
    node: u16,
    full: Option<u64>, // 満充電の容量（_BIF・_BIX）。まだ読んでいなければ None
    amps: bool,        // 容量と速さの単位が mAh・mA（そうでなければ mWh・mW）
}

struct Devices {
    batteries: [Battery; MAX_BATTERIES],
    battery_count: usize,
    adapters: [u16; MAX_ADAPTERS],
    adapter_count: usize,
    ec: u16,  // EC の機器。なければ NONE
    lid: u16, // ふた。なければ NONE
}

static mut STATE: State = State::Starting;
static mut WORKING: bool = false;
static mut NEXT: u64 = 0;
static mut POWER: Option<Power> = None;
static mut DRAIN: (i64, i64) = (0, 0); // ならした放電の速さ（16 倍）と、使った回数。AC につなぐと最初から
static mut AML: Option<Aml<Machine>> = None;
static mut DEVICES: Devices = Devices {
    batteries: [Battery { node: 0, full: None, amps: false }; MAX_BATTERIES],
    battery_count: 0,
    adapters: [0; MAX_ADAPTERS],
    adapter_count: 0,
    ec: aml::NONE,
    lid: aml::NONE,
};
static mut STACK_TOP: usize = 0;
static mut READ_AT: u64 = 0;     // 次に状態を読み直す時刻
static mut LID_AT: u64 = 0;      // 次にふたを見に行く時刻
static mut LID_OPEN: Option<bool> = None; // 最後に見たふたの様子。一度も開いていなければ None
static mut EC_COMMAND: u16 = 0;  // EC の命令ポート（知らせがあるかを見張る）。0 ならない
static mut EC_BUSY: bool = false; // EC とやりとりしている途中
static mut POWER_BUTTON: [u16; 2] = [0; 2]; // 電源ボタンが押されたことが分かる PM1 の状態レジスタ。0 ならない
static mut LOADED: [(usize, usize); 17] = [(0, 0); 17]; // 読み込んだ表（先頭の番地、長さ）。最初は DSDT
static mut PAGES: [(usize, usize); 3] = [(0, 0); 3]; // AML のために借りたページ（先頭、数）

// 最後に読んだ状態。バッテリーのない機械では None
pub fn power() -> Option<Power> {
    unsafe { POWER }
}

// ホームのループから呼ばれる（割り込みを止めた状態で）。時間になったか、EC に知らせがあれば、専用のタスクで読み直す
pub fn poll() {
    poll_power_button();
    unsafe {
        if WORKING || STATE == State::None {
            return;
        }
        let event = STATE == State::Ready && EC_COMMAND != 0 && io::inb(EC_COMMAND) & SCI_EVT != 0;
        if timer::ticks() < NEXT && !(event && timer::ticks() >= NEXT_EVENT) {
            return;
        }
        if STACK_TOP == 0 {
            let Some(stack) = memory::alloc_contiguous(STACK_PAGES) else {
                STATE = State::None;
                return;
            };
            STACK_TOP = stack + STACK_PAGES * memory::PAGE_SIZE;
        }
        WORKING = process::spawn_worker(work);
    }
}

static mut NEXT_EVENT: u64 = 0;

// ふたが閉じている
pub fn lid_closed() -> bool {
    unsafe { LID_OPEN == Some(false) }
}

// スリープから復帰したら、すぐに読み直す
pub fn refresh() {
    unsafe { (READ_AT, NEXT) = (0, 0) };
}

// ACPI モードでは、電源ボタンを短く押しても BIOS は電源を切らないので、ここで切る。スリープ中なら復帰する。
// ふたやキーで復帰した直後にも押されやすいので、そのときは切らない
fn poll_power_button() {
    let pressed = unsafe { POWER_BUTTON }.into_iter().any(|port| port != 0 && unsafe { io::inw(port) } & PWRBTN_STS != 0);
    if pressed && (crate::power::sleeping() || crate::power::just_woken()) {
        for port in unsafe { POWER_BUTTON }.into_iter().filter(|&port| port != 0) {
            unsafe { io::outw(port, PWRBTN_STS) };
        }
        return crate::power::wake();
    }
    if pressed && !crate::disk::busy() {
        log::text(b"ACPI: power button");
        crate::disk::locked(crate::disk::shutdown);
        crate::power::shutdown();
    }
}

// EC とやりとりしている途中か（タイマー割り込みから EC を読むときに、割り込まないように調べる）
pub fn ec_busy() -> bool {
    unsafe { EC_BUSY }
}

extern "C" fn work() {
    process::on_stack(unsafe { STACK_TOP }, run);
    unsafe {
        if STATE == State::None {
            // もう読まないので返す
            AML = None;
            let stack = STACK_TOP - STACK_PAGES * memory::PAGE_SIZE;
            for (start, count) in (*(&raw const PAGES)).into_iter().chain([(stack, STACK_PAGES)]) {
                for page in 0..count {
                    memory::free(start + page * memory::PAGE_SIZE);
                }
            }
        }
        WORKING = false;
        // スリープ中は、ふただけを見に行く
        let lid = if devices().lid == aml::NONE { u64::MAX } else { LID_AT };
        let battery = if devices().battery_count == 0 || crate::power::sleeping() { u64::MAX } else { READ_AT };
        let next = lid.min(battery);
        NEXT = next.max(timer::ticks() + EC_GAP);
        NEXT_EVENT = timer::ticks() + EC_GAP;
    }
}

// 割り込みを受け付けながら AML を動かし、割り込みを止めて返る
extern "C" fn run() {
    lock::leave();
    step();
    lock::enter();
}

fn step() {
    unsafe {
        if STATE == State::Starting {
            STATE = if start() { State::Ready } else { State::None };
        }
        // 知らせがあれば（AC の抜き差しなど）、すぐに読み直す
        if STATE == State::Ready && events() > 0 {
            READ_AT = 0;
            LID_AT = 0;
        }
        if STATE == State::Ready && devices().lid != aml::NONE && timer::ticks() >= LID_AT {
            LID_AT = timer::ticks() + LID_INTERVAL;
            watch_lid();
        }
        if STATE != State::Ready || crate::power::sleeping() || devices().battery_count == 0 || timer::ticks() < READ_AT {
            return;
        }
        READ_AT = timer::ticks() + INTERVAL;
        let now = read();
        // 最初に読めた状態と、AC の変化を残す
        let before = POWER;
        if let Some(power) = now {
            let percent = power.percent.map_or(log::Part::Text(b"none"), |p| log::Part::Number(p as u64));
            match before {
                None => log::line(&[log::Part::Text(b"ACPI: battery "), percent, log::Part::Text(b", ac "), log::Part::Number(power.ac as u64)]),
                Some(old) if old.ac != power.ac => log::line(&[log::Part::Text(b"ACPI: ac "), log::Part::Number(power.ac as u64), log::Part::Text(b", battery "), percent]),
                _ => {}
            }
        }
        lock::with(|| {
            POWER = now;
            // 残り時間は読むたびに変わるので、知らせない
            if now.map(|p| (p.ac, p.percent)) != before.map(|p| (p.ac, p.percent)) {
                crate::syscall::changed();
            }
        });
    }
}

// ふたが閉じたらスリープし、開いたら復帰する
fn watch_lid() {
    let Some(open) = eval_int(devices().lid, b"_LID", &[]).map(|value| value != 0) else { return };
    lock::with(|| {
        // ふたがないのに、いつも閉じていると答える機械がある
        if !open && unsafe { LID_OPEN }.is_none() {
            return;
        }
        match unsafe { (*(&raw mut LID_OPEN)).replace(open) } {
            Some(true) if !open => crate::power::request_sleep(),
            Some(false) if open => crate::power::wake(),
            _ => {}
        }
    });
}

// --- 表 ---

const WINDOW: u64 = 0x20_0000;
static mut WINDOWS: [(u64, u64, usize); 32] = [(0, 0, 0); 32]; // 写した物理番地の範囲と、その先頭の仮想番地

// 物理番地 addr から len バイトを読み書きできるようにする
fn map(addr: u64, len: usize) -> Option<*mut u8> {
    let end = addr.checked_add(len as u64)?;
    if end <= WINDOW {
        return Some(addr as usize as *mut u8); // 最初の 2MB は、はじめから同じ番地で見える
    }
    lock::with(|| unsafe {
        let windows = &mut *(&raw mut WINDOWS);
        if let Some(&(start, _, virt)) = windows.iter().find(|&&(start, stop, _)| start <= addr && end <= stop) {
            return Some((virt + (addr - start) as usize) as *mut u8);
        }
        let slot = windows.iter_mut().find(|w| w.1 == 0)?;
        let start = addr & !(WINDOW - 1);
        let stop = end.div_ceil(WINDOW) * WINDOW;
        let virt = paging::map_mmio(usize::try_from(start).ok()?, usize::try_from(stop - start).ok()?)?;
        *slot = (start, stop, virt);
        Some((virt + (addr - start) as usize) as *mut u8)
    })
}

fn table(addr: u64) -> Option<&'static [u8]> {
    let header = map(addr, 36)?;
    let len = unsafe { (header.add(4) as *const u32).read_unaligned() } as usize;
    if len < 36 {
        return None;
    }
    let data = unsafe { core::slice::from_raw_parts(map(addr, len)?, len) };
    (data.iter().fold(0u8, |sum, &b| sum.wrapping_add(b)) == 0).then_some(data)
}

fn u32_at(data: &[u8], at: usize) -> u64 {
    data.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as u64)
}

fn u64_at(data: &[u8], at: usize) -> u64 {
    u32_at(data, at) | u32_at(data, at + 4) << 32
}

// UEFI のローダーが書いた RSDP の場所
const RSDP_ADDR: *const u64 = 0x610 as *const u64;

// 物理番地 at に RSDP があれば、その中身
fn rsdp_at(at: u64) -> Option<&'static [u8]> {
    let data = unsafe { core::slice::from_raw_parts(map(at, 36)?, 36) };
    if !data.starts_with(b"RSD PTR ") || data[..20].iter().fold(0u8, |sum, &b| sum.wrapping_add(b)) != 0 {
        return None;
    }
    Some(if data[15] >= 2 { data } else { &data[..20] })
}

// RSDP は、UEFI のローダーが教えた場所か、EBDA の先頭 1KB か、0xE0000〜0xFFFFF のどこか（16 バイト区切り）にある
fn rsdp() -> Option<&'static [u8]> {
    let given = if crate::disk::uefi() { unsafe { RSDP_ADDR.read_volatile() } } else { 0 };
    if given != 0 {
        return rsdp_at(given);
    }
    let ebda = (unsafe { (0x40E as *const u16).read_volatile() } as u64) << 4;
    let areas = [(ebda, ebda + 1024), (0xE0000, 0x100000)];
    areas
        .into_iter()
        .filter(|&(start, _)| start != 0)
        .find_map(|(start, end)| (start..end).step_by(16).find_map(rsdp_at))
}

// RSDT・XSDT に並ぶ表の番地
fn tables(mut f: impl FnMut(&'static [u8])) -> bool {
    let Some(rsdp) = rsdp() else { return false };
    let (root, size) = match u64_at(rsdp, 24) {
        xsdt if rsdp.len() >= 36 && xsdt != 0 => (xsdt, 8),
        _ => (u32_at(rsdp, 16), 4),
    };
    let Some(root) = table(root) else { return false };
    for at in (36..root.len()).step_by(size) {
        let addr = if size == 8 { u64_at(root, at) } else { u32_at(root, at) };
        if let Some(t) = table(addr) {
            f(t);
        }
    }
    true
}

// PM タイマーの I/O ポート。24bit の機器でも 32bit で読む。
pub fn pm_timer() -> Option<u16> {
    let table = fadt()?;
    (table.get(91) == Some(&4)).then(|| port(table, 76, 208)).flatten()
}

// 使えるプロセッサの、ローカル APIC の番号ごとに f を呼ぶ
#[cfg(target_arch = "x86_64")]
pub fn processors(mut f: impl FnMut(u8)) {
    tables(|t| {
        if &t[..4] != b"APIC" {
            return;
        }
        let mut at = 44;
        while let Some(&[kind, len]) = t.get(at..at + 2).and_then(|head| head.first_chunk()) {
            let Some(entry) = t.get(at..at + len as usize).filter(|entry| entry.len() >= 2) else { return };
            if kind == 0 && len >= 8 && u32_at(entry, 4) & 1 != 0 {
                f(entry[3]);
            }
            at += len as usize;
        }
    });
}

// HPET のレジスタの物理番地
pub fn hpet() -> Option<u64> {
    let mut addr = None;
    tables(|t| {
        if &t[..4] == b"HPET" && t.len() >= 56 && t[40] == aml::SYSTEM_MEMORY {
            addr = Some(u64_at(t, 44));
        }
    });
    addr
}

// --- 機械 ---

struct Machine {
    ec: Option<(u16, u16)>, // EC のデータと命令のポート
}

impl Machine {
    // EC の状態が want になるまで待つ（割り込みは止めない）
    fn ec_wait(&self, command: u16, mask: u8, want: u8) -> Option<()> {
        let end = timer::ticks() + EC_TIMEOUT;
        loop {
            if unsafe { io::inb(command) } & mask == want {
                return Some(());
            }
            if timer::ticks() > end {
                return None;
            }
            core::hint::spin_loop();
        }
    }

    // EC との 1 回のやりとり。その間は、割り込みから EC を読ませない
    fn ec_exchange(f: impl FnOnce() -> Option<u8>) -> Option<u8> {
        unsafe { (&raw mut EC_BUSY).write_volatile(true) };
        let result = f();
        unsafe { (&raw mut EC_BUSY).write_volatile(false) };
        result
    }

    // EC の命令（0x80 = 読む、0x81 = 書く）
    fn ec(&self, write: Option<u8>, addr: u8) -> Option<u8> {
        let (data, command) = self.ec?;
        Self::ec_exchange(|| unsafe {
            self.ec_wait(command, 2, 0)?;
            io::outb(command, if write.is_some() { 0x81 } else { 0x80 });
            self.ec_wait(command, 2, 0)?;
            io::outb(data, addr);
            match write {
                Some(value) => {
                    self.ec_wait(command, 2, 0)?;
                    io::outb(data, value);
                    self.ec_wait(command, 2, 0)?;
                    Some(0)
                }
                None => {
                    self.ec_wait(command, 1, 1)?;
                    Some(io::inb(data))
                }
            }
        })
    }

    // EC が知らせたいことがあれば（ms ミリ秒までは立つのを待つ）、その番号を聞く（0x84 = QR_EC）。なければ None
    fn ec_query(&self, ms: u64) -> Option<u8> {
        let (data, command) = self.ec?;
        let end = timer::ticks() + ms;
        while unsafe { io::inb(command) } & SCI_EVT == 0 {
            if timer::ticks() >= end {
                return None;
            }
            core::hint::spin_loop();
        }
        Self::ec_exchange(|| unsafe {
            self.ec_wait(command, 2, 0)?;
            io::outb(command, 0x84);
            self.ec_wait(command, 1, 1)?;
            Some(io::inb(data)).filter(|&q| q != 0)
        })
    }

    fn pci(addr: u64) -> u32 {
        1 << 31 | ((addr >> 20 & 0xFF) as u32) << 16 | ((addr >> 15 & 0x1F) as u32) << 11 | ((addr >> 12 & 7) as u32) << 8 | (addr & 0xFC) as u32
    }
}

impl Host for Machine {
    fn read(&mut self, space: u8, addr: u64, width: u8) -> Option<u64> {
        let width = width as usize;
        match space {
            aml::SYSTEM_MEMORY => {
                let p = map(addr, width)?;
                Some(unsafe {
                    match width {
                        1 => p.read_volatile() as u64,
                        2 => (p as *const u16).read_volatile() as u64,
                        4 => (p as *const u32).read_volatile() as u64,
                        _ => (p as *const u64).read_volatile(),
                    }
                })
            }
            aml::SYSTEM_IO => Some(lock::with(|| unsafe {
                let port = addr as u16;
                match width {
                    1 => io::inb(port) as u64,
                    2 => io::inw(port) as u64,
                    _ => io::inl(port) as u64,
                }
            })),
            aml::PCI_CONFIG if addr & 0xF00 == 0 => {
                let dword = lock::with(|| unsafe {
                    io::outl(0xCF8, Self::pci(addr));
                    io::inl(0xCFC)
                });
                Some((dword >> (8 * (addr & 3))) as u64 & (u64::MAX >> (64 - 8 * width)))
            }
            aml::EMBEDDED_CONTROL => {
                let mut value = 0;
                for i in 0..width {
                    value |= (self.ec(None, (addr as usize + i) as u8)? as u64) << (8 * i);
                }
                Some(value)
            }
            _ => None,
        }
    }

    fn write(&mut self, space: u8, addr: u64, width: u8, value: u64) -> Option<()> {
        let width = width as usize;
        match space {
            aml::SYSTEM_MEMORY => {
                let p = map(addr, width)?;
                unsafe {
                    match width {
                        1 => p.write_volatile(value as u8),
                        2 => (p as *mut u16).write_volatile(value as u16),
                        4 => (p as *mut u32).write_volatile(value as u32),
                        _ => (p as *mut u64).write_volatile(value),
                    }
                }
            }
            aml::SYSTEM_IO => lock::with(|| unsafe {
                let port = addr as u16;
                match width {
                    1 => io::outb(port, value as u8),
                    2 => io::outw(port, value as u16),
                    _ => io::outl(port, value as u32),
                }
            }),
            aml::PCI_CONFIG if addr & 0xF00 == 0 => lock::with(|| unsafe {
                let shift = 8 * (addr & 3);
                let mask = ((u64::MAX >> (64 - 8 * width)) << shift) as u32;
                io::outl(0xCF8, Self::pci(addr));
                let old = io::inl(0xCFC);
                io::outl(0xCFC, (old & !mask) | ((value << shift) as u32 & mask));
            }),
            aml::EMBEDDED_CONTROL => {
                for i in 0..width {
                    self.ec(Some((value >> (8 * i)) as u8), (addr as usize + i) as u8)?;
                }
            }
            _ => return None,
        }
        Some(())
    }

    fn sleep(&mut self, ms: u64) {
        let end = timer::ticks() + ms;
        while timer::ticks() < end {
            lock::enter();
            process::rest();
            lock::leave();
        }
    }

    fn stall(&mut self, us: u64) {
        lock::with(|| timer::delay_us(us));
    }

    fn timer(&mut self) -> u64 {
        timer::ticks() * 10_000
    }
}

// --- 電源 ---

const BATTERY: &[u8] = b"PNP0C0A";
const ADAPTER: &[u8] = b"ACPI0003";
const EC: &[u8] = b"PNP0C09";
const LID: &[u8] = b"PNP0C0D";

fn aml() -> &'static mut Aml<Machine> {
    unsafe { (*(&raw mut AML)).as_mut().unwrap() }
}

fn devices() -> &'static mut Devices {
    unsafe { &mut *(&raw mut DEVICES) }
}

// 名前の値を整数で読む。なければ None
fn eval_int(node: u16, name: &[u8; 4], args: &[Value]) -> Option<u64> {
    let aml = aml();
    let start = timer::ticks();
    let result = aml.eval(node, name, args).and_then(|v| v.and_then(|v| aml.int(v)).map_err(|e| fail(name, e)).ok());
    slow(node, name, start);
    aml.reset();
    result
}

// 値を返さないメソッド（_REG・_INI・_Qxx）を呼ぶ
fn call(node: u16, name: &[u8; 4], args: &[Value]) {
    let aml = aml();
    let start = timer::ticks();
    if let Some(Err(e)) = aml.eval(node, name, args) {
        fail(name, e);
    }
    slow(node, name, start);
    aml.reset();
}

// start から SLOW 以上かかっていたら、ログに出す
fn slow(node: u16, name: &[u8; 4], start: u64) {
    let ms = timer::ticks() - start;
    if ms >= SLOW {
        let mut path = [0u8; 80];
        let path = aml().path(node, &mut path);
        log::line(&[log::Part::Text(b"ACPI: "), log::Part::Text(path), log::Part::Text(b"."), log::Part::Text(name), log::Part::Text(b" took "), log::Part::Number(ms), log::Part::Text(b" ms")]);
    }
}

// 失敗した名前ごとに 1 回だけ、理由と、止まった命令の場所を書く
//   「ACPI: _BST failed: type at DSDT+0x1234 op 0x70 in \_SB_.BAT0._BST」（SSDT は読み込んだ順の番号を付けて SSDT3+0x10）
fn fail(name: &[u8; 4], error: aml::Error) {
    static mut LOGGED: [[u8; 4]; 8] = [[0; 4]; 8];
    let logged = unsafe { &mut *(&raw mut LOGGED) };
    if logged.contains(name) {
        return;
    }
    if let Some(slot) = logged.iter_mut().find(|n| **n == [0; 4]) {
        *slot = *name;
    }
    report(name, b" failed: ", error);
}

// 表を読み込むときに飛ばした定義
fn log_skip(error: aml::Error) {
    report(b"load", b" skipped: ", error);
}

fn report(name: &[u8], what: &[u8], error: aml::Error) {
    let aml = aml();
    let head = [log::Part::Text(b"ACPI: "), log::Part::Text(name), log::Part::Text(what), log::Part::Text(error.text())];
    let Some(trace) = aml.trace else {
        log::line(&head);
        return;
    };
    let loaded = unsafe { &*(&raw const LOADED) };
    let table = loaded.iter().position(|&(start, len)| start <= trace.at && trace.at < start + len);
    let (table_name, number, offset) = match table {
        Some(0) => (&b"DSDT"[..], log::Part::Text(b""), trace.at - loaded[0].0),
        Some(i) => (&b"SSDT"[..], log::Part::Number(i as u64), trace.at - loaded[i].0),
        None => (&b"?"[..], log::Part::Text(b""), trace.at),
    };
    let mut path = [0u8; 80];
    let path = if trace.method == aml::NONE { &[][..] } else { aml.path(trace.method, &mut path) };
    let [a, b, c, d] = head;
    log::line(&[
        a, b, c, d,
        log::Part::Text(b" at "),
        log::Part::Text(table_name),
        number,
        log::Part::Text(b"+"),
        log::Part::Hex(offset as u64),
        log::Part::Text(b" op "),
        log::Part::Hex(trace.op as u64),
        log::Part::Text(if path.is_empty() { b"" } else { b" in " }),
        log::Part::Text(path),
    ]);
}

// _HID が id か（整数の EISA ID でも、文字でもよい）
fn is(node: u16, id: &[u8]) -> bool {
    let aml = aml();
    let found = match aml.eval(node, b"_HID", &[]) {
        Some(Ok(v @ Value::Str(_))) => aml.bytes(v) == id,
        Some(Ok(Value::Int(i))) => id.try_into().is_ok_and(|id| i == aml::eisa_id(id)),
        _ => false,
    };
    aml.reset();
    found
}

fn present(node: u16) -> bool {
    eval_int(node, b"_STA", &[]).unwrap_or(0x0F) & 1 != 0
}

fn alloc<T: Copy>(count: usize, fill: T) -> Option<&'static mut [T]> {
    let pages = (count * size_of::<T>()).div_ceil(memory::PAGE_SIZE);
    let addr = lock::with(|| memory::alloc_contiguous(pages))?;
    if let Some(slot) = unsafe { (*(&raw mut PAGES)).iter_mut().find(|p| p.1 == 0) } {
        *slot = (addr, pages);
    }
    let slice = unsafe { core::slice::from_raw_parts_mut(addr as *mut T, count) };
    slice.fill(fill);
    Some(slice)
}

// 表を読み込み、バッテリーと AC アダプターと、ドライバが扱う機器を探す。読み続けるもの（バッテリーかふた）がなければ false
fn start() -> bool {
    let (Some(nodes), Some(bytes), Some(vals)) = (alloc(NODES, Node::EMPTY), alloc(BYTES, 0u8), alloc(VALUES, Value::None)) else {
        return false;
    };
    unsafe { AML = Some(Aml::new(Machine { ec: None }, nodes, bytes, vals)) };
    let aml = aml();

    let mut dsdt = None;
    let mut ssdts = [None; 16];
    let mut ssdt_count = 0;
    let found = tables(|t| match &t[..4] {
        b"FACP" => {
            let x = if t.len() >= 148 { u64_at(t, 140) } else { 0 };
            dsdt = table(if x != 0 { x } else { u32_at(t, 40) });
        }
        b"SSDT" if ssdt_count < ssdts.len() => {
            ssdts[ssdt_count] = Some(t);
            ssdt_count += 1;
        }
        b"ECDT" if t.len() >= 60 => {
            // EC の命令とデータのポート（I/O 空間のときだけ）
            if t[36] == 1 && t[48] == 1 {
                aml.host.ec = Some((u64_at(t, 52) as u16, u64_at(t, 40) as u16));
            }
        }
        _ => {}
    });
    let Some(dsdt) = dsdt.filter(|_| found) else { return false };
    let loaded = unsafe { &mut *(&raw mut LOADED) };
    for (i, t) in core::iter::once(dsdt).chain(ssdts.iter().flatten().copied()).enumerate() {
        loaded[i] = (t.as_ptr() as usize, t.len());
        if let Err(e) = aml.load(t) {
            fail(t[..4].try_into().unwrap(), e);
        }
    }
    // 読み込めずに飛ばした定義
    for &(error, trace) in aml.skipped.iter().flatten() {
        aml.trace = Some(trace);
        log_skip(error);
    }
    log::line(&[log::Part::Text(b"ACPI: "), log::Part::Number(aml.count() as u64), log::Part::Text(b" names, "), log::Part::Number(aml.skip_count as u64), log::Part::Text(b" skipped")]);

    let devices = devices();
    let mut ec = None;
    for n in 0..aml.count() as u16 {
        if !aml.is_device(n) {
            continue;
        }
        if is(n, BATTERY) && devices.battery_count < MAX_BATTERIES {
            devices.batteries[devices.battery_count] = Battery { node: n, full: None, amps: false };
            devices.battery_count += 1;
        } else if is(n, ADAPTER) && devices.adapter_count < MAX_ADAPTERS {
            devices.adapters[devices.adapter_count] = n;
            devices.adapter_count += 1;
        } else if ec.is_none() && is(n, EC) {
            ec = Some(n);
        } else if devices.lid == aml::NONE && is(n, LID) {
            devices.lid = n;
        }
    }
    log::line(&[log::Part::Text(b"ACPI: batteries "), log::Part::Number(devices.battery_count as u64), log::Part::Text(b", adapters "), log::Part::Number(devices.adapter_count as u64), log::Part::Text(b", lid "), log::Part::Number((devices.lid != aml::NONE) as u64)]);
    let registered = unsafe { (*(&raw const REGISTERED)).iter().any(|slot| slot.is_some()) };
    let watched = devices.battery_count != 0 || devices.lid != aml::NONE;
    if !watched && !registered {
        return false;
    }
    // 電源ボタンを ACPI の機器として扱う機種では、ボタンの通知を受け取れないので、BIOS に任せたままにする
    if let Some(fadt) = fadt().filter(|fadt| u32_at(fadt, 112) & PWR_BUTTON == 0) {
        enable(fadt);
        watch_power_button(fadt);
        unsafe { EVENTS = event_ports(fadt) };
    }

    if let Some(ec) = ec {
        devices.ec = ec;
        if aml.host.ec.is_none() {
            aml.host.ec = ec_ports(ec).or(Some((0x62, 0x66)));
        }
        unsafe { EC_COMMAND = aml.host.ec.map_or(0, |(_, command)| command) };
        // EC の OperationRegion を使ってよいことを、それを持つ場所の _REG で知らせる
        let mut told = [u16::MAX; 4];
        for n in 0..aml.count() as u16 {
            let parent = aml.node(n).parent;
            if matches!(aml.node(n).obj, Obj::Region { space: aml::EMBEDDED_CONTROL, .. }) && !told.contains(&parent) {
                call(parent, b"_REG", &[Value::Int(aml::EMBEDDED_CONTROL as u64), Value::Int(1)]);
                if let Some(slot) = told.iter_mut().find(|t| **t == u16::MAX) {
                    *slot = parent;
                }
            }
        }
    }

    // _INI は、\_SB と、EC・ふた・バッテリー・AC アダプターを含む機器だけで動かす
    if let Some(sb) = aml.child(aml::ROOT, *b"_SB_") {
        call(sb, b"_INI", &[]);
    }
    let mut done = [u16::MAX; 32];
    let targets = ec.into_iter().chain((devices.lid != aml::NONE).then_some(devices.lid)).chain(devices.batteries[..devices.battery_count].iter().map(|b| b.node)).chain(devices.adapters[..devices.adapter_count].iter().copied());
    for target in targets {
        let mut path = [u16::MAX; 16];
        let mut depth = 0;
        let mut n = target;
        while n != aml::ROOT && depth < path.len() {
            path[depth] = n;
            depth += 1;
            n = aml.node(n).parent;
        }
        for &n in path[..depth].iter().rev() {
            if !aml.is_device(n) || done.contains(&n) {
                continue;
            }
            if let Some(slot) = done.iter_mut().find(|d| **d == u16::MAX) {
                *slot = n;
            }
            if present(n) {
                call(n, b"_INI", &[]);
            }
        }
    }
    // 使われていないふたの定義が、一緒に入っていることがある
    if devices.lid != aml::NONE && !present(devices.lid) {
        devices.lid = (0..aml.count() as u16).find(|&n| aml.is_device(n) && is(n, LID) && present(n)).unwrap_or(aml::NONE);
    }
    find_registered();
    devices.battery_count != 0 || devices.lid != aml::NONE
}

// EC の _CRS の、1 つめの I/O ポートがデータ、2 つめが命令
fn ec_ports(ec: u16) -> Option<(u16, u16)> {
    let aml = aml();
    let mut ports = [0u16; 2];
    let mut count = 0;
    if let Some(Ok(v @ Value::Buf(_))) = aml.eval(ec, b"_CRS", &[]) {
        let data = aml.bytes(v);
        let mut at = 0;
        while at < data.len() && count < 2 {
            let tag = data[at];
            if tag & 0x80 != 0 {
                let len = data.get(at + 1..at + 3).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as usize);
                at += 3 + len;
                continue;
            }
            let port = match tag >> 3 & 0x0F {
                0x08 => data.get(at + 2..at + 4),
                0x09 => data.get(at + 1..at + 3),
                0x0F => break,
                _ => None,
            };
            if let Some(b) = port {
                ports[count] = u16::from_le_bytes([b[0], b[1]]);
                count += 1;
            }
            at += 1 + (tag & 7) as usize;
        }
    }
    aml.reset();
    (count == 2).then_some((ports[0], ports[1]))
}

// EC が知らせたこと（AC の抜き差しなど）の _Qxx を動かす。SCI を受けないので、ホームのループが知らせを見張る。
// EC は知らせを 1 つずつ出すので、続けて来るものも待って取り出す（取り残すと、AC の _Q21 などが出てこない）
fn events() -> usize {
    let devices = devices();
    if devices.ec == aml::NONE {
        return 0;
    }
    let aml = aml();
    let mut count = 0;
    while count < EC_EVENTS {
        let Some(q) = aml.host.ec_query(if count == 0 { 0 } else { 2 }) else { break };
        count += 1;
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let name = [b'_', b'Q', HEX[(q >> 4) as usize], HEX[(q & 15) as usize]];
        call(devices.ec, &name, &[]);
    }
    count
}

const UNKNOWN: u64 = 0xFFFF_FFFF; // _BIF・_BST の、分からない値

fn read() -> Option<Power> {
    let devices = devices();
    let aml = aml();
    let mut ac = None;
    for &n in &devices.adapters[..devices.adapter_count] {
        if let Some(online) = eval_int(n, b"_PSR", &[]) {
            ac = Some(ac.unwrap_or(false) || online != 0);
        }
    }
    let (mut remaining, mut full, mut discharging, mut any) = (0, 0, false, false);
    let mut drain = Some(0);
    for battery in &mut devices.batteries[..devices.battery_count] {
        let n = battery.node;
        if eval_int(n, b"_STA", &[]).unwrap_or(0x1F) & 0x10 == 0 {
            battery.full = None;
            continue;
        }
        if battery.full.is_none() {
            // _BIX は _BIF の前に版の番号が 1 つ多い。満充電の容量がわからなければ、設計上の容量を使う
            let (info, skip) = match aml.eval(n, b"_BIX", &[]) {
                Some(v) => (v, 1),
                None => (aml.eval(n, b"_BIF", &[]).unwrap_or(Err(aml::Error::Name)), 0),
            };
            battery.full = info
                .and_then(|info| {
                    battery.amps = aml.element(info, skip).and_then(|v| aml.int(v)) == Ok(1);
                    let last = aml.element(info, 2 + skip).and_then(|v| aml.int(v))?;
                    let design = aml.element(info, 1 + skip).and_then(|v| aml.int(v))?;
                    Ok([last, design].into_iter().find(|&c| c != 0 && c != UNKNOWN).unwrap_or(0))
                })
                .map_err(|e| fail(b"_BIF", e))
                .ok();
            aml.reset();
        }
        let status = aml.eval(n, b"_BST", &[]).map(|v| {
            v.and_then(|v| {
                let state = aml.element(v, 0).and_then(|s| aml.int(s))?;
                let rate = aml.element(v, 1).and_then(|s| aml.int(s)).unwrap_or(UNKNOWN);
                let left = aml.element(v, 2).and_then(|s| aml.int(s))?;
                // 分からない値を Ones で返す機種では、表が新しいと 64 ビットになる
                Ok((state, rate & UNKNOWN, left & UNKNOWN))
            })
        });
        aml.reset();
        let Some(Ok((state, rate, left))) = status else {
            if let Some(Err(e)) = status {
                fail(b"_BST", e);
            }
            continue;
        };
        if state & 1 != 0 {
            discharging = true;
            // 放電の電流を、16 ビットの負の数で返す機種がある
            let rate = if battery.amps && rate != UNKNOWN && (rate as i16) < 0 { (rate as i16).unsigned_abs() as u64 } else { rate };
            drain = drain.filter(|_| rate != UNKNOWN).map(|sum| sum + rate);
        }
        if let Some(capacity) = battery.full.filter(|&c| c != 0)
            && left != UNKNOWN
        {
            remaining += left.min(capacity);
            full += capacity;
            any = true;
        }
    }
    let percent = any.then(|| ((remaining * 100 + full / 2) / full).min(100) as u8);
    let ac = ac.unwrap_or(!discharging);
    let minutes = minutes_left(ac, drain.unwrap_or(0), remaining).filter(|_| any);
    Some(Power { ac, percent, minutes })
}

// 残りの容量を、ならした放電の速さで割る。drain は今の速さ（0 なら分からない）
fn minutes_left(ac: bool, drain: u64, remaining: u64) -> Option<u16> {
    let (average, count) = unsafe { &mut *(&raw mut DRAIN) };
    if ac {
        (*average, *count) = (0, 0);
        return None;
    }
    if drain != 0 {
        *count = (*count + 1).min(DRAIN_SAMPLES);
        *average += (drain.min(UNKNOWN) as i64 * 16 - *average) / *count;
    }
    (*average > 0).then(|| (remaining * 60 * 16 / *average as u64).clamp(1, u16::MAX as u64) as u16)
}

// --- ドライバが扱う機器 ---

struct Registered {
    id: [u8; 7],
    ops: &'static AcpiOps,
    working: bool, // 機器が見つかって、使えるようになった
}

static mut REGISTERED: [Option<Registered>; 4] = [const { None }; 4];
static mut EVENTS: Option<(u16, u16)> = None; // General-Purpose Event の状態のポートと、その数

pub fn register(id: &[u8; 7], ops: &'static AcpiOps) {
    match unsafe { (*(&raw mut REGISTERED)).iter_mut().find(|slot| slot.is_none()) } {
        Some(slot) => *slot = Some(Registered { id: *id, ops, working: false }),
        None => log::text(b"ACPI: too many drivers"),
    }
}

fn find_registered() {
    let aml = aml();
    for device in unsafe { (*(&raw mut REGISTERED)).iter_mut() }.flatten() {
        let Some(node) = (0..aml.count() as u16).find(|&n| aml.is_device(n) && is(n, &device.id)) else { continue };
        let parent = eval_int(aml.node(node).parent, b"_ADR", &[]).unwrap_or(0) as u32;
        let working = device.ops.found(AcpiNode(node), parent);
        lock::with(|| device.working = working);
    }
}

// ドライバから、機器の値を読むか、メソッドを動かす。値が整数でなければ 0
pub fn driver_call(node: AcpiNode, name: &[u8; 4], argument: Option<u64>) -> Option<u64> {
    let aml = aml();
    let args = argument.map(Value::Int);
    let result = aml.eval(node.0, name, args.as_slice()).and_then(|v| v.map_err(|e| fail(name, e)).ok());
    let value = result.map(|v| aml.int(v).unwrap_or(0));
    aml.reset();
    value
}

// タイマー割り込みから 1ms ごとに呼ぶ
pub fn tick() {
    for device in unsafe { (*(&raw const REGISTERED)).iter() }.flatten().filter(|device| device.working) {
        device.ops.tick();
    }
}

// General-Purpose Event の 1 つ目の組。前半が状態、後半が許可のポート
fn event_ports(fadt: &[u8]) -> Option<(u16, u16)> {
    Some((port(fadt, 80, 220)?, fadt[92] as u16 / 2)).filter(|&(_, count)| count != 0)
}

fn event_bit(number: u32) -> Option<(u16, u8)> {
    let (port, count) = unsafe { EVENTS }?;
    (number < count as u32 * 8).then_some((port + number as u16 / 8, 1 << (number % 8)))
}

pub fn event(number: u32) -> bool {
    event_bit(number).is_some_and(|(port, bit)| unsafe { io::inb(port) } & bit != 0)
}

pub fn clear_event(number: u32) {
    if let Some((port, bit)) = event_bit(number) {
        unsafe { io::outb(port, bit) }; // 1 を書いたものだけが消える
    }
}

// --- 電源を切る・再起動する ---

const FIXED_STATUS: u16 = 0x8731; // PM1 の状態のうち、書いて消すもの（WAK_STS を含む）
const PWRBTN_STS: u16 = 1 << 8;
const SCI_EN: u16 = 1;
const SLP_TYP: u16 = 7 << 10;
const SLP_EN: u16 = 1 << 13;
const RESET_REG_SUP: u64 = 1 << 10;
const PWR_BUTTON: u64 = 1 << 4; // 電源ボタンは PM1 ではなく、ACPI の機器として扱う
const HW_REDUCED: u64 = 1 << 20;

fn fadt() -> Option<&'static [u8]> {
    let mut fadt = None;
    tables(|t| {
        if &t[..4] == b"FACP" {
            fadt = Some(t);
        }
    });
    fadt
}

// 32bit の番地（at32）が 0 なら、64bit の番地の I/O ポート（Generic Address Structure）を使う
fn port(fadt: &[u8], at32: usize, gas: usize) -> Option<u16> {
    match u32_at(fadt, at32) {
        0 if fadt.len() >= gas + 12 && fadt[gas] == aml::SYSTEM_IO => Some(u64_at(fadt, gas + 4) as u16).filter(|&p| p != 0),
        0 => None,
        p => Some(p as u16),
    }
}

// Generic Address Structure の示す場所に 1 バイト書く
fn write_gas(gas: &[u8], value: u8) -> Option<()> {
    let addr = u64_at(gas, 4);
    let space = *gas.first()?;
    if addr == 0 {
        return None;
    }
    let addr = match space {
        // PCI の設定空間は、デバイス（bit32〜）・機能（bit16〜）・位置（bit0〜）で表す。バスは 0
        aml::PCI_CONFIG => (addr >> 32 & 0x1F) << 15 | (addr >> 16 & 7) << 12 | (addr & 0xFF),
        _ => addr,
    };
    Machine { ec: None }.write(space, addr, 1, value as u64)
}

// DSDT・SSDT の Name(_S5, Package() {SLP_TYPa, SLP_TYPb, ...}) を読む
fn s5(table: &[u8]) -> Option<(u16, u16)> {
    fn int(data: &[u8], at: &mut usize) -> Option<u16> {
        let (value, len) = match *data.get(*at)? {
            0x00 => (0, 1),
            0x01 => (1, 1),
            0x0A | 0x0B | 0x0C => (*data.get(*at + 1)? as u16, 1 + (1 << (data[*at] - 0x0A))), // Byte・Word・DWord
            _ => return None,
        };
        *at += len;
        Some(value & 7)
    }
    let found = table.windows(4).enumerate().skip(36).find(|&(i, name)| {
        name == b"_S5_" && (table[i - 1] == 0x08 || table[i - 1] == b'\\' && table[i - 2] == 0x08) && table.get(i + 4) == Some(&0x12)
    });
    let mut at = found?.0 + 5;
    at += 1 + (*table.get(at)? >> 6) as usize + 1; // PkgLength と要素の数
    let a = int(table, &mut at)?;
    Some((a, int(table, &mut at).unwrap_or(a)))
}

// ACPI モードにする（BIOS が SMI で電源や EC を扱っていることがある）
fn enable(fadt: &[u8]) {
    let Some(pm1a) = port(fadt, 64, 172).filter(|_| u32_at(fadt, 112) & HW_REDUCED == 0) else { return };
    let (smi, value) = (u32_at(fadt, 48) as u16, fadt[52]);
    if unsafe { io::inw(pm1a) } & SCI_EN == 0 && smi != 0 && value != 0 {
        lock::with(|| unsafe { io::outb(smi, value) });
        wait(|| unsafe { io::inw(pm1a) } & SCI_EN != 0, 3000);
    }
}

// ACPI モードになっていて、電源ボタンが PM1 につながっていれば、見張り始める
fn watch_power_button(fadt: &[u8]) {
    let flags = u32_at(fadt, 112);
    let enabled = port(fadt, 64, 172).is_some_and(|pm1a| unsafe { io::inw(pm1a) } & SCI_EN != 0);
    if flags & (HW_REDUCED | PWR_BUTTON) != 0 || !enabled {
        return;
    }
    let ports = [port(fadt, 56, 148), port(fadt, 60, 160)].map(|port| port.unwrap_or(0));
    for port in ports.into_iter().filter(|&port| port != 0) {
        // 電源を入れたときに押した分を消してから、許可する（割り込みは PIC で止めてあるので、届かない）
        let enable = port + fadt[88] as u16 / 2;
        unsafe {
            io::outw(port, PWRBTN_STS);
            io::outw(enable, io::inw(enable) | PWRBTN_STS);
        }
    }
    unsafe { POWER_BUTTON = ports };
}

fn wait(f: impl Fn() -> bool, ms: u64) -> bool {
    (0..ms).any(|_| {
        timer::delay_us(1000);
        f()
    })
}

// ACPI の手順で電源を切る（S5）。切れなければ返る
pub fn shutdown() {
    let Some(fadt) = fadt() else {
        log::text(b"ACPI: no FADT");
        return;
    };
    let dsdt = table(match fadt.len() {
        148.. if u64_at(fadt, 140) != 0 => u64_at(fadt, 140),
        _ => u32_at(fadt, 40),
    });
    let mut found = dsdt.and_then(s5);
    if found.is_none() {
        tables(|t| {
            if found.is_none() && &t[..4] == b"SSDT" {
                found = s5(t);
            }
        });
    }
    let Some((a, b)) = found else {
        log::text(b"ACPI: no _S5");
        return;
    };
    let flags = u32_at(fadt, 112);
    if flags & HW_REDUCED != 0 {
        if fadt.len() >= 256 {
            write_gas(&fadt[244..256], (a << 2 | 0x20) as u8);
            wait(|| false, 1000);
        }
        return;
    }
    let (Some(pm1a), pm1b) = (port(fadt, 64, 172), port(fadt, 68, 184)) else {
        return;
    };
    enable(fadt);
    unsafe {
        // 残っている起こす理由を消して、GPE を止める（すぐに電源が入り直さないように）
        for evt in [port(fadt, 56, 148), port(fadt, 60, 160)].into_iter().flatten() {
            io::outw(evt, FIXED_STATUS);
        }
        for (blk, len) in [(u32_at(fadt, 80), fadt[92]), (u32_at(fadt, 84), fadt[93])] {
            let (blk, half) = (blk as u16, len as u16 / 2);
            if blk != 0 {
                for i in 0..half {
                    io::outb(blk + half + i, 0);
                    io::outb(blk + i, 0xFF);
                }
            }
        }
        let controls = [(Some(pm1a), a), (pm1b, b)];
        for (port, typ) in controls {
            if let Some(port) = port {
                io::outw(port, io::inw(port) & !(SLP_TYP | SLP_EN) | typ << 10);
            }
        }
        for (port, _) in controls {
            if let Some(port) = port {
                io::outw(port, io::inw(port) | SLP_EN);
            }
        }
    }
    wait(|| false, 1000);
    log::text(b"ACPI: S5 failed");
}

// FADT の RESET_REG に書いて再起動する。できなければ返る
pub fn reset() {
    let Some(fadt) = fadt().filter(|f| f.len() >= 129 && u32_at(f, 112) & RESET_REG_SUP != 0) else {
        return;
    };
    if write_gas(&fadt[116..128], fadt[128]).is_some() {
        wait(|| false, 500);
    }
}
