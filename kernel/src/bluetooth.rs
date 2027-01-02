// USB の Bluetooth アダプター。近くのスマートフォンがパスキーのために出す BLE の広告だけを受け取る
//   頼まれている間だけ電波を使う。頼まれたら usb_input の探すタスクがつなぎ直して始め（hid::attach）、頼まれなくなったら外す
//   USB のクラスが決まっているもののうち、ファームウェアを送らなくても動くものを扱う
use crate::{hid::{Input, Inputs, MAX_INPUTS}, lock, log, timer, usb::{self, Endpoint, Host}};

const INTERFACE: u8 = 4;
const ENDPOINT: u8 = 5;
const CLASSES: [[u8; 3]; 2] = [[0xE0, 1, 1], [0xFF, 1, 1]]; // 後ろは、メーカー独自のクラスを名乗るもの（Broadcom など）

// HCI のコマンド
const SET_EVENT_MASK: u16 = 0x0C01;
const RESET: u16 = 0x0C03;
const LE_SET_EVENT_MASK: u16 = 0x2001;
const LE_SET_SCAN_PARAMETERS: u16 = 0x200B;
const LE_SET_SCAN_ENABLE: u16 = 0x200C;

// HCI のイベント
const COMMAND_COMPLETE: u8 = 0x0E;
const COMMAND_STATUS: u8 = 0x0F;
const LE_META: u8 = 0x3E;
const ADVERTISING_REPORT: u8 = 2;

const SERVICE_DATA: u8 = 0x16; // 広告の項目の種類（16bit の UUID と、その中身）
const PASSKEY: [u16; 2] = [0xFFF9, 0xFDE2]; // FIDO の UUID と、その前に使われていたもの
pub const ADVERT: usize = 20; // 中身の長さ

const ANSWER: usize = 64; // バッファーの中の、返事を受け取る場所（前は送るコマンド）
const EVENT: usize = 2 + 255;
const TRIES: usize = 64; // 返事を待つ間に読み飛ばすパケットの数
const KEEP: u64 = 3000; // 最後に頼まれてから、続ける時間（ms）
const START: u64 = 5000; // 始めるのを待つ時間（ms）
const MAX_ADVERTS: usize = 16;

static mut PORTS: u64 = 0;         // アダプターがあったポート（bit = 番号 % 64）
static mut ASKED: Option<u64> = None; // 最後に頼まれた時刻
static mut BEGAN: u64 = 0;         // 頼まれ始めた時刻
static mut ACTIVE: bool = false;   // 受け取っている
static mut FAILED: bool = false;   // 始められなかった。頼まれなくなるまで試さない
static mut ADVERTS: [[u8; ADVERT]; MAX_ADVERTS] = [[0; ADVERT]; MAX_ADVERTS];
static mut COUNT: usize = 0;       // ADVERTS に入れた数。取り出すと 0
static mut EVENTS: Packets = Packets::new();

// パケットに分かれて届くイベントをつなぐ
struct Packets {
    data: [u8; EVENT],
    len: usize,
}

impl Packets {
    const fn new() -> Packets {
        Packets { data: [0; EVENT], len: 0 }
    }

    // 1 つ揃ったら、(種類, 中身) を返す
    fn push(&mut self, packet: &[u8]) -> Option<(u8, &[u8])> {
        let Some(free) = self.data.get_mut(self.len..self.len + packet.len()) else {
            self.len = 0;
            return None;
        };
        free.copy_from_slice(packet);
        self.len += packet.len();
        let end = 2 + self.data[1] as usize;
        if self.len < 2 || self.len < end {
            return None;
        }
        self.len = 0;
        Some((self.data[0], &self.data[2..end]))
    }
}

pub fn wanted() -> bool {
    lock::with(|| unsafe { ASKED }.is_some_and(|asked| timer::ticks() < asked + KEEP))
}

// 始めるために、もう一度開くポート
pub fn retry() -> u64 {
    lock::with(|| unsafe { if wanted() && !ACTIVE && !gave_up() { PORTS } else { 0 } })
}

fn gave_up() -> bool {
    unsafe { FAILED || timer::ticks() > BEGAN + START }
}

pub fn start() {
    lock::with(|| unsafe { (ACTIVE, FAILED, COUNT, EVENTS.len) = (true, false, 0, 0) });
}

pub fn stop() {
    lock::with(|| unsafe { ACTIVE = false });
}

// 見つけた広告を buf に ADVERT バイトずつ写して、写した長さを返す。使えるアダプターがなければ None（割り込みを止めた状態で呼ぶ）
pub fn scan(buf: &mut [u8]) -> Option<usize> {
    unsafe {
        let now = timer::ticks();
        if !wanted() {
            (BEGAN, FAILED, COUNT) = (now, false, 0);
        }
        ASKED = Some(now);
        if PORTS == 0 || !ACTIVE && gave_up() {
            return None;
        }
        let count = COUNT.min(buf.len() / ADVERT);
        let adverts = &*(&raw const ADVERTS);
        buf[..count * ADVERT].copy_from_slice(adverts[..count].as_flattened());
        COUNT = 0;
        Some(count * ADVERT)
    }
}

// 設定の一覧から、アダプターのイベントが届くエンドポイントを探す
fn find(desc: &[u8]) -> Option<Endpoint> {
    let mut found = false;
    for desc in usb::descriptors(desc) {
        match desc[1] {
            INTERFACE if desc.len() >= 9 => found = desc[3] == 0 && CLASSES.contains(&[desc[5], desc[6], desc[7]]),
            ENDPOINT if found => {
                if let Some(endpoint) = Endpoint::parse(desc).filter(|e| e.attributes & 0b11 == 3 && e.address & 0x80 != 0 && (1..=64).contains(&e.max_packet)) {
                    return Some(endpoint);
                }
            }
            _ => {}
        }
    }
    None
}

// アダプターで、頼まれていれば受け取り始める。アダプターでないか、始めなければ None
pub fn open<H: Host>(host: &mut H, port: usize, device: &mut H::Device) -> Option<Inputs> {
    let desc = usb::read_configuration(host, device)?;
    let configuration = desc[5];
    let endpoint = find(desc)?;
    lock::with(|| unsafe { PORTS |= 1 << (port % 64) });
    host.configure(device, configuration, &[endpoint])?;
    if !wanted() || unsafe { ACTIVE } {
        let _ = send(host, device, RESET, &[]); // 受け取っていたなら、電波を止める
        return None;
    }
    let started = begin(host, device, &endpoint);
    if let Err((command, status)) = started {
        log::line(&[
            log::Part::Text(b"bluetooth: command "), log::Part::Hex(command as u64),
            log::Part::Text(b" failed, status "), log::Part::Hex(status as u64),
        ]);
        lock::with(|| unsafe { FAILED = true });
        return None;
    }
    log::line(&[log::Part::Text(b"bluetooth: scanning on port "), log::Part::Number(port as u64)]);
    let mut inputs: Inputs = [None; MAX_INPUTS];
    inputs[0] = Some(Input::bluetooth(endpoint));
    Some(inputs)
}

fn begin<H: Host>(host: &mut H, device: &mut H::Device, endpoint: &Endpoint) -> Result<(), (u16, u8)> {
    let commands: [(u16, &[u8]); 5] = [
        (RESET, &[]),
        (SET_EVENT_MASK, &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x1F, 0x00, 0x20]), // はじめの値に、LE Meta を足す
        (LE_SET_EVENT_MASK, &[0x1F, 0, 0, 0, 0, 0, 0, 0]),
        (LE_SET_SCAN_PARAMETERS, &[0, 0x10, 0, 0x10, 0, 0, 0]), // こちらからは何も送らず、休まずに受け取る
        (LE_SET_SCAN_ENABLE, &[1, 0]),
    ];
    for (command, parameters) in commands {
        let status = send(host, device, command, parameters).and_then(|()| answer(host, device, endpoint, command)).unwrap_or(0xFF);
        if status != 0 {
            return Err((command, status));
        }
    }
    Ok(())
}

fn send<H: Host>(host: &mut H, device: &mut H::Device, command: u16, parameters: &[u8]) -> Option<()> {
    let buffer = unsafe { core::slice::from_raw_parts_mut(H::buffer(device) as *mut u8, ANSWER) };
    let length = 3 + parameters.len();
    buffer[..2].copy_from_slice(&command.to_le_bytes());
    buffer[2] = parameters.len() as u8;
    buffer[3..length].copy_from_slice(parameters);
    host.control(device, 0x20, 0, 0, 0, length as u16)
}

// command の結果を待つ
fn answer<H: Host>(host: &mut H, device: &mut H::Device, endpoint: &Endpoint, command: u16) -> Option<u8> {
    let addr = H::buffer(device) + ANSWER;
    let mut packets = Packets::new();
    for _ in 0..TRIES {
        let length = host.transfer(device, endpoint.address, addr, endpoint.max_packet as usize)?;
        let packet = unsafe { core::slice::from_raw_parts(addr as *const u8, length) };
        match packets.push(packet) {
            Some((COMMAND_COMPLETE, [_, low, high, status, ..])) | Some((COMMAND_STATUS, [status, _, low, high, ..])) if [*low, *high] == command.to_le_bytes() => return Some(*status),
            _ => {}
        }
    }
    None
}

// 届いたパケットを読む（タイマー割り込みから呼ばれる）
pub fn report(packet: &[u8]) {
    let events = unsafe { &mut *(&raw mut EVENTS) };
    if let Some((LE_META, [ADVERTISING_REPORT, count, rest @ ..])) = events.push(packet) {
        let mut rest = rest;
        for _ in 0..*count {
            // 種類、アドレスの種類、アドレス（6 バイト）、長さ、広告、電波の強さ
            let Some((head, next)) = rest.split_at_checked(9) else { return };
            let Some((advert, next)) = next.split_at_checked(head[8] as usize + 1) else { return };
            read(&advert[..advert.len() - 1]);
            rest = next;
        }
    }
}

// 広告は [長さ, 種類, 中身] の並び
fn read(mut advert: &[u8]) {
    while let Some((&length, rest)) = advert.split_first() {
        let Some((item, next)) = rest.split_at_checked(length as usize) else { return };
        if let [SERVICE_DATA, low, high, data @ ..] = item
            && PASSKEY.contains(&u16::from_le_bytes([*low, *high]))
            && let Ok(data) = data.try_into()
        {
            keep(data);
        }
        advert = next;
    }
}

// 同じものは何度も届くので、1 つだけ覚える
fn keep(data: [u8; ADVERT]) {
    unsafe {
        let adverts = &mut *(&raw mut ADVERTS);
        if COUNT < MAX_ADVERTS && !adverts[..COUNT].contains(&data) {
            adverts[COUNT] = data;
            COUNT += 1;
        }
    }
}
