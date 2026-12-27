// PWM と SMC の操作、割り込み中の USB レポート変換。
use crate::{hid, io, light, paging, pci, power, timer, usb_touchpad};
use ::touchpad::{Frame, Size};
use driver::{
    Light,
    abi::{Bytes, Control, UsbKeyboardOps, UsbTouchpadOps},
};
use macbook::{
    keyboard::Keyboard,
    light::{ENABLE, OVERRIDE, Pwm, step},
    smc, trackpad,
};

struct Ports;
impl smc::Port for Ports {
    fn read(&mut self, p: u16) -> u8 {
        unsafe { io::inb(p) }
    }
    fn write(&mut self, p: u16, v: u8) {
        unsafe { io::outb(p, v) }
    }
    fn pause(&mut self) {
        timer::delay_us(10);
    }
}

#[derive(Clone, Copy)]
struct Lights {
    pch: usize,
    cpu: usize,
    forced: bool,
    screen: u32,
    key: [u8; 4],
    max: u32,
    keys: Option<u32>,
}
static mut LIGHTS: Option<Lights> = None;
impl Lights {
    fn pwm(self) -> Pwm {
        let read = |p: usize| unsafe { (p as *const u32).read_volatile() };
        Pwm {
            pch_control: read(self.pch) | if self.forced { OVERRIDE } else { 0 },
            pch_data: read(self.pch + 4),
            cpu_control: read(self.cpu),
            cpu_data: read(self.cpu + 4),
        }
    }
    fn screen(self, before: Pwm, value: u32) {
        let write = |p: usize, v: u32| unsafe { (p as *mut u32).write_volatile(v) };
        write(self.pch + 4, before.with(value));
        if !before.overridden() {
            write(self.pch, before.pch_control | OVERRIDE);
            write(self.cpu, before.cpu_control & !ENABLE);
        }
    }
    fn set(self, value: u32) -> Option<()> {
        smc::write(&mut Ports, &self.key, &[value as u8, 0])
    }
}
extern "C" fn change(light: Light, by: isize) {
    let Some(l) = (unsafe { (*(&raw mut LIGHTS)).as_mut() }) else {
        return;
    };
    match light {
        Light::Screen => {
            let before = l.pwm();
            let mapped = before
                .brightness()
                .and_then(|(v, m)| super::profiles::brightness(v, m, by));
            if let Some(n) = mapped.or_else(|| before.stepped(by)) {
                l.screen(before, n);
            }
        }
        Light::Keys => {
            if let Some(n) = l.keys {
                let next = step(n, l.max, by, 0);
                l.keys = l.set(next).map(|_| next);
            }
        }
    }
}
extern "C" fn sleep(asleep: bool) {
    let Some(l) = (unsafe { (*(&raw mut LIGHTS)).as_mut() }) else {
        return;
    };
    let before = l.pwm();
    if let Some((v, _)) = before.brightness() {
        if asleep {
            l.screen = v;
        }
        l.screen(before, if asleep { 0 } else { l.screen });
    }
    if let Some(v) = l.keys.filter(|v| *v != 0) {
        let _ = l.set(if asleep { 0 } else { v });
    }
}

#[derive(Clone, Copy)]
struct Usb {
    reports: trackpad::Reports,
    vendor: u16,
    first: u16,
    last: u16,
    endpoint: u8,
    feature: u16,
    waits: [u64; 3],
    mouse: u8,
    fingers: u8,
}
static mut USB: Option<Usb> = None;
static mut KEYBOARD: Option<Keyboard> = None;
extern "C" fn supports(v: u16, p: u16) -> bool {
    unsafe { USB }.is_some_and(|u| u.vendor == v && (u.first..=u.last).contains(&p))
}
extern "C" fn open(bytes: Bytes) -> bool {
    unsafe {
        KEYBOARD = Keyboard::usb(bytes.get(), USB.unwrap().reports);
        (*(&raw const KEYBOARD)).is_some()
    }
}
extern "C" fn keys(bytes: Bytes, out: &mut [u8; 8]) -> bool {
    let Some(report) = (unsafe {
        (*(&raw mut KEYBOARD))
            .as_mut()
            .and_then(|k| k.boot_report(bytes.get()))
    }) else {
        return false;
    };
    *out = report;
    true
}
extern "C" fn pad(s: &mut Size) -> u8 {
    *s = unsafe { USB.unwrap().reports.size() };
    unsafe { USB.unwrap().endpoint }
}
extern "C" fn wait(n: usize) -> i64 {
    unsafe { USB.unwrap().waits.get(n).map_or(-1, |&v| v as i64) }
}
extern "C" fn switch(control: &mut Control) -> bool {
    let u = unsafe { USB.unwrap() };
    let mut mode = |n| {
        let mut bytes = [0; 8];
        control.send(0xa1, 1, u.feature, 0, &mut bytes)?;
        bytes[0] = n;
        control.send(0x21, 9, u.feature, 0, &mut bytes)
    };
    let _ = mode(u.mouse);
    timer::delay_us(2000);
    mode(u.fingers).is_some()
}
extern "C" fn fingers(bytes: Bytes, out: &mut Frame) -> bool {
    let Some(frame) = (unsafe { USB.unwrap().reports.decode(bytes.get()) }) else {
        return false;
    };
    *out = frame;
    true
}

pub fn setup([op, i, a, b, c, d]: [u64; 6]) -> Option<u64> {
    match op {
        50 if a <= 1 << 20 && [b, c].iter().all(|v| v % 4 == 0 && *v + 8 <= a) => {
            let pci = pci::function(i as usize)?;
            if pci.class() != driver::class::DISPLAY || pci.read(0x10) & 1 != 0 {
                return None;
            }
            let base = paging::map_mmio(pci.bar0(), a as usize)?;
            let l = Lights {
                pch: base + b as usize,
                cpu: base + c as usize,
                forced: d != 0,
                screen: 0,
                key: [0; 4],
                max: 0,
                keys: None,
            };
            if l.forced && l.pwm().brightness().is_none() {
                return None;
            }
            unsafe {
                super::profiles::panel(pci);
                LIGHTS = Some(l);
            }
        }
        51 if a <= 255 => unsafe {
            let l = (*(&raw mut LIGHTS)).as_mut()?;
            l.key = (i as u32).to_be_bytes();
            l.max = a as u32;
            if smc::size(&mut Ports, &l.key) == Some(2) {
                l.keys = Some(0);
            }
        },
        52 if a <= b => unsafe {
            USB = Some(Usb {
                reports: trackpad::Reports::EMPTY,
                vendor: i as u16,
                first: a as u16,
                last: b as u16,
                endpoint: c as u8,
                feature: d as u16,
                waits: [0; 3],
                mouse: 0,
                fingers: 0,
            })
        },
        53 => unsafe {
            let u = (*(&raw mut USB)).as_mut()?;
            u.waits = [i, a, b];
            u.mouse = c as u8;
            u.fingers = d as u8;
        },
        54 if i < 9 => unsafe {
            (*(&raw mut USB)).as_mut()?.reports.0[i as usize] = [a, b, c, d].map(|n| n as u32);
        },
        _ => return None,
    }
    Some(0)
}
pub fn finish() {
    if let Some(l) = unsafe { LIGHTS } {
        if l.pwm().brightness().is_some() {
            light::register(Light::Screen, change);
        }
        if l.keys.is_some() {
            light::register(Light::Keys, change);
        }
        power::register(sleep);
    }
    if unsafe { USB }.is_some_and(|u| u.reports.valid()) {
        hid::register(&UsbKeyboardOps {
            supports,
            open,
            keys,
        });
        usb_touchpad::register(&UsbTouchpadOps {
            supports,
            pad,
            wait,
            switch,
            fingers,
        });
    }
}
