// USB のマウスとキーボード（HID）。機器がどちらを持つかを調べて、届いたレポートを mouse・usb_keyboard に渡す
use crate::{log, memory, mouse, usb::{self, Endpoint, Host, GET_DESCRIPTOR}, usb_keyboard::{self, Keys}, usb_touchpad::{self, Received}};
use driver::abi::{UsbKeyboardOps, UsbTouchpadOps};

// 接続時の記述子だけを保存する。入力レポートを列挙用の領域に写さない。
const INFO:usize=268;
static mut SEEN:[[u8;INFO];32]=[[0;INFO];32];
fn remember(id:(u16,u16),iface:&Interface,descriptor:&[u8]){
    let Some(ep)=iface.endpoint else{return};
    let mut row=[0;INFO];
    row[0..2].copy_from_slice(&id.0.to_le_bytes());
    row[2..4].copy_from_slice(&id.1.to_le_bytes());
    row[4..8].copy_from_slice(&[iface.number,iface.protocol,ep.address,ep.interval]);
    row[8..10].copy_from_slice(&ep.max_packet.to_le_bytes());
    let n=descriptor.len().min(INFO-12);
    row[10..12].copy_from_slice(&(n as u16).to_le_bytes());
    row[12..12+n].copy_from_slice(&descriptor[..n]);
    crate::lock::with(||{
        let seen=unsafe{&mut *(&raw mut SEEN)};
        if let Some(i)=seen.iter().position(|r|r[..5]==row[..5] || r[6]==0){
            if n>0 || seen[i][6]==0{seen[i]=row;}
        }
    });
}
pub fn inventory(buf:&mut [u8])->u64{
    let mut n=0;
    for (out,row) in buf.chunks_exact_mut(INFO).zip(unsafe{&*(&raw const SEEN)}){
        if row[6]==0{break;}
        out.copy_from_slice(row);
        n+=1;
    }
    n
}

const SET_IDLE: u8 = 10;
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

pub const MAX_DRIVERS: usize = 8;
// 独自の形式を持つキーボードのドライバ（合うものがなければ、決まった形式で使う）
static mut KEYBOARDS: [Option<&'static UsbKeyboardOps>; MAX_DRIVERS] = [None; MAX_DRIVERS];

pub fn register(ops: &'static UsbKeyboardOps) {
    match unsafe { (*(&raw mut KEYBOARDS)).iter_mut().find(|slot| slot.is_none()) } {
        Some(slot) => *slot = Some(ops),
        None => log::text(b"usb: too many keyboard drivers"),
    }
}

fn keyboard_driver(vendor: u16, product: u16) -> Option<&'static UsbKeyboardOps> {
    unsafe { KEYBOARDS }.into_iter().flatten().find(|ops| ops.supports(vendor, product))
}

pub const MAX_REPORT: usize = 512; // 1回に受け取る最大（トラックパッドは 16 本の指で 478 バイト）
const SHORT_REPORT: usize = 64;   // トラックパッドのほかは、ここまで
pub const MAX_INPUTS: usize = 3;  // 1つの機器で使う入力（マウスとキーボードを1つずつと、トラックパッドのマウスの口）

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
    stream:Option<usize>,
    id: u8, // レポートの番号。0 = 番号なし
    buttons: [Option<Field>; 3], // 左・右・中
    x: Option<Field>,
    y: Option<Field>,
    wheel: Option<Field>,
}

impl Layout {
    const fn new(id: u8) -> Layout {
        Layout { stream:None,id, buttons: [None; 3], x: None, y: None, wheel: None }
    }

    // ブートプロトコル: ボタン・X・Y が1バイトずつ
    const fn boot() -> Layout {
        const fn field(offset: u16, size: u16) -> Option<Field> {
            Some(Field { offset, size })
        }
        Layout { stream:None,id: 0, buttons: [field(0, 1), field(1, 1), field(2, 1)], x: field(8, 8), y: field(16, 8), wheel: None }
    }

    fn complete(&self) -> bool {
        self.x.is_some() && self.y.is_some()
    }

    // 届いたレポートをマウスの動きとして渡す
    pub fn report(&self, source: usize, data: &[u8]) {
        if self.id != 0 && data.first() != Some(&self.id) {
            return;
        }
        if self.stream.is_some_and(|slot|crate::js_driver::profiles::pointer::submit(slot,source,data)){return;}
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
                    for i in 0..globals.count.min(SHORT_REPORT * 8) {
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

#[derive(Clone, Copy)]
enum Kind {
    // source は mouse::connect の番号。pad は、指の位置が届く形式にしたトラックパッド
    Mouse { layout: Layout, source: usize, pad: Option<&'static UsbTouchpadOps> },
    Keyboard { keys: Keys, special: Option<&'static UsbKeyboardOps> }, // special は、ドライバが読む独自の形式のもの
}

// 機器の中の、レポートを送ってくる口1つ
#[derive(Clone, Copy)]
pub struct Input {
    pub endpoint: Endpoint,
    kind: Kind,
}

impl Input {
    pub fn report_size(&self) -> usize {
        if matches!(self.kind, Kind::Mouse { pad: Some(_), .. }) {
            return MAX_REPORT; // いくつものパケットに分かれて届く
        }
        (self.endpoint.max_packet as usize).min(SHORT_REPORT)
    }
}

// 機器が持つ入力。前に詰めて、マウスを先に置く
pub type Inputs = [Option<Input>; MAX_INPUTS];

// index 番の入力のレポートを受け取る場所（機器のやりとり用のページの中）
pub fn report_buffer(buffer: usize, index: usize) -> usize {
    buffer + index * MAX_REPORT
}

// つないで使っているマウス・キーボード
pub struct Attached<D> {
    pub port: usize,
    pub device: D,
    pub inputs: Inputs,
    pub dead: bool, // 返事がなくなった
}

impl<D> Attached<D> {
    pub fn new(port: usize, device: D, mut inputs: Inputs) -> Attached<D> {
        for input in inputs.iter_mut().flatten() {
            if let Kind::Mouse { source, pad, .. } = &mut input.kind {
                *source = mouse::connect();
                if let Some(ops) = pad {
                    usb_touchpad::start(*source, ops);
                }
            }
        }
        Attached { port, device, inputs, dead: false }
    }

    // index 番の入力に届いたレポートを渡す
    pub fn report(&mut self, index: usize, buffer: usize, length: usize) {
        let Some(input) = self.inputs.get_mut(index).and_then(Option::as_mut) else { return };
        let data = unsafe { core::slice::from_raw_parts(buffer as *const u8, length) };
        match &mut input.kind {
            Kind::Mouse { layout, source, pad } => match pad.map_or(Received::Mouse, |_| usb_touchpad::report(data)) {
                Received::Done => {}
                Received::Mouse => layout.report(*source, data),
                Received::Retry => self.dead = true,
            },
            Kind::Keyboard { keys, special } => {
                let converted = special.map(|ops| ops.keys(data));
                let report = match &converted {
                    None => data,
                    Some(Some(report)) => report,
                    Some(None) => return,
                };
                usb_keyboard::report(keys, report);
            }
        }
    }

    // 機器を返して、押されたままのボタン・キーを離す
    pub fn detach(self) -> D {
        for input in self.inputs.iter().flatten() {
            match &input.kind {
                Kind::Mouse { source, pad, .. } => {
                    if pad.is_some() {
                        usb_touchpad::stop();
                    }
                    crate::js_driver::profiles::pointer::detach(*source);
                    mouse::disconnect(*source);
                }
                Kind::Keyboard { keys, .. } => usb_keyboard::release(keys),
            }
        }
        self.device
    }
}

// 独自の形式のキーボードを、ドライバが読めるか
fn special_keyboard<H: Host>(host: &mut H, device: &mut H::Device, ops: &UsbKeyboardOps, interface: &Interface) -> bool {
    (1..=memory::PAGE_SIZE).contains(&interface.report)
        && host.control(device, 0x81, GET_DESCRIPTOR, (REPORT as u16) << 8, interface.number as u16, interface.report as u16).is_some()
        && ops.open(unsafe { core::slice::from_raw_parts(H::buffer(device) as *const u8, interface.report) })
}

#[derive(Clone, Copy)]
struct Interface {
    number: u8,
    boot: bool,
    protocol: u8,
    report: usize, // レポートディスクリプタの長さ
    endpoint: Option<Endpoint>,
}

// 機器がマウスかキーボードなら使い始める。どちらでもなければ機器を返す
pub fn attach<H: Host>(host: &mut H, port: usize, mut device: H::Device) -> Option<H::Device> {
    let id = identify(host, port, &mut device);
    if !H::INPUTS {
        return Some(device);
    }
    match open(host, &mut device, id) {
        Some(inputs) => {
            for input in inputs.iter().flatten() {
                let kind: &[u8] = match input.kind {
                    Kind::Keyboard { special: Some(_), .. } => b"usb: keyboard with driver on port ",
                    Kind::Keyboard { special: None, .. } => b"usb: keyboard on port ",
                    Kind::Mouse { .. } => b"usb: mouse on port ",
                };
                log::line(&[log::Part::Text(kind), log::Part::Number(port as u64)]);
            }
            host.attach_input(port, device, inputs);
            None
        }
        None => Some(device),
    }
}

// 機器の種類をログに残して（実機で原因を絞るため）、(ベンダーID, 製品ID) を返す。最初にこれを読まれる前提の機器もある
fn identify<H: Host>(host: &mut H, port: usize, device: &mut H::Device) -> Option<(u16, u16)> {
    if host.control(device, 0x80, GET_DESCRIPTOR, 0x0100, 0, 18).is_none() {
        return None;
    }
    let desc = unsafe { core::slice::from_raw_parts(H::buffer(device) as *const u8, 18) };
    let word = |at: usize| u16::from_le_bytes([desc[at], desc[at + 1]]);
    let (vendor, product) = (word(8), word(10));
    log::line(&[
        log::Part::Text(b"usb: port "), log::Part::Number(port as u64),
        log::Part::Text(b" vendor "), log::Part::Hex(vendor as u64), log::Part::Text(b" product "), log::Part::Hex(product as u64),
        log::Part::Text(b" class "), log::Part::Hex(desc[4] as u64),
    ]);
    Some((vendor, product))
}

fn open<H: Host>(host: &mut H, device: &mut H::Device, id: Option<(u16, u16)>) -> Option<Inputs> {
    let desc = usb::read_configuration(host, device)?;
    let configuration = desc[5];
    let mut interfaces = [None::<Interface>; 8];
    let mut count = 0;
    let mut current = None; // 今読んでいるインターフェース
    let mut fingers = None; // トラックパッドの指の位置が届くエンドポイント
    let special = id.and_then(|(vendor, product)| keyboard_driver(vendor, product));
    let pad = id.filter(|_| H::LONG_REPORTS).and_then(|(vendor, product)| usb_touchpad::driver(vendor, product));
    let pad_endpoint = pad.map(|ops| ops.pad().0);
    for desc in usb::descriptors(desc) {
        match desc[1] {
            INTERFACE if desc.len() >= 9 => {
                let wanted = desc[3] == 0 && desc[5] == HID_CLASS && count < interfaces.len();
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
                        if Some(endpoint.address) == pad_endpoint {
                            fingers = Some(endpoint);
                        }
                    }
                }
            }
        }
    }

    let interfaces = &interfaces[..count];
    if let Some(id)=id{
        for iface in interfaces.iter().flatten(){remember(id,iface,&[]);}
    }
    let mut inputs: Inputs = [None; MAX_INPUTS];
    let mut boot = [None::<&Interface>; MAX_INPUTS]; // プロトコルを選ぶインターフェース
    let mut found = 0;

    // マウス: 名乗るものを先に調べる。キーボードと名乗るものは使わない
    let named = |named: bool| interfaces.iter().flatten().filter(move |i| i.protocol != PROTOCOL_KEYBOARD && (i.protocol == PROTOCOL_MOUSE) == named);
    for interface in named(true).chain(named(false)) {
        let Some(endpoint) = interface.endpoint else { continue };
        let mut layout = None;
        if (1..=memory::PAGE_SIZE).contains(&interface.report) {
            // 短い応答でも、前の制御転送のデータを一覧に混ぜない。
            usb::clear_page(H::buffer(device));
            if host.control(device, 0x81, GET_DESCRIPTOR, (REPORT as u16) << 8, interface.number as u16, interface.report as u16).is_some() {
                let descriptor = unsafe { core::slice::from_raw_parts(H::buffer(device) as *const u8, interface.report) };
                if let Some(id) = id { remember(id, interface, descriptor); }
                layout = parse(descriptor);
            }
        }
        if let Some(w) = id.and_then(|id| crate::js_driver::profiles::mouse(id, interface.number)) {
            let field = |i: usize| (w[i+1] != 0).then_some(Field { offset: w[i], size: w[i+1] });
            log::text(b"js: USB mouse layout");
            layout = Some(Layout {
                stream: None, id: w[4] as u8, x: field(5), y: field(7), wheel: field(9),
                buttons: [field(11),field(13),field(15)],
            });
        }
        if layout.is_none() && interface.boot && interface.protocol == PROTOCOL_MOUSE {
            layout = Some(Layout::boot());
            boot[found] = Some(interface);
        }
        let stream=id.filter(|_|pad.is_none()).and_then(|id|crate::js_driver::profiles::pointer::find(id,interface.number));
        let Some(mut layout)=layout.or_else(||stream.map(|_|Layout::new(0))) else {continue};
        layout.stream=stream;
        inputs[found] = Some(Input { endpoint, kind: Kind::Mouse { layout, source: 0, pad: None } });
        found += 1;
        break;
    }

    // キーボード: ブートプロトコルで使う。ドライバが読めるものは、独自の形式で使う
    let keyboard = interfaces.iter().flatten().find(|i| i.boot && i.protocol == PROTOCOL_KEYBOARD);
    if let Some((interface, endpoint)) = keyboard.and_then(|i| Some((i, i.endpoint?))) {
        inputs[found] = Some(Input { endpoint, kind: Kind::Keyboard { keys: Keys::default(), special } });
        boot[found] = Some(interface);
        found += 1;
    }

    // トラックパッド: 指の位置が届く口を先頭に置く。切り替わらなかったときのために、マウスの口も使い続ける
    let free = fingers.filter(|e| inputs[1].is_none_or(|keyboard| keyboard.endpoint.address != e.address));
    if let (Some(ops), Some(endpoint), Some(Input { kind: Kind::Mouse { pad, .. }, endpoint: used })) = (pad, free, &mut inputs[0]) {
        *pad = Some(ops);
        let own = core::mem::replace(used, endpoint);
        if own.address != endpoint.address {
            inputs[found] = inputs[0].map(|input| Input { endpoint: own, ..input });
            found += 1;
        }
    }

    let mut endpoints = [inputs[0]?.endpoint; MAX_INPUTS];
    for (slot, input) in endpoints.iter_mut().zip(inputs.iter().flatten()) {
        *slot = input.endpoint;
    }
    host.configure(device, configuration, &endpoints[..found])?;
    for (slot, interface) in inputs.iter_mut().zip(boot) {
        let (Some(input), Some(interface)) = (slot.as_mut(), interface) else { continue };
        let number = interface.number as u16;
        match &mut input.kind {
            Kind::Keyboard { special, .. } => {
                // 構成を選ぶ前は内蔵キーボードのレポートディスクリプタを読めないことがある。
                *special = special.filter(|ops| special_keyboard(host, device, ops, interface)
                    && host.control(device, 0x21, SET_PROTOCOL, 1, number, 0).is_some());
                if special.is_none() && host.control(device, 0x21, SET_PROTOCOL, 0, number, 0).is_none() {
                    *slot = None; // マウスの口もあれば、それだけ使う
                    continue;
                }
                let _ = host.control(device, 0x21, SET_IDLE, 0, number, 0);
            }
            Kind::Mouse { pad, .. } => {
                // ブートプロトコルでは、指の形式を選んでもマウスのレポートが届き続ける。
                if pad.is_none() || host.control(device, 0x21, SET_PROTOCOL, 1, number, 0).is_none() {
                    host.control(device, 0x21, SET_PROTOCOL, 0, number, 0)?;
                }
            }
        }
    }
    if inputs.iter().all(Option::is_none) {
        return None;
    }
    if let Some(Input { kind: Kind::Mouse { pad: Some(ops), .. }, endpoint }) = &inputs[0]
        && usb_touchpad::switch(host, device, ops, endpoint).is_none()
    {
        // 切り替えに失敗したら Layout::boot() で読める形式に戻す。
        if let Some(interface) = boot[0] {
            host.control(device, 0x21, SET_PROTOCOL, 0, interface.number as u16, 0)?;
        }
        for input in inputs.iter_mut().flatten() {
            if let Kind::Mouse { pad, .. } = &mut input.kind {
                *pad = None;
            }
        }
    }
    Some(inputs)
}
