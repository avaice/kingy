// USB ハブ。ハブの下のポートにもルートのポートの続きの番号を振って、ルートのポートと同じように扱う
//   番号: 1〜ルートのポート数 = ルートのポート。その先は HUB_PORTS ずつ、ハブ1つ分
//   ハブはポートに変化があると、割り込みエンドポイントで知らせてくる。知らせが来たら、ポートの状態を読み直す
use super::{dci, Device, Xhci, CONNECT_CHANGE, FULL_SPEED, HIGH_SPEED, IOC, LOW_SPEED, NORMAL, SHORT_OK, SUPER_SPEED};
use crate::{log, timer, usb::{self, Endpoint, Host, GET_DESCRIPTOR}};

pub const MAX_HUBS: usize = 4;
pub const HUB_PORTS: usize = 7; // 1つのハブで使うポートの数（その先のポートは使わない）
const MAX_DEPTH: u32 = 5;       // Route String で表せるハブの段数

const HUB_CLASS: u8 = 9;

// ハブへのリクエスト
const GET_STATUS: u8 = 0;
const CLEAR_FEATURE: u8 = 1;
const SET_FEATURE: u8 = 3;
const SET_HUB_DEPTH: u8 = 12;

// ポートの機能（SET_FEATURE・CLEAR_FEATURE に渡す番号）
const PORT_RESET: u16 = 4;
const PORT_POWER: u16 = 8;

// ポートの状態（下位16bit）と変化（上位16bit）
const CONNECTION: u32 = 1 << 0;
const ENABLE: u32 = 1 << 1;
const LOW_SPEED_DEVICE: u32 = 1 << 9;   // USB 2 のハブだけ
const HIGH_SPEED_DEVICE: u32 = 1 << 10; // USB 2 のハブだけ
const CONNECTION_CHANGE: u32 = 1 << 16;
const RESET_CHANGE: u32 = 1 << 20;

const INTERRUPT_BUFFER: usize = 0x800; // 変化の知らせを受け取る場所（buffer の後ろ半分。前半は制御用）

// ルートのポートから機器までの道
#[derive(Clone, Copy)]
pub struct Path {
    pub root: usize, // ルートのポート
    pub route: u32,  // 間にあるハブのポート（Route String。1段 4bit）
    depth: u32,      // 間にあるハブの数
    pub tt: Option<(usize, usize)>, // フル・ロースピードの機器が高速のハブの下にあるとき、通訳する TT（ハブのスロット, ポート）
}

impl Path {
    pub fn root(port: usize) -> Path {
        Path { root: port, route: 0, depth: 0, tt: None }
    }
}

pub struct Hub {
    device: Device,
    port: usize, // ハブがつながっているポート（Kingy の番号）
    path: Path,  // ハブまでの道
    ports: usize,
    super_speed: bool,
    endpoint: Endpoint,
    status: [u32; HUB_PORTS],
    replugged: u32, // 抜き差しがあったポート（bit = ポート - 1）。open_port で消す
}

pub struct Hubs {
    list: [Option<Hub>; MAX_HUBS],
    slots: [usize; MAX_HUBS], // ハブのスロット（0 = なし）。ハブを list から出している間も、知らせを受け取れるように
    events: u32,              // 変化の知らせが来たハブ（bit = 番号）
    failed: u32,              // 知らせの転送が失敗したハブ（同じ）。もう知らせは来ないので、開き直す
}

impl Hubs {
    pub fn new() -> Hubs {
        Hubs { list: [const { None }; MAX_HUBS], slots: [0; MAX_HUBS], events: 0, failed: 0 }
    }
}

pub enum Place {
    Root(usize),
    Hub(usize, usize), // (ハブの番号, ハブのポート 1〜)
}

impl Xhci {
    pub(super) fn place(&self, port: usize) -> Option<Place> {
        if (1..=self.ports).contains(&port) {
            return Some(Place::Root(port));
        }
        let index = port.checked_sub(self.ports + 1)?;
        (index < MAX_HUBS * HUB_PORTS).then(|| Place::Hub(index / HUB_PORTS, index % HUB_PORTS + 1))
    }

    pub(super) fn hub_connected(&self, index: usize, port: usize) -> bool {
        self.hubs.list[index].as_ref().is_some_and(|hub| port <= hub.ports && hub.status[port - 1] & CONNECTION != 0)
    }

    // 前に open_port してから、抜き差しがあった
    pub(super) fn replugged(&self, port: usize) -> bool {
        match self.place(port) {
            Some(Place::Root(port)) => usb::read32(self.portsc(port)) & CONNECT_CHANGE != 0,
            Some(Place::Hub(index, port)) => self.hubs.list[index].as_ref().is_some_and(|hub| hub.replugged >> (port - 1) & 1 != 0),
            None => false,
        }
    }

    // port にハブがつながっていて、使っている
    pub(super) fn hub_on(&self, port: usize) -> bool {
        self.hubs.list.iter().flatten().any(|hub| hub.port == port)
    }

    // ハブがつながっているポートから、抜かれた
    fn upstream_gone(&self, hub: &Hub) -> bool {
        !self.connected(hub.port) || self.replugged(hub.port)
    }

    // ハブの割り込みエンドポイントからの返事なら、知らせを記録して true を返す
    pub(super) fn hub_event(&mut self, slot: usize, endpoint: usize, ok: bool) -> bool {
        let Some(index) = self.hubs.slots.iter().position(|&s| s != 0 && s == slot) else { return false };
        if endpoint == 1 {
            return false; // 制御用の返事は、待っている人が受け取る
        }
        self.hubs.events |= 1 << index;
        self.hubs.failed |= (!ok as u32) << index;
        true
    }

    pub(super) fn has_hubs(&self) -> bool {
        self.hubs.slots.iter().any(|&slot| slot != 0)
    }

    pub(super) fn hubs_changed(&self) -> bool {
        self.hubs.events != 0 || self.hubs.list.iter().flatten().any(|hub| self.upstream_gone(hub))
    }

    // 変化の知らせを1つ待ち始める
    fn arm_hub(&mut self, index: usize) {
        let Some(hub) = self.hubs.list[index].as_mut() else { return };
        let target = dci(hub.endpoint.address);
        let length = (hub.endpoint.max_packet as u32).min(8);
        let (slot, buffer) = (hub.device.slot, hub.device.buffer + INTERRUPT_BUFFER);
        let Some(ring) = hub.device.rings[target].as_mut() else { return };
        ring.push(buffer as u64, length, NORMAL << 10 | SHORT_OK | IOC);
        self.ring_doorbell(slot, target);
    }

    fn port_status(&mut self, device: &mut Device, port: usize) -> Option<u32> {
        self.control(device, 0xA3, GET_STATUS, 0, port as u16, 4)?;
        Some(usb::read32(device.buffer))
    }

    // 変化の印を消す
    fn clear_changes(&mut self, device: &mut Device, super_speed: bool, port: usize, status: u32) -> Option<()> {
        // 変化の bit（上位16bit の何番目か）→ 消すときに渡す番号
        const USB2: [u16; 5] = [16, 17, 18, 19, 20];
        const USB3: [u16; 8] = [16, 0, 0, 19, 20, 29, 25, 26];
        let features: &[u16] = if super_speed { &USB3 } else { &USB2 };
        for (bit, &feature) in features.iter().enumerate() {
            if feature != 0 && status >> (16 + bit) & 1 != 0 {
                self.control(device, 0x23, CLEAR_FEATURE, feature, port as u16, 0)?;
            }
        }
        Some(())
    }

    // ハブの下のポートをリセットして使えるようにし、速度と道を返す
    pub(super) fn reset_hub_port(&mut self, index: usize, port: usize) -> Option<(u32, Path)> {
        let mut hub = self.hubs.list[index].take()?;
        let result = self.reset_on(&mut hub, port);
        self.hubs.list[index] = Some(hub);
        result
    }

    fn reset_on(&mut self, hub: &mut Hub, port: usize) -> Option<(u32, Path)> {
        if port > hub.ports || hub.status[port - 1] & CONNECTION == 0 {
            return None;
        }
        hub.replugged &= !(1 << (port - 1));
        self.control(&mut hub.device, 0x23, SET_FEATURE, PORT_RESET, port as u16, 0)?;
        let end = timer::ticks() + 500;
        let status = loop {
            let status = self.port_status(&mut hub.device, port)?;
            if status & RESET_CHANGE != 0 {
                break status;
            }
            if timer::ticks() > end {
                return None;
            }
            timer::sleep(10);
        };
        self.clear_changes(&mut hub.device, hub.super_speed, port, status)?;
        timer::sleep(10); // リセットのあと、機器が落ち着くまで
        hub.status[port - 1] = status & 0xFFFF;
        if status & ENABLE == 0 {
            return None;
        }
        let speed = if hub.super_speed {
            SUPER_SPEED
        } else if status & LOW_SPEED_DEVICE != 0 {
            LOW_SPEED
        } else if status & HIGH_SPEED_DEVICE != 0 {
            HIGH_SPEED
        } else {
            FULL_SPEED
        };
        let tt = match speed {
            LOW_SPEED | FULL_SPEED if hub.device.speed == HIGH_SPEED => Some((hub.device.slot, port)),
            LOW_SPEED | FULL_SPEED => hub.path.tt,
            _ => None,
        };
        let route = hub.path.route | (port.min(15) as u32) << (4 * hub.path.depth);
        Some((speed, Path { root: hub.path.root, route, depth: hub.path.depth + 1, tt }))
    }

    // 番号を振った機器がハブなら、使い始めて None を返す。ハブでなければ機器を返す
    pub(super) fn take_hub(&mut self, mut device: Device, port: usize, path: Path) -> Option<Device> {
        if self.control(&mut device, 0x80, GET_DESCRIPTOR, 0x0100, 0, 18).is_none() {
            return Some(device);
        }
        if unsafe { core::ptr::read_volatile((device.buffer + 4) as *const u8) } != HUB_CLASS {
            return Some(device);
        }
        let index = self.hubs.list.iter().position(Option::is_none).filter(|_| path.depth < MAX_DEPTH);
        let Some((index, (ports, super_speed, endpoint))) = index.and_then(|index| Some((index, self.open_hub(&mut device, path)?))) else {
            self.close(device); // 使えないハブ
            return None;
        };
        let mut hub = Hub { device, port, path, ports, super_speed, endpoint, status: [0; HUB_PORTS], replugged: 0 };
        for port in 1..=ports {
            let Some(status) = self.port_status(&mut hub.device, port) else { break };
            let _ = self.clear_changes(&mut hub.device, super_speed, port, status);
            hub.status[port - 1] = status & 0xFFFF;
        }
        log::line(&[log::Part::Text(b"usb: hub on port "), log::Part::Number(port as u64), log::Part::Text(b" ports "), log::Part::Number(ports as u64)]);
        self.hubs.slots[index] = hub.device.slot;
        self.hubs.list[index] = Some(hub);
        self.arm_hub(index);
        None
    }

    // ハブを設定して、下のポートに電気を流す。（使うポートの数, USB 3 か, 割り込みエンドポイント）を返す
    fn open_hub(&mut self, device: &mut Device, path: Path) -> Option<(usize, bool, Endpoint)> {
        let super_speed = device.speed >= SUPER_SPEED;
        let desc = usb::read_configuration(self, device)?;
        let configuration = desc[5];
        let endpoint = usb::descriptors(desc)
            .filter(|desc| desc[1] == 5)
            .filter_map(Endpoint::parse)
            .find(|e| e.attributes & 0b11 == 3 && e.address & 0x80 != 0)?;
        let kind: u16 = if super_speed { 0x2A } else { 0x29 }; // ハブディスクリプタ
        self.control(device, 0xA0, GET_DESCRIPTOR, kind << 8, 0, 12)?;
        let read = |at: usize| unsafe { core::ptr::read_volatile((device.buffer + at) as *const u8) };
        let all = read(2) as usize;
        let characteristics = read(3) as u32 | (read(4) as u32) << 8;
        let power_good = read(5) as u64 * 2; // 電気を流してから使えるまで（ミリ秒）
        let think_time = if device.speed == HIGH_SPEED { characteristics >> 5 & 3 } else { 0 };
        self.configure_slot(device, configuration, &[endpoint], Some((all as u32, think_time)))?;
        if super_speed {
            self.control(device, 0x20, SET_HUB_DEPTH, path.depth as u16, 0, 0)?;
        }
        let ports = all.min(HUB_PORTS);
        for port in 1..=ports {
            self.control(device, 0x23, SET_FEATURE, PORT_POWER, port as u16, 0)?;
        }
        timer::sleep(power_good + 100); // 電気が行きわたって、つながっている機器に気づくまで
        Some((ports, super_speed, endpoint))
    }

    // 抜かれたハブを外し、知らせの来たハブのポートの状態を読み直す。外したハブがつながっていたポートを返す（bit = 番号 % 64）
    pub(super) fn refresh(&mut self) -> u64 {
        let mut dropped = self.drop_gone_hubs();
        for index in 0..MAX_HUBS {
            if self.hubs.events & 1 << index == 0 {
                continue;
            }
            self.hubs.events &= !(1 << index);
            let Some(mut hub) = self.hubs.list[index].take() else { continue };
            let ok = if self.hubs.failed & 1 << index == 0 { self.read_ports(&mut hub) } else { None };
            self.hubs.list[index] = Some(hub);
            if ok.is_some() {
                self.arm_hub(index);
            } else {
                dropped |= self.drop_hub(index);
            }
        }
        dropped | self.drop_gone_hubs() // 今外したハブの下のハブ
    }

    fn drop_gone_hubs(&mut self) -> u64 {
        let mut dropped = 0;
        // 外したハブの下にハブがあれば、それも次の周で外れる
        while let Some(index) = (0..MAX_HUBS).find(|&i| self.hubs.list[i].as_ref().is_some_and(|hub| self.upstream_gone(hub))) {
            dropped |= self.drop_hub(index);
        }
        dropped
    }

    fn read_ports(&mut self, hub: &mut Hub) -> Option<()> {
        for port in 1..=hub.ports {
            let status = self.port_status(&mut hub.device, port)?;
            if status & CONNECTION_CHANGE != 0 {
                hub.replugged |= 1 << (port - 1);
            }
            self.clear_changes(&mut hub.device, hub.super_speed, port, status)?;
            hub.status[port - 1] = status & 0xFFFF;
        }
        Some(())
    }

    fn drop_hub(&mut self, index: usize) -> u64 {
        self.hubs.slots[index] = 0;
        self.hubs.events &= !(1 << index);
        self.hubs.failed &= !(1 << index);
        let Some(hub) = self.hubs.list[index].take() else { return 0 };
        let port = hub.port;
        self.close(hub.device);
        log::line(&[log::Part::Text(b"usb: hub removed from port "), log::Part::Number(port as u64)]);
        1 << (port % 64)
    }

    // ルートとハブの下を合わせたポートの数
    pub(super) fn all_ports(&self) -> usize {
        self.ports + MAX_HUBS * HUB_PORTS
    }
}
