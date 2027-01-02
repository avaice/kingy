// UHCI: USB 1.1 のホストコントローラ（Intel）。EHCI が扱わない低速・フルスピードの機器がつながる
//
// コントローラは 1ms（フレーム）ごとに「フレームリスト」の1行を読み、そこにつながった QH を順にたどる
//   QH : 仕事の列の先頭
//   TD : パケット1つの送受信
// どのフレームからも、マウス・キーボード用の QH（ポートごとに、入力の数だけ）→ 制御・Bulk 用の QH の順につなぐ
use crate::{hid::{self, Attached, Inputs, MAX_INPUTS}, io::{inw, outl, outw}, memory, pci::{self, Pci}, timer, usb::{self, read32, wait_until, write32, Endpoint, Host, GET_DESCRIPTOR, SET_ADDRESS, SET_CONFIGURATION}};
use core::sync::atomic::{fence, Ordering};

pub const PCI_CLASS: u32 = 0x0C0300; // シリアルバス・USB・UHCI

const LEGACY: u8 = 0xC0; // PCI の設定の中の、BIOS がキーボードなどのまねをするための設定

// レジスタ（I/O ポート）
const USBCMD: u16 = 0x00;
const USBSTS: u16 = 0x02;
const USBINTR: u16 = 0x04;
const FRNUM: u16 = 0x06;
const FRBASEADD: u16 = 0x08;
const PORTSC: u16 = 0x10; // ポートの状態（ポート1つにつき 2 バイト）

const RUN: u16 = 1 << 0;
const RESET: u16 = 1 << 1;
const CONFIGURED: u16 = 1 << 6;
const MAX_PACKET_64: u16 = 1 << 7;
const HALTED: u16 = 1 << 5;

// PORTSC
const CONNECTED: u16 = 1 << 0;
const CONNECT_CHANGE: u16 = 1 << 1; // 1を書くと消える
const ENABLED: u16 = 1 << 2;
const ENABLE_CHANGE: u16 = 1 << 3;  // 1を書くと消える
const LOW_SPEED: u16 = 1 << 8;
const PORT_RESET: u16 = 1 << 9;

// ポインタの下位ビット
const TERMINATE: u32 = 1;
const QH_TYPE: u32 = 1 << 1;
const DEPTH_FIRST: u32 = 1 << 2; // 1つのフレームの中で、次の TD に続けて進む

// TD の状態
const ACTIVE: u32 = 1 << 23;
const STALLED: u32 = 1 << 22; // 止まった（エラーか STALL）
const NO_RESPONSE: u32 = 1 << 18; // 返事がない・壊れていた
const TD_LOW_SPEED: u32 = 1 << 26;
const ERROR_LIMIT: u32 = 3 << 27; // エラー時に3回までやり直す
const SHORT_DETECT: u32 = 1 << 29; // 短く届いたら、次の TD に進まない

const PID_SETUP: u32 = 0x2D;
const PID_IN: u32 = 0x69;
const PID_OUT: u32 = 0xE1;

const PORTS: usize = 2;
const FRAMES: usize = memory::PAGE_SIZE / 4;
const TD_SIZE: usize = 32;
const TD_PAGES: usize = 8;
const TDS: usize = TD_PAGES * memory::PAGE_SIZE / TD_SIZE; // 制御・Bulk 用の1回の仕事に使える TD の数（1024）
const BULK_PACKET: usize = 64; // フルスピードの Bulk で一度に送れる最大

// Uhci.page の中の場所
const INPUT_QHS: usize = PORTS * MAX_INPUTS; // マウス・キーボード用の QH（先頭から）
const CONTROL_QH: usize = INPUT_QHS * 16;
const SETUP_OFFSET: usize = CONTROL_QH + 16;
const INPUT_TD: usize = (SETUP_OFFSET + 8).next_multiple_of(TD_SIZE);

// index 番のポートの、input 番の入力の QH・TD（Uhci.page の中の場所）
fn input_qh(index: usize, input: usize) -> usize {
    (index * MAX_INPUTS + input) * 16
}

fn input_td(index: usize, input: usize) -> usize {
    INPUT_TD + (index * MAX_INPUTS + input) * TD_SIZE
}

pub struct Device {
    buffer: usize,
    port: usize,
    address: u32,
    low_speed: bool,
    max_packet: usize,
    bulk: [Bulk; 2], // OUT・IN（Interrupt も、transfer で使うときは同じに扱う）
}

#[derive(Clone, Copy, Default)]
struct Bulk {
    max_packet: usize, // 0 = 使えない
    toggle: u32,
}

pub struct Uhci {
    io: u16,
    frames: usize, // フレームリスト
    page: usize,   // QH・SETUP パケット・マウスとキーボード用の TD を置く1ページ
    tds: usize,    // 制御・Bulk 用の TD を置く場所
    inputs: [Option<Attached<Device>>; PORTS],
    toggles: [[u32; MAX_INPUTS]; PORTS],
}

fn actual_length(status: u32) -> usize {
    (status.wrapping_add(1) & 0x7FF) as usize
}

// BIOS への通知（SMI）を止める
fn stop_legacy(pci: Pci) {
    pci.write(LEGACY, (pci.read(LEGACY) & 0xFFFF_0000) | 0x8F00);
}

// BIOS は USB の機器をキーボードなどに見せるため、PS/2 のポート（0x60・0x64）の読み書きを横取りしていることがある。
// PS/2 の機器に話しかける前に、やめてもらう
pub fn release_ps2() {
    pci::find(PCI_CLASS, |pci| {
        stop_legacy(pci);
        None::<()>
    });
}

impl Uhci {
    pub fn open(pci: Pci) -> Option<Uhci> {
        let io = pci.io_bar(4)?;
        pci.enable_io();
        stop_legacy(pci);

        unsafe {
            outw(io + USBINTR, 0); // 割り込みは使わない
            outw(io + USBCMD, RESET);
            wait_until(|| inw(io + USBCMD) & RESET == 0)?;
        }
        let uhci = Uhci {
            io,
            frames: memory::alloc()?,
            page: memory::alloc()?,
            tds: memory::alloc_contiguous(TD_PAGES)?,
            inputs: [const { None }; PORTS],
            toggles: [[0; MAX_INPUTS]; PORTS],
        };
        for i in 0..INPUT_QHS {
            let qh = uhci.page + i * 16;
            write32(qh, (qh + 16) as u32 | QH_TYPE);
            write32(qh + 4, TERMINATE);
        }
        write32(uhci.page + CONTROL_QH, TERMINATE);
        write32(uhci.page + CONTROL_QH + 4, TERMINATE);
        uhci.schedule();
        unsafe {
            outw(io + FRNUM, 0);
            outl(io + FRBASEADD, uhci.frames as u32);
            outw(io + USBSTS, 0x3F);
            outw(io + USBCMD, RUN | CONFIGURED | MAX_PACKET_64);
            wait_until(|| inw(io + USBSTS) & HALTED == 0)?;
        }
        timer::sleep(100); // つながっている機器に気づくまで待つ
        Some(uhci)
    }

    // マウス・キーボードに聞く間隔（2 の累乗 ms）に合わせて、フレームリストを書く
    fn schedule(&self) {
        let interval = self.inputs.iter().flatten().flat_map(|m| m.inputs.iter().flatten()).map(|i| 1 << i.endpoint.interval.clamp(1, 8).ilog2()).min();
        for i in 0..FRAMES {
            let input = interval.is_some_and(|interval: usize| i % interval == 0);
            let qh = self.page + if input { 0 } else { CONTROL_QH };
            write32(self.frames + i * 4, qh as u32 | QH_TYPE);
        }
    }

    fn portsc(&self, port: usize) -> u16 {
        self.io + PORTSC + (port as u16 - 1) * 2
    }

    fn status(&self, port: usize) -> u16 {
        unsafe { inw(self.portsc(port)) }
    }

    fn reset_port(&self, port: usize) -> Option<()> {
        let reg = self.portsc(port);
        if !self.connected(port) {
            return None;
        }
        unsafe {
            outw(reg, PORT_RESET);
            timer::sleep(50);
            outw(reg, 0);
            timer::delay_us(10);
            for _ in 0..10 {
                outw(reg, ENABLED | CONNECT_CHANGE | ENABLE_CHANGE);
                timer::sleep(10);
                let value = inw(reg);
                if value & CONNECTED == 0 {
                    return None;
                }
                if value & (ENABLED | CONNECT_CHANGE | ENABLE_CHANGE) == ENABLED {
                    return Some(());
                }
            }
        }
        None
    }

    fn write_td(&self, td: usize, next: u32, device: &Device, pid: u32, endpoint: u8, toggle: u32, addr: usize, bytes: usize, flags: u32) {
        let speed = if device.low_speed { TD_LOW_SPEED } else { 0 };
        let length = (bytes as u32).wrapping_sub(1) & 0x7FF;
        write32(td, next);
        write32(td + 8, pid | device.address << 8 | (endpoint as u32 & 0xF) << 15 | toggle << 19 | length << 21);
        write32(td + 12, addr as u32);
        write32(td + 4, ACTIVE | ERROR_LIMIT | speed | flags);
    }

    fn td(&self, index: usize) -> usize {
        self.tds + index * TD_SIZE
    }

    fn td_status(&self, index: usize) -> u32 {
        read32(self.td(index) + 4)
    }

    // TD を先頭から count 個進めて、終わった数を返す。短く届いたら、そこで終わる
    fn run(&mut self, count: usize) -> Option<usize> {
        let element = self.page + CONTROL_QH + 4;
        fence(Ordering::SeqCst);
        write32(element, self.td(0) as u32);

        let mut finished = 0;
        let mut failure = None;
        let mut short = false;
        let mut end = timer::ticks() + usb::TIMEOUT;
        while finished < count && !short {
            let status = self.td_status(finished);
            if status & ACTIVE != 0 {
                if timer::ticks() > end {
                    failure = Some(b"USB timeout".as_slice());
                    break;
                }
                self.poll_inputs(); // 待っている間は、タイマー割り込みからは受け取れない
                core::hint::spin_loop();
                continue;
            }
            if status & STALLED != 0 {
                failure = Some(if status & NO_RESPONSE != 0 { b"USB no response" } else { b"USB stall" });
                break;
            }
            let expected = ((read32(self.td(finished) + 8) >> 21) + 1) & 0x7FF;
            short = status & SHORT_DETECT != 0 && actual_length(status) < expected as usize;
            finished += 1;
            end = timer::ticks() + usb::TIMEOUT;
        }

        // 最後の TD まで進んだら、コントローラが QH を空にする。途中で止まったら、こちらで空にする
        let emptied = failure.is_none() && !short && wait_until(|| read32(element) & TERMINATE != 0).is_some();
        if !emptied {
            write32(element, TERMINATE);
            timer::sleep(2); // コントローラが今のフレームを終えて、TD を読まなくなるまで待つ
        }
        fence(Ordering::SeqCst);
        if let Some(reason) = failure {
            usb::fail(reason);
            return None;
        }
        Some(finished)
    }

    // マウス・キーボードのレポートを1つ待ち始める
    fn arm(&self, index: usize, input: usize) {
        let Some(attached) = &self.inputs[index] else { return };
        let Some(info) = attached.inputs[input] else { return };
        let td = self.page + input_td(index, input);
        let buffer = hid::report_buffer(attached.device.buffer, input);
        self.write_td(td, TERMINATE, &attached.device, PID_IN, info.endpoint.address, self.toggles[index][input], buffer, info.report_size(), 0);
        fence(Ordering::SeqCst);
        write32(self.page + input_qh(index, input) + 4, td as u32);
    }
}

impl Host for Uhci {
    type Device = Device;

    const MAX_TRANSFER: usize = TDS * BULK_PACKET; // 64KB

    fn ports(&self) -> usize {
        PORTS
    }

    fn connected(&self, port: usize) -> bool {
        let value = self.status(port);
        value != 0xFFFF && value & CONNECTED != 0
    }

    fn buffer(device: &Device) -> usize {
        device.buffer
    }

    fn open_port(&mut self, port: usize) -> Option<Device> {
        self.reset_port(port)?;
        usb::progress(2);
        let low_speed = self.status(port) & LOW_SPEED != 0;
        let mut device = Device { buffer: memory::alloc()?, port, address: 0, low_speed, max_packet: 8, bulk: [Bulk::default(); 2] };
        let ready = (|| {
            self.control(&mut device, 0x00, SET_ADDRESS, port as u16, 0, 0)?;
            timer::sleep(10);
            device.address = port as u32;
            // エンドポイント0で一度に送れる量（8〜64バイト）は、機器に聞く
            self.control(&mut device, 0x80, GET_DESCRIPTOR, 0x0100, 0, 8)?;
            device.max_packet = unsafe { core::ptr::read_volatile((device.buffer + 7) as *const u8) } as usize;
            matches!(device.max_packet, 8 | 16 | 32 | 64).then_some(())
        })();
        if ready.is_none() {
            self.close(device);
            return None;
        }
        Some(device)
    }

    fn close(&mut self, device: Device) {
        unsafe { outw(self.portsc(device.port), 0) }; // ポートを止める
        memory::free(device.buffer);
    }

    fn control(&mut self, device: &mut Device, request_type: u8, request: u8, value: u16, index: u16, length: u16) -> Option<()> {
        let length = length as usize;
        let packets = length.div_ceil(device.max_packet);
        if packets + 1 > TDS {
            return None;
        }
        let device_to_host = request_type & 0x80 != 0;
        let setup = self.page + SETUP_OFFSET;
        write32(setup, request_type as u32 | (request as u32) << 8 | (value as u32) << 16);
        write32(setup + 4, index as u32 | (length as u32) << 16);

        // TD はコントローラが書き換えるので、やり直すたびに書く
        let start = timer::ticks();
        let mut sent = false;
        for _ in 0..if device_to_host { usb::CONTROL_TRIES } else { 1 } {
            let next = |i: usize| if i < packets { self.td(i + 1) as u32 | DEPTH_FIRST } else { TERMINATE };
            self.write_td(self.td(0), next(0), device, PID_SETUP, 0, 0, setup, 8, 0);
            for i in 0..packets {
                let offset = i * device.max_packet;
                let bytes = (length - offset).min(device.max_packet);
                let (pid, flags) = if device_to_host { (PID_IN, SHORT_DETECT) } else { (PID_OUT, 0) };
                self.write_td(self.td(i + 1), next(i + 1), device, pid, 0, (i as u32 + 1) & 1, device.buffer + offset, bytes, flags);
            }
            sent = self.run(packets + 1).is_some();
            if sent || timer::ticks() - start >= usb::TIMEOUT {
                break;
            }
        }
        if !sent {
            usb::log_refused(device.address as usize, request_type, request, value, length as u16);
            return None;
        }

        // 最後は、データと逆向きで「終わり」を伝える
        let pid = if length == 0 || !device_to_host { PID_IN } else { PID_OUT };
        self.write_td(self.td(0), TERMINATE, device, pid, 0, 1, 0, 0, 0);
        let finished = self.run(1);
        if finished.is_none() {
            usb::log_refused(device.address as usize, request_type, request, value, length as u16);
        }
        // 読むときは、「終わり」だけ断られてもデータは届いている
        if device_to_host { Some(()) } else { finished.map(|_| ()) }
    }

    fn configure(&mut self, device: &mut Device, configuration: u8, endpoints: &[Endpoint]) -> Option<()> {
        for endpoint in endpoints.iter().filter(|e| e.attributes & 0b10 != 0) {
            let max_packet = (endpoint.max_packet as usize).min(BULK_PACKET);
            device.bulk[(endpoint.address >> 7) as usize] = Bulk { max_packet, toggle: 0 };
        }
        self.control(device, 0x00, SET_CONFIGURATION, configuration as u16, 0, 0)
    }

    fn transfer(&mut self, device: &mut Device, endpoint: u8, addr: usize, length: usize) -> Option<usize> {
        let direction = (endpoint >> 7) as usize;
        let (pid, flags) = if direction == 1 { (PID_IN, SHORT_DETECT) } else { (PID_OUT, 0) };
        let Bulk { max_packet, mut toggle } = device.bulk[direction];
        if max_packet == 0 {
            return None;
        }
        let mut moved = 0;
        while moved < length {
            let start = moved;
            let count = (length - start).div_ceil(max_packet).min(TDS);
            for i in 0..count {
                let offset = start + i * max_packet;
                let next = if i + 1 < count { self.td(i + 1) as u32 | DEPTH_FIRST } else { TERMINATE };
                self.write_td(self.td(i), next, device, pid, endpoint, (toggle + i as u32) & 1, addr + offset, (length - offset).min(max_packet), flags);
            }
            let finished = self.run(count)?;
            toggle = (toggle + finished as u32) & 1;
            device.bulk[direction].toggle = toggle;
            moved += (0..finished).map(|i| actual_length(self.td_status(i))).sum::<usize>();
            if moved < (start + count * max_packet).min(length) {
                break; // 短く届いた
            }
        }
        Some(moved)
    }

    fn attach_input(&mut self, port: usize, device: Device, inputs: Inputs) {
        self.toggles[port - 1] = [device.bulk[1].toggle; MAX_INPUTS]; // transfer で使っていたなら、続きから
        self.inputs[port - 1] = Some(Attached::new(port, device, inputs));
        for input in 0..MAX_INPUTS {
            self.arm(port - 1, input);
        }
        self.schedule();
    }

    fn has_input(&self, port: usize) -> bool {
        self.inputs[port - 1].is_some()
    }

    fn input_gone(&self) -> bool {
        self.inputs.iter().flatten().any(|m| m.finished() || !self.connected(m.port) || self.status(m.port) & CONNECT_CHANGE != 0)
    }

    fn drop_inputs(&mut self) {
        for index in 0..PORTS {
            let gone = self.inputs[index].as_ref().is_some_and(|m| m.finished() || !self.connected(m.port) || self.status(m.port) & CONNECT_CHANGE != 0);
            if !gone {
                continue;
            }
            for input in 0..MAX_INPUTS {
                write32(self.page + input_qh(index, input) + 4, TERMINATE);
            }
            timer::sleep(2); // コントローラが TD を読まなくなるまで待つ
            if let Some(attached) = self.inputs[index].take() {
                self.close(attached.detach());
            }
            self.schedule();
        }
    }

    fn poll_inputs(&mut self) {
        for (index, input) in (0..PORTS).flat_map(|index| (0..MAX_INPUTS).map(move |input| (index, input))) {
            let Some(attached) = self.inputs[index].as_mut().filter(|m| !m.dead) else { continue };
            let Some(info) = attached.inputs[input] else { continue };
            let status = read32(self.page + input_td(index, input) + 4);
            if status & ACTIVE != 0 {
                continue;
            }
            if status & STALLED != 0 {
                attached.dead = true;
                continue;
            }
            // コントローラは TD のあとに QH を書き換える。それより先に次の TD をつなぐと消される
            if read32(self.page + input_qh(index, input) + 4) & TERMINATE == 0 {
                continue;
            }
            fence(Ordering::SeqCst);
            attached.report(input, hid::report_buffer(attached.device.buffer, input), actual_length(status).min(info.report_size()));
            self.toggles[index][input] ^= 1;
            self.arm(index, input);
        }
    }
}
