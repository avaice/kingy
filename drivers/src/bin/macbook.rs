// MacBook Pro 13"（Late 2013・Mid 2014）に固有のもの: 画面とキーボードバックライトの明るさ、内蔵のキーボードの fn とトラックパッド
// MacBook 12"（2017）では画面の明るさだけ。キーボードとトラックパッドは macbook_spi
// 画面は GPU が作る PWM（点滅の速さと、光っている割合）で、キーボードは SMC に頼んで変える
#![no_std]
#![no_main]

use core::ptr::{read_volatile, write_volatile};
use driver::{Light, Pci, UsbKeyboard, UsbTouchpad, abi::Control, api, api::LogPart};
use macbook::{keyboard::Keyboard, light::{ENABLE, OVERRIDE, Pwm, step}, smc, trackpad};
use touchpad::{Frame, Size};

driver::driver! {
    class: driver::class::DISPLAY,
    ids: [(0x8086, 0x0A2E), (0x8086, KABY_LAKE)], // Haswell の Iris 5100、HD 615
    probe: probe,
}

const KABY_LAKE: u16 = 0x591E;

const OWNER: u8 = 0x2C; // PCI の設定のうち、機器を組み込んだメーカー
const APPLE: u16 = 0x106B;

// CPU 側と PCH 側に PWM のレジスタがあり、光らせているのは PCH。明るさをどちらから取るかは OVERRIDE で決まる
const CPU_CONTROL: usize = 0x48250;
const CPU_DATA: usize = 0x48254;
const PCH_CONTROL: usize = 0xC8250;
const PCH_DATA: usize = 0xC8254;
const REGS_SIZE: usize = 0xC9000;

const KEY_LIGHT: &[u8; 4] = b"LKSB"; // 明るさ（0〜255）と 0 の、2バイト
const KEY_LIGHT_MAX: u32 = 255;

static mut REGS: usize = 0;
static mut ALWAYS_PCH: bool = false; // 明るさは PCH のレジスタだけで決まる（Skylake から。OVERRIDE はない）
static mut KEYS: Option<u32> = None; // キーボードバックライトの明るさ。変えられなければ None

fn read(reg: usize) -> u32 {
    unsafe { read_volatile((REGS + reg) as *const u32) }
}

fn write(reg: usize, value: u32) {
    unsafe { write_volatile((REGS + reg) as *mut u32, value) }
}

fn pwm() -> Pwm {
    let pch_control = read(PCH_CONTROL) | if unsafe { ALWAYS_PCH } { OVERRIDE } else { 0 };
    Pwm { pch_control, pch_data: read(PCH_DATA), cpu_control: read(CPU_CONTROL), cpu_data: read(CPU_DATA) }
}

struct Ports;

impl smc::Port for Ports {
    fn read(&mut self, port: u16) -> u8 {
        unsafe { api::inb(port) }
    }

    fn write(&mut self, port: u16, value: u8) {
        unsafe { api::outb(port, value) }
    }

    fn pause(&mut self) {
        api::delay_us(10);
    }
}

fn log_screen(text: &[u8], pwm: Pwm) {
    api::log(&[
        LogPart::Text(b"macbook: "), LogPart::Text(text),
        LogPart::Text(b" pch "), LogPart::Hex(pwm.pch_control as u64), LogPart::Text(b" "), LogPart::Hex(pwm.pch_data as u64),
        LogPart::Text(b" cpu "), LogPart::Hex(pwm.cpu_control as u64), LogPart::Text(b" "), LogPart::Hex(pwm.cpu_data as u64),
    ]);
}

fn change_screen(change: isize) {
    let before = pwm();
    if let Some(value) = before.stepped(change) {
        set_screen(before, value);
    }
}

fn set_screen(before: Pwm, value: u32) {
    write(PCH_DATA, before.with(value));
    if !before.overridden() {
        // 明るさを PCH のレジスタから取るようにして、CPU 側は止める
        write(PCH_CONTROL, before.pch_control | OVERRIDE);
        write(CPU_CONTROL, before.cpu_control & !ENABLE);
    }
}

fn change_keys(change: isize) {
    let Some(value) = (unsafe { KEYS }) else {
        return;
    };
    let next = step(value, KEY_LIGHT_MAX, change, 0);
    let done = set_keys(next);
    if done.is_none() {
        api::log(&[LogPart::Text(b"macbook: key light failed")]);
    }
    unsafe { KEYS = done.map(|_| next) };
}

fn set_keys(value: u32) -> Option<()> {
    smc::write(&mut Ports, KEY_LIGHT, &[value as u8, 0])
}

// 画面とキーボードのバックライトを消す。復帰したら元の明るさに戻す
fn change_sleep(asleep: bool) {
    static mut SCREEN: u32 = 0;
    let before = pwm();
    if let Some((value, _)) = before.brightness() {
        if asleep {
            unsafe { SCREEN = value };
        }
        set_screen(before, if asleep { 0 } else { unsafe { SCREEN } });
    }
    if let Some(value) = unsafe { KEYS }.filter(|&value| value != 0) {
        set_keys(if asleep { 0 } else { value });
    }
}

struct Keys(Option<Keyboard>);
struct Trackpad;

static mut KEYBOARD: Keys = Keys(None);
static mut TRACKPAD: Trackpad = Trackpad;

// 機器の準備ができる前に切り替えると無視される。だめだったら、長く待って試し直す（ms）
const WAITS: [u64; 3] = [20, 300, 1000];

// トラックパッドの形式を選ぶ。前の値を返す
fn set_mode(control: &mut Control, mode: u8) -> Option<u8> {
    const GET_REPORT: u8 = 1;
    const SET_REPORT: u8 = 9;
    let mut data = [0; trackpad::FEATURE_SIZE];
    control.send(0xA1, GET_REPORT, trackpad::FEATURE, 0, &mut data)?;
    let before = core::mem::replace(&mut data[0], mode);
    control.send(0x21, SET_REPORT, trackpad::FEATURE, 0, &mut data)?;
    Some(before)
}

impl UsbKeyboard for Keys {
    fn supports(&self, vendor: u16, product: u16) -> bool {
        macbook::is_internal(vendor, product)
    }

    fn open(&mut self, descriptor: &[u8]) -> bool {
        self.0 = Keyboard::new(descriptor);
        self.0.is_some()
    }

    fn keys(&mut self, report: &[u8]) -> Option<[u8; 8]> {
        self.0.as_mut()?.boot_report(report)
    }
}

impl UsbTouchpad for Trackpad {
    fn supports(&self, vendor: u16, product: u16) -> bool {
        macbook::is_internal(vendor, product)
    }

    fn pad(&self) -> (u8, Size) {
        (trackpad::ENDPOINT, trackpad::SIZE)
    }

    fn wait(&self, tries: usize) -> Option<u64> {
        WAITS.get(tries).copied()
    }

    fn switch(&mut self, control: &mut Control) -> bool {
        set_mode(control, trackpad::MOUSE);
        api::delay_us(2000);
        set_mode(control, trackpad::FINGERS).is_some()
    }

    fn fingers(&self, report: &[u8]) -> Option<Frame> {
        trackpad::decode(report)
    }
}

fn probe(pci: Pci) -> bool {
    let base = pci.bar0();
    if pci.read(OWNER) as u16 != APPLE || pci.read(0x10) & 1 != 0 || base == 0 {
        return false;
    }
    let Some(regs) = api::map_mmio(base, REGS_SIZE) else {
        return false;
    };
    let kaby_lake = pci.device_id() == KABY_LAKE;
    unsafe { (REGS, ALWAYS_PCH) = (regs, kaby_lake) };
    let pwm = pwm();
    log_screen(if pwm.brightness().is_some() { b"screen" } else { b"screen not adjustable" }, pwm);
    if pwm.brightness().is_some() {
        api::register_light(Light::Screen, change_screen);
    }
    if kaby_lake && pwm.brightness().is_none() {
        return false;
    }
    api::register_sleep(change_sleep);
    if kaby_lake {
        return true;
    }
    let keys = smc::size(&mut Ports, KEY_LIGHT);
    api::log(&[LogPart::Text(if keys == Some(2) { b"macbook: key light ready" } else { b"macbook: no key light" })]);
    if keys == Some(2) {
        unsafe { KEYS = Some(0) };
        api::register_light(Light::Keys, change_keys);
    }
    api::register_usb_keyboard(unsafe { &mut *(&raw mut KEYBOARD) });
    api::register_usb_touchpad(unsafe { &mut *(&raw mut TRACKPAD) });
    true
}
