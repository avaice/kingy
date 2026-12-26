// MacBook 12" の、SPI でつながったキーボードとトラックパッド
// 機器（APP000D）は ACPI の表にあり、SPI のコントローラは PCI の機器。話し方は crates/macbook の topcase
#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use driver::{AcpiDevice, Light, Pci, abi::AcpiNode, api, api::LogPart};
use macbook::{light::step, lpss, topcase::{self, Bus, Event, Packet, TopCase}};

const CONTROLLERS: [(u16, u16); 2] = [(0x8086, 0x9D29), (0x8086, 0x9D2A)]; // Sunrise Point-LP の SPI 0・1

driver::driver! {
    class: driver::class::SIGNAL_PROCESSING,
    ids: CONTROLLERS,
    probe: probe,
}

const TOPCASE: &[u8; 7] = b"APP000D";

const POWER: u8 = 1; // 電源の機能の番号（PCI の Capabilities）
const LIGHT_MAX: u32 = 255;
const LIGHT_MIN: u32 = 32; // これより小さいと光らない
const TURNAROUND: u64 = 100; // 書くのと読むのを切り替えるときに待つ時間（マイクロ秒）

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
        api::acpi_event(self.event)
    }

    fn read(&mut self) -> Option<Packet> {
        let mut packet = [0; topcase::PACKET];
        lpss::select(&mut self.registers, true);
        api::delay_us(10);
        let done = lpss::transfer(&mut self.registers, &[], &mut packet);
        lpss::select(&mut self.registers, false);
        api::clear_acpi_event(self.event);
        done.map(|()| packet)
    }

    fn write(&mut self, packet: &Packet) {
        let mut answer = [0; topcase::ACCEPTED.len()];
        // 命令の前に、クロックを送らずに CS を一度下げて戻す。
        lpss::select(&mut self.registers, true);
        api::delay_us(TURNAROUND);
        lpss::select(&mut self.registers, false);
        api::delay_us(20);
        lpss::select(&mut self.registers, true);
        api::delay_us(10);
        let done = lpss::transfer(&mut self.registers, packet, &mut [0; topcase::PACKET]).and_then(|()| {
            api::delay_us(TURNAROUND);
            lpss::transfer(&mut self.registers, &[], &mut answer)
        });
        lpss::select(&mut self.registers, false);
        api::delay_us(TURNAROUND);
        if done.is_none() || answer != topcase::ACCEPTED {
            api::log(&[LogPart::Text(b"macbook_spi: command refused "), LogPart::Hex(u32::from_be_bytes(answer) as u64)]);
        }
    }
}

struct Device {
    spi: Option<Spi>,
    case: TopCase,
    light: u32,
}

static mut DEVICE: Device = Device { spi: None, case: TopCase::new(), light: 0 };

fn change_light(change: isize) {
    let device = unsafe { &mut *(&raw mut DEVICE) };
    device.light = step(device.light, LIGHT_MAX, change, 0);
    show_light(device.light);
}

fn show_light(light: u32) {
    let level = if light == 0 { 0 } else { (LIGHT_MIN + light * (LIGHT_MAX - LIGHT_MIN) / LIGHT_MAX) as u8 };
    unsafe { (*(&raw mut DEVICE)).case.set_light(level) };
}

// キーボードバックライトを消す。復帰したら元の明るさに戻す
fn change_sleep(asleep: bool) {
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
    if let Some(at) = pci.capability(POWER) {
        pci.write(at + 4, pci.read(at + 4) & !0b11);
        api::delay_us(10_000);
        // 眠っていたら、番地が消えている
        pci.write(0x10, low);
        if low >> 1 & 0b11 == 0b10 {
            pci.write(0x14, high);
        }
    }
    pci.enable_memory_only();
    api::map_mmio(pci.bar0(), lpss::SIZE).map(Registers)
}

impl AcpiDevice for Device {
    fn found(&mut self, node: AcpiNode, parent: u32) -> bool {
        let pci = Pci::new(0, (parent >> 16) as u8, parent as u8);
        let known = api::masked(|| CONTROLLERS.contains(&(pci.vendor(), pci.device_id())));
        let event = api::acpi_call(node, b"_GPE", None);
        let (true, Some(event)) = (known, event) else {
            api::log(&[LogPart::Text(b"macbook_spi: unknown controller at "), LogPart::Hex(parent as u64)]);
            return false;
        };
        let Some(mut registers) = api::masked(|| power_on(pci)) else {
            api::log(&[LogPart::Text(b"macbook_spi: no registers")]);
            return false;
        };
        // SIST: SPI で話せるようになっているか。SIEN(1): そうする
        if api::acpi_call(node, b"SIST", None).unwrap_or(0) == 0 {
            if api::acpi_call(node, b"SIEN", Some(1)).is_none() {
                api::log(&[LogPart::Text(b"macbook_spi: cannot enable")]);
                return false;
            }
            api::delay_us(50_000);
        }
        lpss::start(&mut registers);
        self.spi = Some(Spi { registers, event: event as u32 });
        api::log(&[LogPart::Text(b"macbook_spi: controller at "), LogPart::Hex(parent as u64), LogPart::Text(b" event "), LogPart::Number(event)]);
        api::register_light(Light::Keys, change_light);
        api::register_sleep(change_sleep);
        true
    }

    fn tick(&mut self) {
        let Some(spi) = &mut self.spi else { return };
        self.case.poll(api::now(), spi, &mut |event| match event {
            Event::Keys(report) => api::keys(&report),
            Event::Touch(frame) => api::touchpad(&frame),
            Event::Model(model) => api::log(&[LogPart::Text(b"macbook_spi: trackpad model "), LogPart::Number(model as u64)]),
            Event::Ready => {
                api::log(&[LogPart::Text(b"macbook_spi: trackpad ready")]);
                api::start_touchpad(topcase::SIZE);
            }
            Event::Failed => api::log(&[LogPart::Text(b"macbook_spi: no answer")]),
        });
    }
}

fn probe(_: Pci) -> bool {
    api::register_acpi(TOPCASE, unsafe { &mut *(&raw mut DEVICE) });
    true
}
