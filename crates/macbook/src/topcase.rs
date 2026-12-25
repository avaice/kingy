// MacBook（2015〜2017 年）の、SPI でつながったキーボードとトラックパッドとの話し方
//   どちらの向きも、256 バイトのパケットで送る。機器に用があると ACPI のイベントが起き、1 つ読める
//     向き、機器、位置、残り、長さ、中身（246 バイトまで）、CRC
//   中身をつなげるとメッセージになる
//     種類、0、通し番号、返事の長さ、長さ、本文、CRC
//   命令を書くと、受け取った印（ACCEPTED）がすぐに返り、あとで返事のメッセージが届く
use crate::keyboard::Keyboard;
use touchpad::{Finger, Frame, MAX_FINGERS, Size};

pub const PACKET: usize = 256;
pub type Packet = [u8; PACKET];

pub const ACCEPTED: [u8; 4] = [0xAC, 0x27, 0x68, 0xD5]; // 命令を受け取った

const READ: u8 = 0x20;  // 機器から届いたもの
const WRITE: u8 = 0x40; // 命令と、その返事
const KEYBOARD: u8 = 1;
const TRACKPAD: u8 = 2;
const INFO: u8 = 0xD0;

const DATA: usize = 8; // パケットの中身の始まり
const DATA_SIZE: usize = PACKET - DATA - 2;
const HEADER: usize = 8; // メッセージの本文の始まり
const MESSAGE_SIZE: usize = 2 * PACKET;

const GET_INFO: u16 = 0x1020;
const SET_FINGERS: u16 = 0x0252;
const SET_LIGHT: u16 = 0xB051;

const TIMEOUT: u64 = 1000; // 命令の返事を待つ時間（ms）
const IDLE: u64 = 10; // 通知が来ない機器を待機中に確認する間隔（ms）
const ACTIVE: u64 = 2; // 入力中と命令の返事を待つ間の間隔（ms）
const ACTIVE_MS: u64 = 100;
const BROKEN: u64 = 1000; // コントローラが動いていないときの間隔（ms）
const TRIES: usize = 5;

// 指の位置の範囲（y は奥が大きい）と、パッドの大きさ（実測ではなく、ほかの MacBook の 1mm あたりの数から求めた）
const X_RANGE: (i32, i32) = (-5087, 5579);
const Y_RANGE: (i32, i32) = (-182, 6089);
pub const SIZE: Size = Size { width: 11_170, height: 6_570 };

// トラックパッドの本文の中の場所。FINGERS から、指 1 本につき FINGER バイトが続く
const PRESSED: usize = 1;
const COUNT: usize = 30;
const FINGERS: usize = 48;
const FINGER: usize = 30;
const X: usize = 2;
const Y: usize = 4;
const TOUCH: usize = 16; // 触れている所の長いほうの径。0 なら離れている

pub trait Bus {
    fn pending(&mut self) -> bool; // 機器に用がある
    fn read(&mut self) -> Option<Packet>; // コントローラが動かなければ None
    fn write(&mut self, packet: &Packet);
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Keys([u8; 8]), // ブートプロトコルの形
    Touch(Frame),
    Model(u8), // トラックパッドの型番
    Ready,     // 指の位置が届くようになった
    Failed,    // 命令に返事がない
}

#[derive(Clone, Copy, PartialEq)]
enum Command {
    Info,
    Fingers,
    Light(u8),
}

pub struct TopCase {
    keyboard: Keyboard,
    message: [u8; MESSAGE_SIZE],
    length: usize, // message に届いている長さ
    counter: u8,
    sent: Option<(Command, u64)>, // 返事を待っている命令と、送った時刻
    started: Option<Command>,     // 始めるときの命令のうち、次に送るもの
    tries: usize,
    read_at: u64,      // 通知がなくても次に読みに行く時刻
    active_until: u64,
    failures: usize, // コントローラが続けて動かなかった回数
    light: Option<u8>, // これから変えるキーボードバックライトの明るさ
}

impl TopCase {
    pub const fn new() -> TopCase {
        TopCase {
            keyboard: Keyboard::spi(),
            message: [0; MESSAGE_SIZE],
            length: 0,
            counter: 0,
            sent: None,
            started: Some(Command::Info),
            tries: 0,
            read_at: u64::MAX,
            active_until: 0,
            failures: 0,
            light: None,
        }
    }

    // キーボードバックライトの明るさ。0 = 消す
    pub fn set_light(&mut self, level: u8) {
        self.light = Some(level);
    }

    // 1ms ごとに呼ぶ。届いたものを読み、送るものがあれば送る
    pub fn poll(&mut self, now: u64, bus: &mut impl Bus, event: &mut impl FnMut(Event)) {
        // GPE が最初の一度しか届かない機器もある。入力中はキューに溜まる前に読む。
        let broken = self.failures >= TRIES;
        if now >= self.read_at || !broken && bus.pending() {
            let packet = bus.read();
            self.failures = if packet.is_some() { 0 } else { self.failures + 1 };
            if let Some(packet) = packet.filter(|packet| crc(packet) == 0) {
                self.active_until = now + ACTIVE_MS;
                self.read_at = now + ACTIVE;
                return self.receive(&packet, event);
            }
            self.read_at = now + match () {
                _ if self.failures >= TRIES => BROKEN,
                _ if now < self.active_until => ACTIVE,
                _ => IDLE,
            };
        }
        if let Some((command, at)) = self.sent {
            if now - at >= TIMEOUT {
                self.finish(command, false, event);
            }
            return;
        }
        let Some(command) = self.started.or(self.light.map(Command::Light)) else { return };
        if self.started.is_none() {
            self.light = None;
        }
        let packet = self.command(command);
        self.sent = Some((command, now));
        bus.write(&packet);
        self.read_at = now + ACTIVE;
    }

    // 命令が終わった。始めるときの命令は、だめなら試し直す
    fn finish(&mut self, command: Command, done: bool, event: &mut impl FnMut(Event)) {
        self.sent = None;
        self.tries += 1;
        if !done && self.tries < TRIES && self.started.is_some() {
            return;
        }
        self.tries = 0;
        if !done {
            event(Event::Failed);
        }
        self.started = match command {
            Command::Info => Some(Command::Fingers),
            Command::Fingers => {
                if done {
                    event(Event::Ready);
                }
                None
            }
            Command::Light(_) => None,
        };
    }

    fn command(&mut self, command: Command) -> Packet {
        let (device, kind, body, length): (u8, u16, [u8; 6], usize) = match command {
            Command::Info => (INFO, GET_INFO, [0; 6], 0),
            Command::Fingers => (TRACKPAD, SET_FINGERS, [0x02, 0x01, 0, 0, 0, 0], 2),
            Command::Light(0) => (KEYBOARD, SET_LIGHT, [0xB0, 0x01, 0, 0, 0x01, 0x00], 6),
            Command::Light(level) => (KEYBOARD, SET_LIGHT, [0xB0, 0x01, level, 0, 0xF4, 0x01], 6),
        };
        let mut packet = [0; PACKET];
        let end = HEADER + length;
        let message = &mut packet[DATA..DATA + end + 2];
        message[..2].copy_from_slice(&kind.to_le_bytes());
        message[2] = if command == Command::Info { 2 } else { 0 };
        message[3] = self.counter;
        self.counter = self.counter.wrapping_add(1);
        message[4..6].copy_from_slice(&(if command == Command::Info { 0x200 } else { length as u16 }).to_le_bytes());
        message[6..8].copy_from_slice(&(length as u16).to_le_bytes());
        message[HEADER..end].copy_from_slice(&body[..length]);
        let sum = crc(&message[..end]);
        message[end..].copy_from_slice(&sum.to_le_bytes());

        packet[0] = WRITE;
        packet[1] = device;
        packet[6..8].copy_from_slice(&(end as u16 + 2).to_le_bytes());
        let sum = crc(&packet[..PACKET - 2]);
        packet[PACKET - 2..].copy_from_slice(&sum.to_le_bytes());
        packet
    }

    fn receive(&mut self, packet: &Packet, event: &mut impl FnMut(Event)) {
        let (offset, left, length) = (word(packet, 2), word(packet, 4), word(packet, 6));
        if length > DATA_SIZE {
            return;
        }
        if offset == 0 {
            self.length = 0;
        }
        // 途中が抜けていたら、次の始まりまで捨てる
        if offset != self.length || offset + length > MESSAGE_SIZE {
            self.length = 0;
            return;
        }
        self.message[offset..offset + length].copy_from_slice(&packet[DATA..DATA + length]);
        self.length += length;
        if left != 0 {
            return;
        }
        let length = core::mem::take(&mut self.length);
        let message = self.message; // 512 バイト
        let message = &message[..length];
        if length < HEADER + 2 || crc(message) != 0 || word(message, 6) != length - HEADER - 2 {
            return;
        }
        self.handle(packet[0], packet[1], word(message, 0) as u16, &message[HEADER..], event);
    }

    // body は、終わりの CRC を含む本文
    fn handle(&mut self, direction: u8, device: u8, kind: u16, body: &[u8], event: &mut impl FnMut(Event)) {
        match (direction, device) {
            (READ, KEYBOARD) => {
                if let Some(report) = self.keyboard.boot_report(&body[..body.len() - 2]) {
                    event(Event::Keys(report));
                }
            }
            (READ, TRACKPAD) => {
                if let Some(frame) = fingers(body) {
                    event(Event::Touch(frame));
                }
            }
            (WRITE, _) => {
                let Some((command, _)) = self.sent else { return };
                let expected = match command {
                    Command::Info => GET_INFO,
                    Command::Fingers => SET_FINGERS,
                    Command::Light(_) => SET_LIGHT,
                };
                if kind != expected {
                    return;
                }
                if let Some(&model) = body.get(106).filter(|_| command == Command::Info) {
                    event(Event::Model(model));
                }
                self.finish(command, true, event);
            }
            _ => {}
        }
    }
}

fn word(data: &[u8], at: usize) -> usize {
    u16::from_le_bytes([data[at], data[at + 1]]) as usize
}

// CRC-16/ARC。終わりに CRC の付いたものを渡すと 0 になる
fn crc(data: &[u8]) -> u16 {
    data.iter().fold(0, |crc, &byte| (0..8).fold(crc ^ byte as u16, |crc, _| crc >> 1 ^ if crc & 1 != 0 { 0xA001 } else { 0 }))
}

fn scale(value: i32, (min, max): (i32, i32), size: i32) -> i32 {
    (value - min) * size / (max - min)
}

fn fingers(body: &[u8]) -> Option<Frame> {
    let count = *body.get(COUNT)? as usize;
    let records = body.get(FINGERS..)?;
    if count > MAX_FINGERS || records.len() != count * FINGER {
        return None;
    }
    let mut frame = Frame::new(body[PRESSED] != 0);
    for record in records.chunks_exact(FINGER) {
        let value = |at: usize| word(record, at) as i16 as i32;
        if value(TOUCH) <= 0 {
            continue;
        }
        frame.push(Finger {
            x: scale(value(X), X_RANGE, SIZE.width),
            y: SIZE.height - scale(value(Y), Y_RANGE, SIZE.height),
            size: value(TOUCH) * 2,
        });
    }
    Some(frame)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{collections::VecDeque, vec, vec::Vec};

    // メッセージを作って、機器から届く形のパケットに分ける
    fn packets(direction: u8, device: u8, kind: u16, body: &[u8]) -> Vec<Packet> {
        let mut message = kind.to_le_bytes().to_vec();
        message.extend([0, 7, 0, 0]);
        message.extend((body.len() as u16).to_le_bytes());
        message.extend(body);
        message.extend(crc(&message).to_le_bytes());
        let mut offset = 0;
        message
            .chunks(DATA_SIZE)
            .map(|chunk| {
                let mut packet = [0; PACKET];
                packet[..2].copy_from_slice(&[direction, device]);
                packet[2..4].copy_from_slice(&(offset as u16).to_le_bytes());
                packet[4..6].copy_from_slice(&((message.len() - offset - chunk.len()) as u16).to_le_bytes());
                packet[6..8].copy_from_slice(&(chunk.len() as u16).to_le_bytes());
                packet[DATA..DATA + chunk.len()].copy_from_slice(chunk);
                let sum = crc(&packet[..PACKET - 2]);
                packet[PACKET - 2..].copy_from_slice(&sum.to_le_bytes());
                offset += chunk.len();
                packet
            })
            .collect()
    }

    // 命令に返事をする機器
    #[derive(Default)]
    struct Device {
        queue: VecDeque<Packet>,
        written: Vec<Packet>,
        silent: bool,
        no_event: bool,
        broken: bool, // コントローラが動かない
        reads: usize,
    }

    impl Bus for Device {
        fn pending(&mut self) -> bool {
            !self.no_event && !self.queue.is_empty()
        }

        fn read(&mut self) -> Option<Packet> {
            self.reads += 1;
            // 用がないのに読むと、意味のないものが届く
            (!self.broken).then(|| self.queue.pop_front().unwrap_or([0xFF; PACKET]))
        }

        fn write(&mut self, packet: &Packet) {
            self.written.push(*packet);
            if self.silent {
                return;
            }
            let kind = word(packet, DATA) as u16;
            let mut info = [0; 110];
            info[106] = 4;
            let body: &[u8] = if kind == GET_INFO { &info } else { &[] };
            self.queue.extend(packets(WRITE, packet[1], kind, body));
        }
    }

    fn run(case: &mut TopCase, device: &mut Device, times: core::ops::Range<u64>) -> Vec<Event> {
        let mut events = vec![];
        for now in times {
            case.poll(now, device, &mut |event| events.push(event));
        }
        events
    }

    fn ready() -> (TopCase, Device) {
        let (mut case, mut device) = (TopCase::new(), Device::default());
        assert_eq!(run(&mut case, &mut device, 0..10), [Event::Model(4), Event::Ready]);
        device.written.clear();
        (case, device)
    }

    fn finger(x: i16, y: i16, touch: i16) -> [u8; FINGER] {
        let mut out = [0; FINGER];
        out[X..X + 2].copy_from_slice(&x.to_le_bytes());
        out[Y..Y + 2].copy_from_slice(&y.to_le_bytes());
        out[TOUCH..TOUCH + 2].copy_from_slice(&touch.to_le_bytes());
        out
    }

    // 最後の指の終わりの 2 バイトは、メッセージの CRC になる
    fn touch(pressed: bool, fingers: &[[u8; FINGER]]) -> Vec<Packet> {
        let mut body = vec![0; FINGERS];
        body[PRESSED] = pressed as u8;
        body[COUNT] = fingers.len() as u8;
        body.extend(fingers.iter().flatten());
        body.truncate(body.len() - 2);
        packets(READ, TRACKPAD, 0x0210, &body)
    }

    #[test]
    fn checksum() {
        assert_eq!(crc(b"123456789"), 0xBB3D); // CRC-16/ARC の確認用の値
    }

    #[test]
    fn asks_for_the_model_and_then_for_fingers() {
        let (mut case, mut device) = (TopCase::new(), Device::default());
        run(&mut case, &mut device, 0..10);
        assert_eq!(device.written.len(), 2);
        assert!(device.written.iter().all(|packet| crc(packet) == 0 && packet[0] == 0x40));
        let info = &device.written[0];
        assert_eq!((info[1], &info[2..16]), (0xD0, &[0, 0, 0, 0, 10, 0, 0x20, 0x10, 2, 0, 0, 2, 0, 0][..]));
        assert_eq!(crc(&info[8..18]), 0);
        let fingers = &device.written[1];
        assert_eq!((fingers[1], &fingers[2..18]), (2, &[0, 0, 0, 0, 12, 0, 0x52, 0x02, 0, 1, 2, 0, 2, 0, 0x02, 0x01][..]));
        assert_eq!(crc(&fingers[8..20]), 0);
    }

    #[test]
    fn polls_faster_while_typing_or_moving_without_events() {
        let mut case = TopCase::new();
        let mut device = Device { no_event: true, ..Device::default() };
        assert_eq!(run(&mut case, &mut device, 0..6), [Event::Model(4), Event::Ready]);
        run(&mut case, &mut device, 6..120);
        assert_eq!(case.read_at, 125);
        device.queue.extend(touch(false, &[finger(0, 0, 100)]));
        device.queue.extend(packets(READ, KEYBOARD, 0x0110, &[0, 0, 0, 4, 0, 0, 0, 0, 0, 0]));
        assert!(matches!(run(&mut case, &mut device, 120..126)[..], [Event::Touch(_)]));
        assert!(matches!(run(&mut case, &mut device, 126..128)[..], [Event::Keys(_)]));
        run(&mut case, &mut device, 128..130);
        assert_eq!(case.read_at, 131);
    }

    #[test]
    fn reads_rarely_while_the_controller_is_broken() {
        let (mut case, mut device) = ready();
        device.broken = true;
        device.queue.extend(packets(READ, KEYBOARD, 0x0110, &[0, 0, 0, 4, 0, 0, 0, 0, 0, 0])); // 知らせは届いたまま
        device.reads = 0;
        assert_eq!(run(&mut case, &mut device, 10..5010), []);
        assert!(device.reads <= TRIES + 5, "{}", device.reads);
        device.broken = false;
        assert_eq!(run(&mut case, &mut device, 5010..6010), [Event::Keys([0, 0, 4, 0, 0, 0, 0, 0])]);
    }

    #[test]
    fn tries_again_and_gives_up() {
        let (mut case, mut device) = (TopCase::new(), Device { silent: true, ..Device::default() });
        assert_eq!(run(&mut case, &mut device, 0..11_000), [Event::Failed, Event::Failed]);
        assert_eq!(device.written.len(), 2 * TRIES);
        // そのあともキーは届く
        device.queue.extend(packets(READ, KEYBOARD, 0x0110, &[0, 0, 0, 4, 0, 0, 0, 0, 0, 0]));
        assert_eq!(run(&mut case, &mut device, 11_000..11_010), [Event::Keys([0, 0, 4, 0, 0, 0, 0, 0])]);
    }

    #[test]
    fn keys_arrive_in_the_boot_protocol_form() {
        let (mut case, mut device) = ready();
        device.queue.extend(packets(READ, KEYBOARD, 0x0110, &[1, 2, 0, 4, 5, 0, 0, 0, 0, 0])); // Shift と A・B
        device.queue.extend(packets(READ, KEYBOARD, 0x0110, &[1, 0, 0, 0x3A, 0, 0, 0, 0, 0, 1])); // fn と F1
        device.queue.extend(packets(READ, KEYBOARD, 0x0110, &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert_eq!(
            run(&mut case, &mut device, 10..20),
            [Event::Keys([2, 0, 4, 5, 0, 0, 0, 0]), Event::Keys([0, 0, 0x3A, 0, 0, 0, 0, 0]), Event::Keys([0; 8])]
        );
    }

    #[test]
    fn fingers_arrive_in_millimetres_from_the_far_left() {
        let (mut case, mut device) = ready();
        device.queue.extend(touch(true, &[finger(-5087, 6089, 200), finger(0, 0, 0), finger(5579, -182, 100)]));
        device.queue.extend(touch(false, &[finger(246, 6089, 100); 11])); // 2 つのパケットに分かれる
        assert_eq!(device.queue.len(), 3);
        let events = run(&mut case, &mut device, 10..20);
        let [Event::Touch(first), Event::Touch(second)] = events[..] else { panic!("{events:?}") };
        assert!(first.pressed);
        assert_eq!(first.fingers(), [Finger { x: 0, y: 0, size: 400 }, Finger { x: SIZE.width, y: SIZE.height, size: 200 }]);
        assert!(!second.pressed);
        assert_eq!(second.fingers(), [Finger { x: SIZE.width / 2, y: 0, size: 200 }; 11]);
    }

    #[test]
    fn broken_packets_are_dropped() {
        let (mut case, mut device) = ready();
        let split = touch(false, &[finger(0, 0, 100); 11]);
        device.queue.push_back([0xFF; PACKET]);
        device.queue.push_back(split[1]); // 前半がない
        device.queue.push_back(split[0]); // 後半が来ない
        device.queue.extend(touch(false, &[]).into_iter().map(|mut packet| {
            packet[DATA + 20] ^= 1; // 中身の CRC だけが合わない
            let sum = crc(&packet[..PACKET - 2]);
            packet[PACKET - 2..].copy_from_slice(&sum.to_le_bytes());
            packet
        }));
        device.queue.extend(touch(true, &[finger(0, 0, 100)]));
        let events = run(&mut case, &mut device, 10..40);
        let [Event::Touch(frame)] = events[..] else { panic!("{events:?}") };
        assert!(frame.pressed);
    }

    #[test]
    fn survives_any_values() {
        let (mut case, mut device) = ready();
        let mut seed = 1u32;
        for now in 10..20_000 {
            let mut packet: Packet = core::array::from_fn(|_| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (seed >> 16) as u8
            });
            packet[3] &= 1;
            packet[5] = 0;
            packet[7] = 0;
            let sum = crc(&packet[..PACKET - 2]);
            packet[PACKET - 2..].copy_from_slice(&sum.to_le_bytes());
            device.queue.push_back(packet);
            case.poll(now, &mut device, &mut |_| {});
        }
    }

    #[test]
    fn changes_the_key_light_after_starting() {
        let (mut case, mut device) = (TopCase::new(), Device::default());
        case.set_light(100);
        run(&mut case, &mut device, 0..10);
        case.set_light(0);
        run(&mut case, &mut device, 10..20);
        let sent: Vec<_> = device.written[2..].iter().map(|packet| (packet[1], word(packet, DATA), packet[16..22].to_vec())).collect();
        assert_eq!(sent, [(1, 0xB051, vec![0xB0, 1, 100, 0, 0xF4, 1]), (1, 0xB051, vec![0xB0, 1, 0, 0, 1, 0])]);
    }
}
