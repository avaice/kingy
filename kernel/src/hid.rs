// USB マウス（HID）。機器がマウスかを調べて、届いたレポートを動き・ボタン・ホイールに分ける
use crate::{log, memory, mouse, usb::{self, Endpoint, Host, GET_DESCRIPTOR}};

const SET_PROTOCOL: u8 = 11;

const INTERFACE: u8 = 4;
const ENDPOINT: u8 = 5;
const HID: u8 = 0x21;
const REPORT: u8 = 0x22;

const HID_CLASS: u8 = 3;
const PROTOCOL_KEYBOARD: u8 = 1;
const PROTOCOL_MOUSE: u8 = 2;

// Usage（上位16bit = ページ）
const X: u32 = 0x0001_0030;
const Y: u32 = 0x0001_0031;
const WHEEL: u32 = 0x0001_0038;
const BUTTON: u32 = 0x0009_0000; // 下位16bit = ボタンの番号（1 から）

pub const MAX_REPORT: usize = 64; // 1回に受け取る最大

// レポートの中の、値の場所（bit 単位）
#[derive(Clone, Copy)]
struct Field {
    offset: u16,
    size: u16,
}

impl Field {
    fn read(self, data: &[u8]) -> Option<i32> {
        let (offset, size) = (self.offset as usize, self.size as usize);
        if size == 0 || size > 32 || offset + size > data.len() * 8 {
            return None;
        }
        let value = (0..size).fold(0u32, |value, i| {
            let bit = offset + i;
            value | ((data[bit / 8] >> (bit % 8) & 1) as u32) << i
        });
        let unused = 32 - size;
        Some((value << unused) as i32 >> unused)
    }
}

#[derive(Clone, Copy)]
pub struct Layout {
    id: u8, // レポートの番号。0 = 番号なし
    buttons: [Option<Field>; 3], // 左・右・中
    x: Option<Field>,
    y: Option<Field>,
    wheel: Option<Field>,
}

impl Layout {
    const fn new(id: u8) -> Layout {
        Layout { id, buttons: [None; 3], x: None, y: None, wheel: None }
    }

    // ブートプロトコル: ボタン・X・Y が1バイトずつ
    const fn boot() -> Layout {
        const fn field(offset: u16, size: u16) -> Option<Field> {
            Some(Field { offset, size })
        }
        Layout { id: 0, buttons: [field(0, 1), field(1, 1), field(2, 1)], x: field(8, 8), y: field(16, 8), wheel: None }
    }

    fn complete(&self) -> bool {
        self.x.is_some() && self.y.is_some()
    }

    // 届いたレポートをマウスの動きとして渡す
    pub fn report(&self, source: usize, data: &[u8]) {
        if self.id != 0 && data.first() != Some(&self.id) {
            return;
        }
        let read = |field: Option<Field>| field.and_then(|field| field.read(data));
        let (Some(dx), Some(dy)) = (read(self.x), read(self.y)) else { return };
        let buttons = (0..3).fold(0, |buttons, i| buttons | ((read(self.buttons[i]).unwrap_or(0) != 0) as u8) << i);
        let wheel = read(self.wheel).unwrap_or(0).clamp(-127, 127) as i8;
        mouse::push(source, buttons, dx, dy, -wheel); // HID のホイールは奥に回すと正
    }
}

#[derive(Clone, Copy, Default)]
struct Globals {
    page: u32,
    size: usize,
    count: usize,
    id: u8,
}

// レポートディスクリプタから、相対座標の X・Y を持つレポートを探す
fn parse(desc: &[u8]) -> Option<Layout> {
    let mut globals = Globals::default();
    let mut stack = [Globals::default(); 4];
    let mut depth = 0;
    let mut usages = [0u32; 16];
    let mut usage_count = 0;
    let mut range = (0u32, 0u32);
    let mut lengths = [(0u8, 0usize); 16]; // レポートの番号ごとの、ここまでの長さ（bit）
    let mut reports = 0;
    let mut layout = Layout::new(0);

    let mut pos = 0;
    while pos < desc.len() {
        let prefix = desc[pos];
        if prefix == 0xFE {
            pos += 3 + *desc.get(pos + 1)? as usize; // 長い項目は使わない
            continue;
        }
        let size = [0, 1, 2, 4][(prefix & 0b11) as usize];
        let bytes = desc.get(pos + 1..pos + 1 + size)?;
        let value = bytes.iter().rev().fold(0u32, |value, &byte| value << 8 | byte as u32);
        pos += 1 + size;

        match prefix & 0xFC {
            0x04 => globals.page = value << 16,
            0x74 => globals.size = value as usize,
            0x94 => globals.count = value as usize,
            0x84 => {
                globals.id = value as u8;
                if !layout.complete() {
                    layout = Layout::new(globals.id);
                }
            }
            0xA4 => {
                *stack.get_mut(depth)? = globals;
                depth += 1;
            }
            0xB4 => {
                depth = depth.checked_sub(1)?;
                globals = stack[depth];
            }
            0x08 => {
                if let Some(usage) = usages.get_mut(usage_count) {
                    *usage = value;
                    usage_count += 1;
                }
            }
            0x18 => range.0 = value,
            0x28 => range.1 = value,
            // Input
            0x80 => {
                let index = match (0..reports).find(|&i| lengths[i].0 == globals.id) {
                    Some(index) => index,
                    None => {
                        *lengths.get_mut(reports)? = (globals.id, if globals.id != 0 { 8 } else { 0 });
                        reports += 1;
                        reports - 1
                    }
                };
                let start = lengths[index].1;
                lengths[index].1 = start.checked_add(globals.size.checked_mul(globals.count)?)?;
                let (constant, variable, relative) = (value & 1 != 0, value & 2 != 0, value & 4 != 0);
                if !constant && variable && layout.id == globals.id {
                    for i in 0..globals.count.min(MAX_REPORT * 8) {
                        let usage = if usage_count > 0 {
                            usages[i.min(usage_count - 1)]
                        } else {
                            range.0.saturating_add(i as u32).min(range.1)
                        };
                        let usage = if usage >> 16 == 0 { globals.page | usage } else { usage };
                        let place = match usage {
                            X if relative => &mut layout.x,
                            Y if relative => &mut layout.y,
                            WHEEL if relative => &mut layout.wheel,
                            _ if (1..=3).contains(&usage.wrapping_sub(BUTTON)) => &mut layout.buttons[(usage - BUTTON - 1) as usize],
                            _ => continue,
                        };
                        let (Ok(offset), Ok(size)) = (u16::try_from(start + i * globals.size), u16::try_from(globals.size)) else { return None };
                        place.get_or_insert(Field { offset, size });
                    }
                }
            }
            _ => {}
        }
        // 使い道（Usage）の指定は、次の Main 項目までしか効かない
        if prefix & 0x0C == 0 {
            usage_count = 0;
            range = (0, 0);
        }
    }
    layout.complete().then_some(layout)
}

pub struct Mouse {
    pub endpoint: Endpoint,
    pub layout: Layout,
}

impl Mouse {
    pub fn report_size(&self) -> usize {
        (self.endpoint.max_packet as usize).min(MAX_REPORT)
    }
}

// つないで使っているマウス
pub struct Attached<D> {
    pub port: usize,
    pub device: D,
    pub mouse: Mouse,
    pub source: usize,
    pub dead: bool, // 返事がなくなった
}

impl<D> Attached<D> {
    pub fn new(port: usize, device: D, mouse: Mouse) -> Attached<D> {
        Attached { port, device, mouse, source: mouse::connect(), dead: false }
    }

    pub fn report(&self, buffer: usize, length: usize) {
        let data = unsafe { core::slice::from_raw_parts(buffer as *const u8, length) };
        self.mouse.layout.report(self.source, data);
    }

    // 機器を返して、押されたままのボタンを離す
    pub fn detach(self) -> D {
        mouse::disconnect(self.source);
        self.device
    }
}

#[derive(Clone, Copy)]
struct Interface {
    number: u8,
    boot: bool,
    protocol: u8,
    report: usize, // レポートディスクリプタの長さ
    endpoint: Option<Endpoint>,
}

// 機器がマウスなら使い始める。マウスでなければ機器を返す
pub fn attach<H: Host>(host: &mut H, port: usize, mut device: H::Device) -> Option<H::Device> {
    identify(host, port, &mut device);
    if !H::MICE {
        return Some(device);
    }
    match open(host, &mut device) {
        Some(mouse) => {
            host.attach_mouse(port, device, mouse);
            None
        }
        None => Some(device),
    }
}

// 機器の種類をログに残す（実機で原因を絞るため）。最初にこれを読まれる前提の機器もある
fn identify<H: Host>(host: &mut H, port: usize, device: &mut H::Device) {
    if host.control(device, 0x80, GET_DESCRIPTOR, 0x0100, 0, 18).is_none() {
        return;
    }
    let desc = unsafe { core::slice::from_raw_parts(H::buffer(device) as *const u8, 18) };
    let word = |at: usize| log::Part::Hex(u16::from_le_bytes([desc[at], desc[at + 1]]) as u64);
    log::line(&[
        log::Part::Text(b"usb: port "), log::Part::Number(port as u64),
        log::Part::Text(b" vendor "), word(8), log::Part::Text(b" product "), word(10),
        log::Part::Text(b" class "), log::Part::Hex(desc[4] as u64),
    ]);
}

fn open<H: Host>(host: &mut H, device: &mut H::Device) -> Option<Mouse> {
    let desc = usb::read_configuration(host, device)?;
    let configuration = desc[5];
    let mut interfaces = [None::<Interface>; 8];
    let mut count = 0;
    let mut current = None; // 今読んでいるインターフェース
    for desc in usb::descriptors(desc) {
        match desc[1] {
            INTERFACE if desc.len() >= 9 => {
                let wanted = desc[3] == 0 && desc[5] == HID_CLASS && desc[7] != PROTOCOL_KEYBOARD && count < interfaces.len();
                current = wanted.then_some(count);
                if wanted {
                    interfaces[count] = Some(Interface { number: desc[2], boot: desc[6] == 1, protocol: desc[7], report: 0, endpoint: None });
                    count += 1;
                }
            }
            kind => {
                let Some(interface) = current.and_then(|i| interfaces[i].as_mut()) else { continue };
                if kind == HID && desc.len() >= 9 && desc[6] == REPORT {
                    interface.report = u16::from_le_bytes([desc[7], desc[8]]) as usize;
                } else if kind == ENDPOINT {
                    // Interrupt IN
                    if let Some(endpoint) = Endpoint::parse(desc).filter(|e| e.attributes & 0b11 == 3 && e.address & 0x80 != 0) {
                        interface.endpoint.get_or_insert(endpoint);
                    }
                }
            }
        }
    }

    // マウスと名乗るものを先に調べる
    let interfaces = &interfaces[..count];
    let named = |named: bool| interfaces.iter().flatten().filter(move |i| (i.protocol == PROTOCOL_MOUSE) == named);
    for interface in named(true).chain(named(false)) {
        let Some(endpoint) = interface.endpoint else { continue };
        let mut layout = None;
        if (1..=memory::PAGE_SIZE).contains(&interface.report)
            && host.control(device, 0x81, GET_DESCRIPTOR, (REPORT as u16) << 8, interface.number as u16, interface.report as u16).is_some()
        {
            layout = parse(unsafe { core::slice::from_raw_parts(H::buffer(device) as *const u8, interface.report) });
        }
        let boot = layout.is_none() && interface.boot && interface.protocol == PROTOCOL_MOUSE;
        if boot {
            layout = Some(Layout::boot());
        }
        let Some(layout) = layout else { continue };
        host.configure(device, configuration, &[endpoint])?;
        if boot {
            host.control(device, 0x21, SET_PROTOCOL, 0, interface.number as u16, 0)?;
        }
        return Some(Mouse { endpoint, layout });
    }
    None
}
