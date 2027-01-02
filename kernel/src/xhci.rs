// xHCI: USB のホストコントローラ（USB 機器とのやりとりをまとめて引き受けてくれる機器）
//
// やりとりは「TRB」という16バイトの指示書を、メモリ上の輪っか（リング）に並べて行う
//   コマンドリング : コントローラへの指示（機器に番号を振る、など）
//   転送リング     : 機器の口（エンドポイント）ごとに1本。データの送受信
//   イベントリング : コントローラからの返事
// TRB を並べたら「ドアベル」レジスタに書き込んで知らせ、イベントリングに返事が来るのを待つ
use crate::{hid::{self, Attached, Inputs}, memory, paging, pci::Pci, timer, usb::{clear_page, read32, read64, wait_until, write32, write64, Endpoint, Host, GET_DESCRIPTOR, SET_CONFIGURATION, TIMEOUT}};
use core::sync::atomic::{fence, Ordering};
use hub::{Hubs, Path, Place};

mod hub;

pub const PCI_CLASS: u32 = 0x0C0330; // シリアルバス・USB・xHCI

// オペレーショナルレジスタ
const USBCMD: usize = 0x00;
const USBSTS: usize = 0x04;
const CRCR: usize = 0x18;   // コマンドリングの場所
const DCBAAP: usize = 0x30; // 機器の情報（デバイスコンテキスト）の一覧の場所
const CONFIG: usize = 0x38;
const PORTSC: usize = 0x400; // ポートの状態（ポート1つにつき 0x10 バイト）

const RUN: u32 = 1 << 0;
const RESET: u32 = 1 << 1;
const HALTED: u32 = 1 << 0;
const NOT_READY: u32 = 1 << 11;

// PORTSC
const CONNECTED: u32 = 1 << 0;
const ENABLED: u32 = 1 << 1;
const PORT_RESET: u32 = 1 << 4;
const PORT_POWER: u32 = 1 << 9;
const CONNECT_CHANGE: u32 = 1 << 17;
const PORT_RESET_CHANGE: u32 = 1 << 21;
const PORT_CHANGES: u32 = 0x7F << 17;  // 1を書くと消える「変化あり」の印
const PORT_PRESERVE: u32 = 0x0E00_C3E0; // 書き込むときに残しておく設定（それ以外のbitに1を書くと、ポートが止まったりする）

// 速度
const FULL_SPEED: u32 = 1;
const LOW_SPEED: u32 = 2;
const HIGH_SPEED: u32 = 3;
const SUPER_SPEED: u32 = 4;

// TRB の種類
const NORMAL: u32 = 1;
const SETUP: u32 = 2;
const DATA: u32 = 3;
const STATUS: u32 = 4;
const LINK: u32 = 6;
const ENABLE_SLOT: u32 = 9;
const DISABLE_SLOT: u32 = 10;
const ADDRESS_DEVICE: u32 = 11;
const CONFIGURE_ENDPOINT: u32 = 12;
const EVALUATE_CONTEXT: u32 = 13;
const RESET_ENDPOINT: u32 = 14;
const SET_DEQUEUE: u32 = 16;
const TRANSFER_EVENT: u32 = 32;
const COMMAND_COMPLETION: u32 = 33;

// TRB の設定
const CYCLE: u32 = 1 << 0;
const TOGGLE_CYCLE: u32 = 1 << 1;
const SHORT_OK: u32 = 1 << 2;  // 予定より短く届いても返事をくれる
const CHAIN: u32 = 1 << 4;     // 次の TRB とつながっている（ひとまとまりの転送 = TD）
const IOC: u32 = 1 << 5;       // 終わったら返事をくれる
const IMMEDIATE: u32 = 1 << 6; // データを TRB の中に直接書いた
const DIR_IN: u32 = 1 << 16;   // 機器 → こちら

// 返事の結果
const SUCCESS: u32 = 1;
const SHORT_PACKET: u32 = 13;

// エンドポイントの種類
const EP_CONTROL: u32 = 4;
const EP_HALTED: u32 = 2; // エンドポイントの状態。断られて止まっている

const INPUT_DEVICES: usize = 8; // 同時に使えるマウス・キーボードの数
const RING_SIZE: usize = memory::PAGE_SIZE / 16; // 1ページに入る TRB の数（256）
const BOUNDARY: usize = 0x1_0000;               // TRB 1つのデータは、64KB の境目をまたげない
const MAX_TRANSFER: usize = (RING_SIZE - 3) * BOUNDARY; // 1回の transfer で送れる最大（TRB が転送リング1本に収まる量。約 15MB）

// TRB を並べる輪っか。最後の1つは先頭に戻る Link TRB
struct Ring {
    base: usize,
    index: usize,
    cycle: u32, // 1周するたびに 0 と 1 が入れ替わる。コントローラはこれを見て新しい TRB かどうかを判断する
    max_packet: u32, // エンドポイントが一度に送れる量（転送リングだけ使う）
}

impl Ring {
    fn new() -> Option<Ring> {
        Some(Ring { base: memory::alloc()?, index: 0, cycle: 1, max_packet: 0 })
    }

    // TRB を1つ置いて、その番地を返す
    fn push(&mut self, param: u64, status: u32, control: u32) -> usize {
        let addr = self.base + self.index * 16;
        write_trb(addr, param, status, control | self.cycle);
        self.index += 1;
        if self.index == RING_SIZE - 1 {
            let chain = control & CHAIN; // TD の途中なら、Link TRB もつなぐ
            write_trb(self.base + self.index * 16, self.base as u64, 0, LINK << 10 | TOGGLE_CYCLE | chain | self.cycle);
            self.index = 0;
            self.cycle ^= 1;
        }
        addr
    }
}

fn write_trb(addr: usize, param: u64, status: u32, control: u32) {
    write64(addr, param);
    write32(addr + 8, status);
    write32(addr + 12, control); // cycle の入った control を最後に書く（途中の TRB を読まれないように）
}

struct Event {
    param: u64,
    status: u32,
    control: u32,
}

impl Event {
    fn kind(&self) -> u32 {
        (self.control >> 10) & 0x3F
    }
    fn code(&self) -> u32 {
        self.status >> 24
    }
    fn slot(&self) -> usize {
        (self.control >> 24) as usize
    }
    // 転送リングの番号（DCI）
    fn endpoint(&self) -> usize {
        (self.control >> 16 & 0x1F) as usize
    }
    fn ok(&self) -> bool {
        self.code() == SUCCESS || self.code() == SHORT_PACKET
    }
}

// USB 機器1台
pub struct Device {
    slot: usize,
    output: usize, // コントローラが機器の状態を書き込む場所（デバイスコンテキスト）
    input: usize,  // 設定を変えるときに、こちらが書いて渡す場所（インプットコンテキスト）
    pub buffer: usize, // やりとりに使う1ページ
    speed: u32,
    rings: &'static mut [Option<Ring>; 32], // エンドポイントごとの転送リング（1ページを借りて置く）
}

impl Device {
    fn new(slot: usize, speed: u32) -> Option<Device> {
        Some(Device {
            slot,
            speed,
            output: memory::alloc()?,
            input: memory::alloc()?,
            buffer: memory::alloc()?,
            rings: memory::alloc_table()?,
        })
    }
}

// エンドポイントの番号（0x81 なら「1番・機器→こちら」）を、コンテキストの何番目か（DCI）にする
pub fn dci(endpoint: u8) -> usize {
    (endpoint & 0xF) as usize * 2 + (endpoint >> 7) as usize
}

pub struct Xhci {
    op: usize,
    doorbell: usize,
    interrupter: usize,
    ports: usize,
    context_size: usize,
    dcbaa: usize,
    command: Ring,
    event: usize,
    event_index: usize,
    event_cycle: u32,
    inputs: &'static mut [Option<Attached<Device>>; INPUT_DEVICES],
    hubs: Hubs,
}

impl Xhci {
    pub fn open(pci: Pci) -> Option<Xhci> {
        let base = paging::map_mmio(pci.bar0(), 0x10000)?;
        pci.enable();
        route_ports_to_xhci(pci);

        let cap_length = (read32(base) & 0xFF) as usize;
        let hcsparams1 = read32(base + 0x04);
        let hcsparams2 = read32(base + 0x08);
        let hccparams1 = read32(base + 0x10);
        let op = base + cap_length;
        let runtime = base + (read32(base + 0x18) & !0x1F) as usize;

        take_from_bios(base, hccparams1);

        // 止めてからリセットする
        write32(op + USBCMD, read32(op + USBCMD) & !RUN);
        wait_until(|| read32(op + USBSTS) & HALTED != 0)?;
        write32(op + USBCMD, RESET);
        wait_until(|| read32(op + USBCMD) & RESET == 0 && read32(op + USBSTS) & NOT_READY == 0)?;

        let max_slots = hcsparams1 & 0xFF;
        write32(op + CONFIG, max_slots);

        let dcbaa = memory::alloc()?;
        // コントローラが作業用に使うページ（スクラッチパッド）を求められたら渡す
        let scratchpads = ((hcsparams2 >> 21) & 0x1F) << 5 | (hcsparams2 >> 27) & 0x1F;
        if scratchpads > 0 {
            let list = memory::alloc()?;
            for i in 0..scratchpads as usize {
                write64(list + i * 8, memory::alloc()? as u64);
            }
            write64(dcbaa, list as u64);
        }
        write64(op + DCBAAP, dcbaa as u64);

        let command = Ring::new()?;
        write64(op + CRCR, command.base as u64 | 1);

        // イベントリングは「どこに何個あるか」の表（ERST）で渡す
        let event = memory::alloc()?;
        let erst = memory::alloc()?;
        write64(erst, event as u64);
        write32(erst + 8, RING_SIZE as u32);
        let interrupter = runtime + 0x20;
        write32(interrupter + 0x08, 1); // ERST の行数
        write64(interrupter + 0x18, event as u64); // 次に読む場所
        write64(interrupter + 0x10, erst as u64);

        let xhci = Xhci {
            op,
            doorbell: base + (read32(base + 0x14) & !0x3) as usize,
            interrupter,
            ports: (hcsparams1 >> 24) as usize,
            context_size: if hccparams1 & (1 << 2) != 0 { 64 } else { 32 },
            dcbaa,
            command,
            event,
            event_index: 0,
            event_cycle: 1,
            inputs: memory::alloc_table()?,
            hubs: Hubs::new(),
        };

        for port in 1..=xhci.ports {
            let reg = xhci.portsc(port);
            if read32(reg) & PORT_POWER == 0 {
                write32(reg, (read32(reg) & PORT_PRESERVE) | PORT_POWER);
            }
        }

        write32(op + USBCMD, RUN);
        wait_until(|| read32(op + USBSTS) & HALTED == 0)?;
        timer::sleep(300); // つながっている機器に気づくまで待つ
        Some(xhci)
    }

    fn portsc(&self, port: usize) -> usize {
        self.op + PORTSC + (port - 1) * 0x10
    }

    fn ring_doorbell(&self, slot: usize, target: usize) {
        fence(Ordering::SeqCst); // ここまでに書いたメモリを、コントローラから見えるようにしてから知らせる
        write32(self.doorbell + slot * 4, target as u32);
    }

    // 届いている返事を1つ取り出す
    fn take_event(&mut self) -> Option<Event> {
        let addr = self.event + self.event_index * 16;
        let control = read32(addr + 12);
        if control & CYCLE != self.event_cycle {
            return None;
        }
        let event = Event { param: read64(addr), status: read32(addr + 8), control };
        self.event_index += 1;
        if self.event_index == RING_SIZE {
            self.event_index = 0;
            self.event_cycle ^= 1;
        }
        // どこまで読んだかを知らせる（bit3 = 処理中の印を消す）
        write64(self.interrupter + 0x18, (self.event + self.event_index * 16) as u64 | 1 << 3);
        fence(Ordering::SeqCst); // コントローラが書いたメモリを、ここから先で読み直させる
        Some(event)
    }

    fn next_event(&mut self, end: u64) -> Option<Event> {
        loop {
            if let Some(event) = self.take_event() {
                return Some(event);
            }
            if timer::ticks() > end {
                return None;
            }
            core::hint::spin_loop();
        }
    }

    // trb への返事を待つ。slot は転送している機器（コマンドなら 0）
    fn wait(&mut self, kind: u32, trb: usize, slot: usize) -> Option<Event> {
        let end = timer::ticks() + TIMEOUT; // レポートが届き続けていても、ここで諦める
        loop {
            let event = self.next_event(end)?;
            if self.input_event(&event) {
                continue;
            }
            if event.kind() == kind && event.param == trb as u64 {
                return Some(event);
            }
            if event.kind() == TRANSFER_EVENT && event.slot() == slot && !event.ok() {
                return None; // 途中の TRB で失敗した
            }
        }
    }

    fn command(&mut self, param: u64, control: u32) -> Option<Event> {
        let trb = self.command.push(param, 0, control);
        self.ring_doorbell(0, 0);
        let event = self.wait(COMMAND_COMPLETION, trb, 0)?;
        if event.code() != SUCCESS {
            return None;
        }
        Some(event)
    }

    // ポートをリセットして使えるようにし、速度を返す
    fn reset_port(&mut self, port: usize) -> Option<u32> {
        let reg = self.portsc(port);
        let value = read32(reg);
        if value & CONNECTED == 0 {
            return None;
        }
        // USB 3 のポートは勝手に使えるようになるが、USB 2 のポートはリセットが必要（一度使った機器の番号も、リセットで消える）
        if value & ENABLED == 0 || (value >> 10) & 0xF <= HIGH_SPEED {
            write32(reg, (value & PORT_PRESERVE) | PORT_RESET);
            wait_until(|| read32(reg) & PORT_RESET_CHANGE != 0)?;
            timer::sleep(10);
        }
        let value = read32(reg);
        write32(reg, (value & PORT_PRESERVE) | PORT_CHANGES);
        if value & ENABLED == 0 {
            return None;
        }
        Some((value >> 10) & 0xF)
    }

    fn address(&mut self, device: &mut Device, path: Path) -> Option<()> {
        let speed = device.speed;
        write64(self.dcbaa + device.slot * 8, device.output as u64);

        let max_packet = match speed {
            LOW_SPEED | FULL_SPEED => 8,
            HIGH_SPEED => 64,
            _ => 512,
        };
        let ring = Ring::new()?;
        let input = device.input;
        let cs = self.context_size;
        clear_page(input);
        write32(input + 4, 0b11); // スロットとエンドポイント0を設定する
        write32(input + cs, path.route | speed << 20 | 1 << 27); // スロット: ハブの下のポート・速度・使うエンドポイントは0まで
        write32(input + cs + 4, (path.root as u32) << 16); // スロット: ルートのポート
        if let Some((slot, port)) = path.tt {
            write32(input + cs + 8, slot as u32 | (port as u32) << 8); // スロット: 通訳する TT
        }
        write_endpoint(input + cs * 2, EP_CONTROL, max_packet, 8, &ring);
        device.rings[1] = Some(ring);
        self.command(input as u64, ADDRESS_DEVICE << 10 | (device.slot as u32) << 24)?;

        // Full Speed の機器は、エンドポイント0で一度に送れる量が8〜64バイトのどれか。聞いてから設定し直す
        if speed == FULL_SPEED {
            self.control(device, 0x80, GET_DESCRIPTOR, 0x0100, 0, 8)?;
            let max_packet = unsafe { core::ptr::read_volatile((device.buffer + 7) as *const u8) } as u32;
            clear_page(input);
            write32(input + 4, 0b10);
            write32(input + cs * 2 + 4, 3 << 1 | EP_CONTROL << 3 | max_packet << 16);
            self.command(input as u64, EVALUATE_CONTEXT << 10 | (device.slot as u32) << 24)?;
        }
        Some(())
    }

    // index 番の機器の input 番の入力で、レポートを1つ待ち始める
    fn arm(&mut self, index: usize, input: usize) {
        let Some(attached) = &mut self.inputs[index] else { return };
        let Some(Some(info)) = attached.inputs.get(input).copied() else { return };
        let target = dci(info.endpoint.address);
        let (slot, buffer) = (attached.device.slot, hid::report_buffer(attached.device.buffer, input));
        let Some(ring) = attached.device.rings[target].as_mut() else { return };
        ring.push(buffer as u64, info.report_size() as u32, NORMAL << 10 | SHORT_OK | IOC);
        self.ring_doorbell(slot, target);
    }

    // 機器が断ると、エンドポイント0は止まったままになる。続けて使えるように、次の TRB から動かし直す
    fn recover_control(&mut self, device: &Device) {
        let state = read32(device.output + self.context_size) & 0b111;
        let Some(ring) = device.rings[1].as_ref().filter(|_| state == EP_HALTED) else { return };
        let next = (ring.base + ring.index * 16) as u64 | ring.cycle as u64;
        let target = 1 << 16 | (device.slot as u32) << 24;
        if self.command(0, RESET_ENDPOINT << 10 | target).is_some() {
            self.command(next, SET_DEQUEUE << 10 | target);
        }
    }

    // マウス・キーボード・ハブからの知らせなら処理して true を返す
    fn input_event(&mut self, event: &Event) -> bool {
        if event.kind() != TRANSFER_EVENT {
            return false;
        }
        if self.hub_event(event.slot(), event.endpoint(), event.ok()) {
            return true;
        }
        let Some(index) = self.inputs.iter().position(|m| m.as_ref().is_some_and(|m| m.device.slot == event.slot())) else { return false };
        let Some(attached) = &mut self.inputs[index] else { return false };
        let Some(input) = attached.inputs.iter().position(|i| i.is_some_and(|i| dci(i.endpoint.address) == event.endpoint())) else { return true };
        if attached.dead {
            return true; // つなぎ直すまで使わない
        }
        if !event.ok() {
            attached.dead = true;
            return true;
        }
        let size = attached.inputs[input].map_or(0, |i| i.report_size());
        let length = size.saturating_sub((event.status & 0xFF_FFFF) as usize);
        attached.report(input, hid::report_buffer(attached.device.buffer, input), length);
        if !attached.dead {
            self.arm(index, input);
        }
        true
    }

    // エンドポイントを使えるようにして、機器の設定（コンフィギュレーション）を選ぶ
    //   hub はハブのとき（下のポートの数, TT が次の転送までに置く間）
    fn configure_slot(&mut self, device: &mut Device, configuration: u8, endpoints: &[Endpoint], hub: Option<(u32, u32)>) -> Option<()> {
        let input = device.input;
        let cs = self.context_size;
        clear_page(input);

        let mut add = 1; // スロット
        let mut last = 1;
        for &Endpoint { address: endpoint, attributes, max_packet, interval } in endpoints {
            let index = dci(endpoint);
            let mut ring = Ring::new()?;
            ring.max_packet = max_packet as u32;
            let kind = (attributes & 0b11) as u32 + if endpoint & 0x80 != 0 { 4 } else { 0 }; // 2 = Bulk OUT, 6 = Bulk IN …
            let context = input + cs * (index + 1);
            if attributes & 0b11 == 3 {
                // Interrupt: 聞く間隔（125us の 2 の何乗倍か）と、1回の間隔で運ぶ量も書く
                let interval = match device.speed {
                    LOW_SPEED | FULL_SPEED => (interval.max(1) as u32 * 8).ilog2().clamp(3, 10),
                    _ => interval.clamp(1, 16) as u32 - 1,
                };
                write_endpoint(context, kind, max_packet as u32, max_packet as u32 | (max_packet as u32) << 16, &ring);
                write32(context, interval << 16);
            } else {
                write_endpoint(context, kind, max_packet as u32, 3072, &ring);
            }
            device.rings[index] = Some(ring);
            add |= 1 << index;
            last = last.max(index);
        }
        write32(input + 4, add);

        // スロットはコントローラが書いたものを写して、使うエンドポイントの数だけ変える
        unsafe { core::ptr::copy_nonoverlapping(device.output as *const u8, (input + cs) as *mut u8, cs) };
        write32(input + cs, (read32(input + cs) & !(0x1F << 27)) | (last as u32) << 27);
        if let Some((ports, think_time)) = hub {
            write32(input + cs, read32(input + cs) | 1 << 26); // ハブ
            write32(input + cs + 4, read32(input + cs + 4) | ports << 24);
            write32(input + cs + 8, read32(input + cs + 8) | think_time << 16);
        }

        self.command(input as u64, CONFIGURE_ENDPOINT << 10 | (device.slot as u32) << 24)?;
        self.control(device, 0x00, SET_CONFIGURATION, configuration as u16, 0, 0)
    }

    fn gone(&self, attached: &Attached<Device>) -> bool {
        attached.finished() || !self.connected(attached.port) || self.replugged(attached.port)
    }
}

impl Host for Xhci {
    type Device = Device;

    const MAX_TRANSFER: usize = MAX_TRANSFER;
    const LONG_REPORTS: bool = true;

    fn ports(&self) -> usize {
        self.all_ports()
    }

    fn connected(&self, port: usize) -> bool {
        match self.place(port) {
            Some(Place::Root(port)) => read32(self.portsc(port)) & CONNECTED != 0,
            Some(Place::Hub(index, port)) => self.hub_connected(index, port),
            None => false,
        }
    }

    fn buffer(device: &Device) -> usize {
        device.buffer
    }

    // ポートにつながっている機器に番号を振って、エンドポイント0（制御用）で話せるようにする
    //   ハブなら、ここで使い始めて None を返す（下のポートは、続きの番号で開く）
    fn open_port(&mut self, port: usize) -> Option<Device> {
        if self.hub_on(port) {
            return None;
        }
        let (speed, path) = match self.place(port)? {
            Place::Root(root) => (self.reset_port(root)?, Path::root(root)),
            Place::Hub(index, hub_port) => self.reset_hub_port(index, hub_port)?,
        };
        let slot = (self.command(0, ENABLE_SLOT << 10)?.control >> 24) as usize;
        let mut device = Device::new(slot, speed)?;
        if self.address(&mut device, path).is_none() {
            self.close(device);
            return None;
        }
        self.take_hub(device, port, path)
    }

    fn close(&mut self, device: Device) {
        self.command(0, DISABLE_SLOT << 10 | (device.slot as u32) << 24);
        write64(self.dcbaa + device.slot * 8, 0);
        memory::free(device.output);
        memory::free(device.input);
        memory::free(device.buffer);
        for ring in device.rings.iter().flatten() {
            memory::free(ring.base);
        }
        memory::free(device.rings.as_ptr() as usize);
    }

    // エンドポイント0で、制御用のリクエストを送る。データは device.buffer に読み書きする
    fn control(&mut self, device: &mut Device, request_type: u8, request: u8, value: u16, index: u16, length: u16) -> Option<()> {
        let device_to_host = request_type & 0x80 != 0;
        let ring = device.rings[1].as_mut()?;
        let setup = request_type as u64 | (request as u64) << 8 | (value as u64) << 16 | (index as u64) << 32 | (length as u64) << 48;
        let transfer_type = match (length, device_to_host) {
            (0, _) => 0,
            (_, false) => 2,
            (_, true) => 3,
        };
        ring.push(setup, 8, SETUP << 10 | IMMEDIATE | transfer_type << 16);
        if length > 0 {
            ring.push(device.buffer as u64, length as u32, DATA << 10 | if device_to_host { DIR_IN } else { 0 });
        }
        // 最後は、データと逆向きで「終わり」を伝える
        let status_in = length == 0 || !device_to_host;
        let trb = ring.push(0, 0, STATUS << 10 | IOC | if status_in { DIR_IN } else { 0 });
        self.ring_doorbell(device.slot, 1);
        if self.wait(TRANSFER_EVENT, trb, device.slot).filter(Event::ok).is_none() {
            self.recover_control(device);
            return None;
        }
        Some(())
    }

    // エンドポイントを使えるようにして、機器の設定（コンフィギュレーション）を選ぶ
    fn configure(&mut self, device: &mut Device, configuration: u8, endpoints: &[Endpoint]) -> Option<()> {
        self.configure_slot(device, configuration, endpoints, None)
    }

    // Bulk・Interrupt のエンドポイントで、addr から length バイトを送る（受け取る）。実際の量を返す
    //   64KB の境目ごとに TRB を分けて、チェインでつなぐ。終わりの TRB にだけ返事を頼む
    fn transfer(&mut self, device: &mut Device, endpoint: u8, addr: usize, length: usize) -> Option<usize> {
        if length > MAX_TRANSFER {
            return None;
        }
        let index = dci(endpoint);
        let ring = device.rings[index].as_mut()?;
        let mut done = 0;
        let trb = loop {
            let start = addr + done;
            let len = (length - done).min(BOUNDARY - start % BOUNDARY);
            done += len;
            let rest = length - done;
            // TD Size: この TRB のあとに残っているパケットの数（最大31）
            let td_size = if ring.max_packet == 0 { 0 } else { rest.div_ceil(ring.max_packet as usize).min(31) as u32 };
            let flags = if rest > 0 { CHAIN } else { IOC };
            let trb = ring.push(start as u64, len as u32 | td_size << 17, NORMAL << 10 | SHORT_OK | flags);
            if rest == 0 {
                break trb;
            }
        };
        self.ring_doorbell(device.slot, index);
        let event = self.wait(TRANSFER_EVENT, trb, device.slot)?;
        if !event.ok() {
            return None;
        }
        Some(length - (event.status & 0xFF_FFFF) as usize) // 下位24bit = 届かなかった量
    }

    fn attach_input(&mut self, port: usize, device: Device, inputs: Inputs) {
        let Some(index) = self.inputs.iter().position(Option::is_none) else { return self.close(device) };
        self.inputs[index] = Some(Attached::new(port, device, inputs));
        for input in 0..hid::MAX_INPUTS {
            self.arm(index, input);
        }
    }

    fn has_input(&self, port: usize) -> bool {
        self.inputs.iter().flatten().any(|m| m.port == port)
    }

    fn hub_changed(&self) -> bool {
        self.hubs_changed()
    }

    fn refresh_hubs(&mut self) -> u64 {
        self.refresh()
    }

    fn input_gone(&self) -> bool {
        self.inputs.iter().flatten().any(|m| self.gone(m))
    }

    fn drop_inputs(&mut self) {
        for index in 0..INPUT_DEVICES {
            if self.inputs[index].as_ref().is_some_and(|m| self.gone(m)) {
                if let Some(attached) = self.inputs[index].take() {
                    self.close(attached.detach());
                }
            }
        }
    }

    fn poll_inputs(&mut self) {
        if self.inputs.iter().all(Option::is_none) && !self.has_hubs() {
            return;
        }
        while let Some(event) = self.take_event() {
            self.input_event(&event);
        }
    }
}

// エンドポイントコンテキスト（エンドポイントの設定）を書く
fn write_endpoint(addr: usize, kind: u32, max_packet: u32, average: u32, ring: &Ring) {
    write32(addr + 4, 3 << 1 | kind << 3 | max_packet << 16); // エラー時に3回までやり直す
    write64(addr + 8, ring.base as u64 | ring.cycle as u64);
    write32(addr + 16, average); // 1つの TRB で送る量の目安
}

// BIOS は USB メモリから起動するために xHCI を使っている。使うのをやめてもらう
fn take_from_bios(base: usize, hccparams1: u32) {
    let mut offset = ((hccparams1 >> 16) * 4) as usize; // 拡張機能のリスト
    while offset != 0 {
        let addr = base + offset;
        let cap = read32(addr);
        if cap & 0xFF == 1 {
            // USB Legacy Support
            write32(addr, cap | 1 << 24); // OS が使います
            let _ = wait_until(|| read32(addr) & (1 << 16) == 0); // BIOS が手を離すのを待つ
            write32(addr + 4, (read32(addr + 4) & 0x000E_1FEE) | 0xE000_0000); // BIOS への通知（SMI）を止める
            return;
        }
        let next = ((cap >> 8) & 0xFF) as usize;
        offset = if next == 0 { 0 } else { offset + next * 4 };
    }
}

// 一部の Intel のチップセット（7〜9シリーズ）は、USB のポートが起動時に古いコントローラ（EHCI）側につながっている。xHCI 側に切り替える
fn route_ports_to_xhci(pci: Pci) {
    const SWITCHABLE: [u16; 5] = [0x1E31, 0x8C31, 0x9C31, 0x8CB1, 0x9CB1];
    if pci.vendor() != 0x8086 || !SWITCHABLE.contains(&pci.device_id()) {
        return;
    }
    pci.write(0xD8, pci.read(0xDC)); // USB 3
    pci.write(0xD0, pci.read(0xD4)); // USB 2
}
