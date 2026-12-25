// EHCI: USB 2.0 のホストコントローラ
//
// やりとりは、メモリ上の「QH」と「qTD」で行う
//   QH  : エンドポイント（機器の口）ごとに1つ。「この口の仕事の列」の先頭
//   qTD : 1回分の仕事（最大 16KB の送受信）。QH にぶら下げて、数珠つなぎにする
// 転送する QH を async list につなぎ、転送が終わったらリストを止めてから書き換える。
//
// 高速（480Mbps）の機器だけ扱う。低速・フルスピードの機器は、一緒に載っている UHCI / OHCI に渡す
use crate::{hid::Inputs, log, memory, paging, pci::Pci, timer, usb::{self, read32, wait_until, write32, Endpoint, Host, SET_ADDRESS, SET_CONFIGURATION}};
use core::sync::atomic::{fence, Ordering};

pub const PCI_CLASS: u32 = 0x0C0320; // シリアルバス・USB・EHCI

// オペレーショナルレジスタ
const USBCMD: usize = 0x00;
const USBSTS: usize = 0x04;
const USBINTR: usize = 0x08;
const CTRLDSSEGMENT: usize = 0x10;
const ASYNCLISTADDR: usize = 0x18; // QH の輪っかの場所
const CONFIGFLAG: usize = 0x40;
const PORTSC: usize = 0x44; // ポートの状態（ポート1つにつき 4 バイト）

const RUN: u32 = 1 << 0;
const RESET: u32 = 1 << 1;
const ASYNC_ENABLE: u32 = 1 << 5;
const HALTED: u32 = 1 << 12;
const ASYNC_RUNNING: u32 = 1 << 15;

// PORTSC
const CONNECTED: u32 = 1 << 0;
const ENABLED: u32 = 1 << 2;
const PORT_RESET: u32 = 1 << 8;
const PORT_POWER: u32 = 1 << 12;
const PORT_OWNER: u32 = 1 << 13;   // 1 = 一緒に載っている UHCI / OHCI の持ち物
const PORT_CHANGES: u32 = 0b10_1010; // 1を書くと消える「変化あり」の印

const LOW_SPEED_LINE: u32 = 0b01; // PORTSC の bit11:10。低速の機器がつながっているときの線の状態

// ポインタの下位ビット
const TERMINATE: u32 = 1; // 「ここでおしまい」
const QH_TYPE: u32 = 1 << 1; // 「指す先は QH」

// QH
const HEAD_OF_LIST: u32 = 1 << 15; // 輪っかの先頭の目印
const HIGH_SPEED: u32 = 2;         // QH の速度（EPS）

// qTD の token
const ACTIVE: u32 = 1 << 7;
const HALT: u32 = 1 << 6;        // 止まった（エラーか STALL）
const BUFFER_ERROR: u32 = 1 << 5;
const BABBLE: u32 = 1 << 4;      // 機器が多く送りすぎた
const XACT_ERROR: u32 = 1 << 3;  // 返事がない・壊れていた
const DATA_TOGGLE: u32 = 1 << 31;
const PING: u32 = 1; // 高速 OUT エンドポイントのフロー制御
const IOC: u32 = 1 << 15;       // 終わったら知らせる
const ERROR_LIMIT: u32 = 3 << 10; // エラー時に3回までやり直す
const XACT_RETRIES: usize = 32;   // それでも返事がなかったとき、続きからやり直す回数
const PID_OUT: u32 = 0;
const PID_IN: u32 = 1;
const PID_SETUP: u32 = 2;

const QTD_SIZE: usize = 64;
const QTD_BYTES: usize = 16384; // qTD 1つで運ぶ量（5ページ分のうち4ページ + 端数に必ず収まる）
const POOL_PAGES: usize = 2;
const QTDS: usize = POOL_PAGES * memory::PAGE_SIZE / QTD_SIZE; // 1回の仕事に使える qTD の数（128）

const QH_SIZE: usize = 64;
const SETUP_OFFSET: usize = 256; // Device.page の中で、SETUP パケットを置く場所

// Device.page の QH の場所
const QH_ADDRESS0: usize = 0; // アドレスを振る前の制御用
const QH_CONTROL: usize = 1;  // 制御用
const QH_BULK_IN: usize = 2;
const QH_BULK_OUT: usize = 3;

// USB 機器1台
pub struct Device {
    page: usize,       // QH 4つ（QH_ で始まる番号）と SETUP パケットを置く1ページ
    pub buffer: usize, // やりとりに使う1ページ
    address: u8,
    control: usize,    // 今使っている制御用の QH
}

impl Device {
    fn new() -> Option<Device> {
        let page = memory::alloc()?;
        let Some(buffer) = memory::alloc() else {
            memory::free(page);
            return None;
        };
        Some(Device { page, buffer, address: 0, control: 0 })
    }

    fn qh(&self, slot: usize) -> usize {
        self.page + slot * QH_SIZE
    }
}

pub struct Ehci {
    pci: Pci,
    op: usize,
    ports: usize,
    hcsparams: u32,
    hccparams: u32,
    head: usize, // 輪っかの先頭の QH（何もしない、目印だけの QH）
    pool: usize, // qTD を置く場所。仕事は1つずつ進めるので、毎回先頭から使い回す
    failed: bool,
}

impl Ehci {
    pub fn open(pci: Pci) -> Option<Ehci> {
        let base = paging::map_mmio(pci.bar0(), 0x1000)?;
        pci.enable();

        let cap_length = (read32(base) & 0xFF) as usize;
        let hcsparams = read32(base + 0x04);
        let hccparams = read32(base + 0x08);
        let head = memory::alloc()?;
        let pool = memory::alloc_contiguous(POOL_PAGES)?;
        let mut ehci = Ehci { pci, op: base + cap_length, ports: (hcsparams & 0xF) as usize, hcsparams, hccparams, head, pool, failed: true };
        ehci.start()?;
        Some(ehci)
    }

    // リセットしてから動かす
    fn start(&mut self) -> Option<()> {
        let op = self.op;
        self.failed = true;
        self.pci.enable();
        take_from_bios(self.pci, self.hccparams);

        // 止めてからリセットする
        write32(op + USBCMD, read32(op + USBCMD) & !RUN);
        wait_until(|| read32(op + USBSTS) & HALTED != 0)?;
        write32(op + USBCMD, RESET);
        wait_until(|| read32(op + USBCMD) & RESET == 0)?;

        if self.hccparams & 1 != 0 {
            write32(op + CTRLDSSEGMENT, 0); // 64bit の番地に対応しているので、上位32bitは0に決める
        }
        write32(op + USBINTR, 0); // 割り込みは使わない

        // 輪っかは、先頭の QH 1つだけの状態で始める
        let head = self.head;
        write32(head, head as u32 | QH_TYPE);
        write32(head + 0x04, HEAD_OF_LIST | HIGH_SPEED << 12);
        write32(head + 0x08, 1 << 30);
        write32(head + 0x10, TERMINATE);
        write32(head + 0x14, TERMINATE);
        write32(head + 0x18, HALT); // 仕事はない

        write32(op + USBCMD, read32(op + USBCMD) | RUN);
        wait_until(|| read32(op + USBSTS) & HALTED == 0)?;
        write32(op + CONFIGFLAG, 1); // すべてのポートを EHCI の持ち物にする

        for port in 1..=self.ports {
            let reg = self.portsc(port);
            write32(reg, (read32(reg) & !PORT_CHANGES) | PORT_POWER);
        }
        timer::sleep(300); // つながっている機器に気づくまで待つ
        self.failed = false;
        Some(())
    }

    fn portsc(&self, port: usize) -> usize {
        self.op + PORTSC + (port - 1) * 4
    }

    // ポートをリセットして、高速の機器だけ使えるようにする
    fn reset_port(&mut self, port: usize) -> Option<()> {
        let reg = self.portsc(port);
        let value = read32(reg);
        if value & CONNECTED == 0 || value & PORT_OWNER != 0 {
            return None;
        }
        if (value >> 10) & 0b11 == LOW_SPEED_LINE {
            write32(reg, (value & !PORT_CHANGES) | PORT_OWNER); // 低速の機器は UHCI / OHCI に渡す
            return None;
        }
        write32(reg, (value & !(PORT_CHANGES | ENABLED)) | PORT_RESET);
        timer::sleep(50);
        write32(reg, read32(reg) & !(PORT_CHANGES | PORT_RESET));
        wait_until(|| read32(reg) & PORT_RESET == 0)?;
        timer::sleep(10);

        let value = read32(reg);
        if value & ENABLED == 0 {
            write32(reg, (value & !PORT_CHANGES) | PORT_OWNER); // フルスピードの機器は、リセットしても有効にならない。UHCI / OHCI に渡す
            return None;
        }
        write32(reg, value); // 「変化あり」の印を消す
        Some(())
    }

    // pool の index 番目に qTD を書く。last でなければ、次の qTD につなぐ
    //   alt: 短く届いたときに進む先（TERMINATE なら、そこで止まる）
    fn write_qtd(&self, index: usize, pid: u32, addr: usize, bytes: usize, toggle: u32, last: bool, alt: u32) {
        let qtd = self.pool + index * QTD_SIZE;
        write32(qtd, if last { TERMINATE } else { (qtd + QTD_SIZE) as u32 });
        write32(qtd + 0x04, alt);
        write32(qtd + 0x08, ACTIVE | pid << 8 | ERROR_LIMIT | if last { IOC } else { 0 } | (bytes as u32) << 16 | toggle << 31);
        write32(qtd + 0x0C, addr as u32); // 先頭のページは、ページの中の位置もここに入れる
        for i in 1..5 {
            write32(qtd + 0x0C + i * 4, ((addr & !0xFFF) + i * memory::PAGE_SIZE) as u32);
        }
        for i in 0..5 {
            write32(qtd + 0x20 + i * 4, 0); // 番地の上位32bit
        }
    }

    fn qtd(&self, index: usize) -> usize {
        self.pool + index * QTD_SIZE
    }

    // SETUP パケットを送って、終わりまで進める
    fn control_once(&mut self, device: &Device, setup: usize, device_to_host: bool, length: u16) -> Option<()> {
        // SETUP → (データ) → STATUS。データが短く届いたら、そのまま STATUS に進む
        let status = if length > 0 { 2 } else { 1 };
        self.write_qtd(0, PID_SETUP, setup, 8, 0, false, TERMINATE);
        if length > 0 {
            let pid = if device_to_host { PID_IN } else { PID_OUT };
            self.write_qtd(1, pid, device.buffer, length as usize, 1, false, self.qtd(status) as u32);
        }
        // 最後は、データと逆向きで「終わり」を伝える
        let status_pid = if length == 0 || !device_to_host { PID_IN } else { PID_OUT };
        self.write_qtd(status, status_pid, 0, 0, 1, true, TERMINATE);
        self.run(device.control, status + 1)
    }

    // pool の先頭から count 個の qTD を、qh の仕事として渡して、終わるまで待つ
    fn run(&mut self, qh: usize, count: usize) -> Option<()> {
        if self.failed {
            return None;
        }
        let last = self.qtd(count - 1);
        write32(qh, self.head as u32 | QH_TYPE);
        write32(self.head, qh as u32 | QH_TYPE);
        write32(qh + 0x0C, 0);
        write32(qh + 0x18, read32(qh + 0x18) & (DATA_TOGGLE | PING));
        write32(qh + 0x14, TERMINATE);
        write32(qh + 0x10, self.qtd(0) as u32);
        write32(self.op + ASYNCLISTADDR, self.head as u32);
        let mut retried = 0;
        loop {
            fence(Ordering::SeqCst);
            if !self.process(|| read32(last + 0x08) & ACTIVE == 0 || read32(qh + 0x18) & HALT != 0)? {
                usb::fail(b"USB timeout");
                return None;
            }
            // 止まった qTD がなければ成功。XactErr などの印は、コントローラが送り直して成功したときも残る
            let Some(halted) = (0..count).map(|i| self.qtd(i)).find(|&qtd| read32(qtd + 0x08) & HALT != 0) else {
                if read32(qh + 0x18) & HALT == 0 && (0..count).all(|i| read32(self.qtd(i) + 0x08) & ACTIVE == 0) {
                    if (0..count).any(|i| read32(self.qtd(i) + 0x08) & XACT_ERROR != 0) {
                        recovered();
                    }
                    return Some(());
                }
                usb::fail(b"USB short");
                return None;
            };
            let token = read32(halted + 0x08);
            // 返事がなかっただけなら、止まったところから続きをやり直す（Linux と同じく 32 回まで）
            //   QH の中には、止まった qTD の途中までの状態が残っている
            if token & XACT_ERROR == 0 || token & (BABBLE | BUFFER_ERROR) != 0 || retried == XACT_RETRIES {
                log::line(&[
                    log::Part::Text(b"usb: halted token "), log::Part::Hex(token as u64),
                    log::Part::Text(b" overlay "), log::Part::Hex(read32(qh + 0x18) as u64),
                    log::Part::Text(b" retried "), log::Part::Number(retried as u64),
                ]);
                usb::fail(if token & XACT_ERROR != 0 {
                    b"USB no response"
                } else if token & BABBLE != 0 {
                    b"USB babble"
                } else if token & BUFFER_ERROR != 0 {
                    b"USB buffer error"
                } else {
                    b"USB stall"
                });
                return None;
            }
            retried += 1;
            let token = (token & !(HALT | XACT_ERROR | ERROR_LIMIT)) | ACTIVE | ERROR_LIMIT;
            write32(halted + 0x08, token);
            write32(qh + 0x18, token);
        }
    }

    // async list を動かして、done() になるか時間切れまで待ってから止める。止まらなければ None
    fn process(&mut self, done: impl Fn() -> bool) -> Option<bool> {
        let cmd = self.op + USBCMD;
        let sts = self.op + USBSTS;
        write32(cmd, read32(cmd) | ASYNC_ENABLE);
        let started = wait_until(|| read32(sts) & ASYNC_RUNNING != 0).is_some();
        let finished = started && wait_until(done).is_some();

        write32(cmd, read32(cmd) & !ASYNC_ENABLE);
        if !started || wait_until(|| read32(sts) & ASYNC_RUNNING == 0).is_none() {
            // リストが止まらなければコントローラを停止し、バッファへの DMA を防ぐ。
            write32(cmd, read32(cmd) & !RUN);
            if wait_until(|| read32(sts) & HALTED != 0).is_none() {
                self.pci.disable_bus_master();
            }
            self.failed = true;
            usb::fail(b"USB controller stuck");
            return None;
        }
        fence(Ordering::SeqCst);
        Some(finished)
    }
}

// コントローラが送り直して成功した転送の数。1・2・4・8… 回目にログに出す
static mut RECOVERED: u64 = 0;

fn recovered() {
    let count = unsafe {
        RECOVERED += 1;
        RECOVERED
    };
    if count.is_power_of_two() {
        log::line(&[log::Part::Text(b"usb: recovered XactErr "), log::Part::Number(count)]);
    }
}

// QH を書く（まだ輪っかにはつながない）
fn write_qh(qh: usize, address: u8, endpoint: u8, max_packet: u16, control: bool) {
    let toggle_from_qtd = control as u32; // 制御用は qTD にトグルを書く。Bulk は QH が覚えている
    write32(qh, TERMINATE);
    write32(qh + 0x04, address as u32 | (endpoint as u32) << 8 | HIGH_SPEED << 12 | toggle_from_qtd << 14 | (max_packet as u32) << 16);
    write32(qh + 0x08, 1 << 30); // 1マイクロフレームに1回
    write32(qh + 0x0C, 0);
    write32(qh + 0x10, TERMINATE);
    write32(qh + 0x14, TERMINATE);
    write32(qh + 0x18, 0);
}

impl Host for Ehci {
    type Device = Device;

    const MAX_TRANSFER: usize = QTDS * QTD_BYTES; // 2MB
    const INPUTS: bool = false; // UHCI / OHCI に任せる

    fn ports(&self) -> usize {
        self.ports
    }

    fn connected(&self, port: usize) -> bool {
        read32(self.portsc(port)) & CONNECTED != 0 && read32(self.portsc(port)) & PORT_OWNER == 0
    }

    fn restart(&mut self) -> Option<()> {
        self.start()
    }

    fn buffer(device: &Device) -> usize {
        device.buffer
    }

    fn open_port(&mut self, port: usize) -> Option<Device> {
        if self.failed {
            return None;
        }
        self.reset_port(port)?;
        usb::progress(2);
        let mut device = Device::new()?;

        // リセット直後の機器はアドレス0にいる。番号を振って、その番号で話し直す
        write_qh(device.qh(QH_ADDRESS0), 0, 0, 64, true);
        device.control = device.qh(QH_ADDRESS0);
        let address = port as u8;
        if self.control(&mut device, 0x00, SET_ADDRESS, address as u16, 0, 0).is_none() {
            self.close(device);
            return None;
        }
        timer::sleep(10);

        // 動いている QH の番号を書き換えるのは危ないので、新しい QH に切り替える
        write_qh(device.qh(QH_CONTROL), address, 0, 64, true);
        device.address = address;
        device.control = device.qh(QH_CONTROL);
        Some(device)
    }

    fn close(&mut self, device: Device) {
        memory::free(device.page);
        memory::free(device.buffer);
    }

    fn control(&mut self, device: &mut Device, request_type: u8, request: u8, value: u16, index: u16, length: u16) -> Option<()> {
        let device_to_host = request_type & 0x80 != 0;
        let setup = device.page + SETUP_OFFSET;
        write32(setup, request_type as u32 | (request as u32) << 8 | (value as u32) << 16);
        write32(setup + 4, index as u32 | (length as u32) << 16);

        // 読むだけのリクエストは、断られても次の SETUP からやり直せる
        let start = timer::ticks();
        for _ in 0..usb::CONTROL_TRIES {
            if self.control_once(device, setup, device_to_host, length).is_some() {
                return Some(());
            }
            if !device_to_host || timer::ticks() - start >= usb::TIMEOUT {
                break;
            }
        }
        usb::log_refused(device.address as usize, request_type, request, value, length);
        None
    }

    fn configure(&mut self, device: &mut Device, configuration: u8, endpoints: &[Endpoint]) -> Option<()> {
        for &Endpoint { address: endpoint, attributes, max_packet, .. } in endpoints {
            if attributes & 0b11 != 2 {
                continue; // Bulk だけ扱う
            }
            let slot = if endpoint & 0x80 != 0 { QH_BULK_IN } else { QH_BULK_OUT };
            write_qh(device.qh(slot), device.address, endpoint & 0xF, max_packet, false);
        }
        self.control(device, 0x00, SET_CONFIGURATION, configuration as u16, 0, 0)
    }

    // addr から length バイトを、16KB ずつの qTD に分けて、数珠つなぎで渡す。終わりの qTD にだけ返事を頼む
    fn transfer(&mut self, device: &mut Device, endpoint: u8, addr: usize, length: usize) -> Option<usize> {
        if length > Self::MAX_TRANSFER {
            return None;
        }
        let (slot, pid) = if endpoint & 0x80 != 0 { (QH_BULK_IN, PID_IN) } else { (QH_BULK_OUT, PID_OUT) };
        let count = length.div_ceil(QTD_BYTES).max(1);
        for i in 0..count {
            let start = i * QTD_BYTES;
            let bytes = (length - start).min(QTD_BYTES);
            self.write_qtd(i, pid, addr + start, bytes, 0, i + 1 == count, TERMINATE);
        }
        self.run(device.qh(slot), count)?;
        let remaining: usize = (0..count).map(|i| (read32(self.qtd(i) + 0x08) >> 16 & 0x7FFF) as usize).sum(); // 届かなかった量
        Some(length - remaining)
    }

    // 高速の機器も、フルスピードで動く。高速のマウス（の受信機）かもしれないので、UHCI / OHCI に渡す
    fn reject(&mut self, port: usize) {
        if has_companion(self.hcsparams) && self.connected(port) {
            let reg = self.portsc(port);
            write32(reg, (read32(reg) & !PORT_CHANGES) | PORT_OWNER);
        }
    }

    fn attach_input(&mut self, _port: usize, device: Device, _inputs: Inputs) {
        self.close(device);
    }
}

// 低速・フルスピードの機器を受け持つ UHCI / OHCI が一緒に載っている
fn has_companion(hcsparams: u32) -> bool {
    hcsparams >> 12 & 0xF != 0
}

// 使わない EHCI を止めて、すべてのポートを UHCI / OHCI に渡す
pub fn release(pci: Pci) -> Option<()> {
    let base = paging::map_mmio(pci.bar0(), 0x1000)?;
    pci.enable();
    if !has_companion(read32(base + 0x04)) {
        return None;
    }
    take_from_bios(pci, read32(base + 0x08));
    let op = base + (read32(base) & 0xFF) as usize;
    write32(op + USBCMD, read32(op + USBCMD) & !RUN);
    wait_until(|| read32(op + USBSTS) & HALTED != 0)?;
    write32(op + USBCMD, RESET); // CONFIGFLAG が 0 に戻る
    wait_until(|| read32(op + USBCMD) & RESET == 0)
}

// BIOS は USB メモリから起動するために EHCI を使っている。使うのをやめてもらう
//   拡張機能のリストは、レジスタ（MMIO）ではなく PCI の設定の中にある
fn take_from_bios(pci: Pci, hccparams: u32) {
    let mut offset = ((hccparams >> 8) & 0xFF) as u8;
    while offset >= 0x40 {
        let cap = pci.read(offset);
        if cap & 0xFF == 1 {
            // USB Legacy Support
            pci.write(offset, cap | 1 << 24); // OS が使います
            let _ = wait_until(|| pci.read(offset) & (1 << 16) == 0); // BIOS が手を離すのを待つ
            pci.write(offset + 4, 0); // BIOS への通知（SMI）を止める
            return;
        }
        offset = ((cap >> 8) & 0xFF) as u8;
    }
}
