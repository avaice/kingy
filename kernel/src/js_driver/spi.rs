// LPSS の SPI 転送。ACPI の機器名、メソッドと遅延は起動時の設定から得る。
use crate::log::Part as LogPart;
use crate::{acpi, light, lock, log, mouse, paging, power, timer, usb_keyboard};
use core::ptr::{read_volatile, write_volatile};
use driver::{
    Light, Pci,
    abi::{AcpiNode, AcpiOps},
};
use macbook::{
    light::step,
    lpss,
    topcase::{self, Bus, Event, Packet, TopCase},
};
#[derive(Clone, Copy)]
struct Plan {
    reports: macbook::trackpad::Reports,
    protocol: topcase::Protocol,
    accepted: [u8; 4],
    setup_us: u64,
    pulse_us: u64,
    vendor: u16,
    ids: [u16; 2],
    hid: [u8; 7],
    gpe: [u8; 4],
    status: [u8; 4],
    enable: [u8; 4],
    turnaround: u64,
    delay: u64,
    levels: [u8; 256],
}
static mut PLAN: Plan = Plan {
    reports: macbook::trackpad::Reports::EMPTY,
    protocol: topcase::Protocol::EMPTY,
    accepted: [0; 4],
    setup_us: 0,
    pulse_us: 0,
    vendor: 0,
    ids: [0; 2],
    hid: [0; 7],
    gpe: [0; 4],
    status: [0; 4],
    enable: [0; 4],
    turnaround: 0,
    delay: 0,
    levels: [0; 256],
};
fn plan() -> &'static Plan {
    unsafe { &*(&raw const PLAN) }
}
pub fn setup([op, i, a, b, c, d]: [u64; 6]) -> Option<u64> {
    let p = unsafe { &mut *(&raw mut PLAN) };
    match op {
        55 => {
            p.vendor = i as u16;
            p.ids = [a as u16, b as u16];
            p.hid[..4].copy_from_slice(&(c as u32).to_be_bytes());
            p.hid[4..].copy_from_slice(&(d as u32).to_be_bytes()[1..]);
        }
        56 if c <= 1000 && d <= 100_000 => {
            p.gpe = (i as u32).to_be_bytes();
            p.status = (a as u32).to_be_bytes();
            p.enable = (b as u32).to_be_bytes();
            p.turnaround = c;
            p.delay = d;
        }
        58 if i < 9 => p.reports.0[i as usize] = [a, b, c, d].map(|n| n as u32),
        59 if i < 4 => {
            let row = &mut p.protocol.requests[i as usize];
            for (bytes, n) in row.chunks_exact_mut(4).zip([a, b, c, d]) {
                bytes.copy_from_slice(&(n as u32).to_le_bytes());
            }
        }
        59 if i == 4 => {
            p.protocol.timeout = a;
            p.protocol.tries = b as usize;
            p.protocol.idle = c;
            p.protocol.active = d;
        }
        59 if i == 5 => {
            p.protocol.active_ms = a;
            p.protocol.model = b as usize;
            p.protocol.level = c as usize;
            p.accepted = (d as u32).to_be_bytes();
        }
        59 if i == 6 && (1..=1000).contains(&a) && (1..=1000).contains(&b) => {
            p.setup_us = a;
            p.pulse_us = b;
        }
        57 if i < 256 => p.levels[i as usize] = a as u8,
        _ => return None,
    }
    Some(0)
}
pub fn finish() {
    if plan().vendor != 0
        && plan().reports.valid()
        && plan().protocol.valid()
        && plan().setup_us > 0
    {
        unsafe {
            DEVICE.case = TopCase::with_reports(plan().reports, plan().protocol);
        }
        acpi::register(&plan().hid, &AcpiOps { found, tick });
    }
}
struct Registers(usize);

impl lpss::Registers for Registers {
    fn read(&mut self, register: usize) -> u32 {
        unsafe { read_volatile((self.0 + register) as *const u32) }
    }

    fn write(&mut self, register: usize, value: u32) {
        unsafe { write_volatile((self.0 + register) as *mut u32, value) }
    }
}

struct Spi {
    registers: Registers,
    event: u32, // 用があることを知らせる General-Purpose Event の番号
}

impl Bus for Spi {
    fn pending(&mut self) -> bool {
        acpi::event(self.event)
    }

    fn read(&mut self) -> Option<Packet> {
        let mut packet = [0; topcase::PACKET];
        lpss::select(&mut self.registers, true);
        timer::delay_us(plan().setup_us);
        let done = lpss::transfer(&mut self.registers, &[], &mut packet);
        lpss::select(&mut self.registers, false);
        acpi::clear_event(self.event);
        done.map(|()| packet)
    }

    fn write(&mut self, packet: &Packet) {
        let mut answer = [0; 4];
        // 命令の前に、クロックを送らずに CS を一度下げて戻す。
        lpss::select(&mut self.registers, true);
        timer::delay_us(plan().turnaround);
        lpss::select(&mut self.registers, false);
        timer::delay_us(plan().pulse_us);
        lpss::select(&mut self.registers, true);
        timer::delay_us(plan().setup_us);
        let done =
            lpss::transfer(&mut self.registers, packet, &mut [0; topcase::PACKET]).and_then(|()| {
                timer::delay_us(plan().turnaround);
                lpss::transfer(&mut self.registers, &[], &mut answer)
            });
        lpss::select(&mut self.registers, false);
        timer::delay_us(plan().turnaround);
        if done.is_none() || answer != plan().accepted {
            log::line(&[
                LogPart::Text(b"macbook_spi: command refused "),
                LogPart::Hex(u32::from_be_bytes(answer) as u64),
            ]);
        }
    }
}

struct Device {
    spi: Option<Spi>,
    case: TopCase,
    light: u32,
}

static mut DEVICE: Device = Device {
    spi: None,
    case: TopCase::with_reports(macbook::trackpad::Reports::EMPTY, topcase::Protocol::EMPTY),
    light: 0,
};

extern "C" fn change_light(_: Light, change: isize) {
    let device = unsafe { &mut *(&raw mut DEVICE) };
    device.light = step(device.light, 255, change, 0);
    show_light(device.light);
}

fn show_light(light: u32) {
    let level = plan().levels[light as usize];
    unsafe { (*(&raw mut DEVICE)).case.set_light(level) };
}

// キーボードバックライトを消す。復帰したら元の明るさに戻す
extern "C" fn change_sleep(asleep: bool) {
    let light = unsafe { DEVICE.light };
    if light != 0 {
        show_light(if asleep { 0 } else { light });
    }
}

// コントローラの電源を入れて、レジスタの番地を返す
fn power_on(pci: Pci) -> Option<Registers> {
    let (low, high) = (pci.read(0x10), pci.read(0x14));
    if low & 1 != 0 || pci.bar0() == 0 {
        return None;
    }
    if let Some(at) = pci.capability(1).filter(|&at| at <= 0xf8) {
        pci.write(at + 4, pci.read(at + 4) & !0b11);
        timer::delay_us(10_000);
        // 眠っていたら、番地が消えている
        pci.write(0x10, low);
        if low >> 1 & 0b11 == 0b10 {
            pci.write(0x14, high);
        }
    }
    pci.enable_memory_only();
    paging::map_mmio(pci.bar0(), lpss::SIZE).map(Registers)
}

extern "C" fn found(node: AcpiNode, parent: u32) -> bool {
    let device = unsafe { &mut *(&raw mut DEVICE) };
    let pci = Pci::new(0, (parent >> 16) as u8, parent as u8);
    let p = plan();
    if !lock::with(|| pci.vendor() == p.vendor && p.ids.contains(&pci.device_id())) {
        return false;
    }
    let Some(event) = acpi::driver_call(node, &p.gpe, None) else {
        return false;
    };
    let Some(mut registers) = lock::with(|| power_on(pci)) else {
        return false;
    };
    if acpi::driver_call(node, &p.status, None).unwrap_or(0) == 0 {
        if acpi::driver_call(node, &p.enable, Some(1)).is_none() {
            return false;
        }
        timer::delay_us(p.delay);
    }
    lpss::start(&mut registers);
    device.spi = Some(Spi {
        registers,
        event: event as u32,
    });
    light::register(Light::Keys, change_light);
    power::register(change_sleep);
    true
}

extern "C" fn tick() {
    static mut KEYS: usb_keyboard::Keys = usb_keyboard::Keys::NONE;
    let device = unsafe { &mut *(&raw mut DEVICE) };
    let Some(spi) = &mut device.spi else { return };
    device
        .case
        .poll(timer::ticks(), spi, &mut |event| match event {
            Event::Keys(report) => usb_keyboard::report(unsafe { &mut *(&raw mut KEYS) }, &report),
            Event::Touch(frame) => crate::touchpad::frame(&frame),
            Event::Model(model) => {
                log::line(&[LogPart::Text(b"spi: model "), LogPart::Number(model as u64)])
            }
            Event::Ready => crate::touchpad::start(mouse::connect(), plan().reports.size()),
            Event::Failed => log::text(b"spi: no answer"),
        });
}
