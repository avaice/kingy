// USB のマウス・キーボードと Bluetooth アダプターを探して、レポートを受け取る
//
// 起動した USB メモリと同じコントローラのものは disk が、それ以外は HOSTS が持つ（SATA から起動したら、すべて disk が持つ）
// 探すのは時間がかかるので専用のタスクでし、レポートはタイマー割り込みで受け取る
use crate::{bluetooth, disk, ehci, hid, lock, memory, pci, process, timer, uhci::{self, Uhci}, usb::Host, usb_keyboard, xhci::{self, Xhci}};
use core::sync::atomic::{AtomicBool, Ordering};

const CHECK_INTERVAL: u64 = 100;
const SETTLE: u64 = 300; // つないでから、機器が落ち着くまでの時間（ミリ秒）

struct Ports<H: Host> {
    host: H,
    others: u64, // 使っていないポート（抜かれるまで試さない）
}

impl<H: Host> Ports<H> {
    fn changed(&self) -> bool {
        self.host.input_gone()
            || self.host.hub_changed()
            || self.others & bluetooth::retry() != 0
            || (1..=self.host.ports()).any(|port| {
                let known = self.host.has_input(port) || self.others & 1 << (port % 64) != 0;
                self.host.connected(port) != known
            })
    }

    fn scan(&mut self) {
        self.others &= !(self.host.refresh_hubs() | bluetooth::retry());
        self.host.drop_inputs();
        for port in 1..=self.host.ports() {
            let bit = 1u64 << (port % 64);
            if !self.host.connected(port) {
                self.others &= !bit;
                continue;
            }
            if self.host.has_input(port) || self.others & bit != 0 {
                continue;
            }
            if let Some(device) = self.host.open_port(port).and_then(|device| hid::attach(&mut self.host, port, device)) {
                self.host.close(device);
            }
            if !self.host.has_input(port) {
                self.others |= bit;
            }
        }
    }
}

enum Controller {
    Xhci(Ports<Xhci>),
    Uhci(Ports<Uhci>),
}

static mut HOSTS: Option<&'static mut [Option<Controller>; 16]> = None;
static SCANNING: AtomicBool = AtomicBool::new(false); // HOSTS をタスクが使っている
static mut READY: bool = false;   // HOSTS を用意した
static mut WORKING: bool = false; // 探すタスクが動いている
static mut NEXT_CHECK: u64 = 0;
static mut CHANGED_AT: Option<u64> = None;

fn hosts() -> impl Iterator<Item = &'static mut Controller> {
    unsafe { (*(&raw mut HOSTS)).as_mut() }.into_iter().flat_map(|hosts| hosts.iter_mut()).flatten()
}

fn add(controller: Controller) {
    if let Some(slot) = unsafe { (*(&raw mut HOSTS)).as_mut() }.and_then(|hosts| hosts.iter_mut().find(|slot| slot.is_none())) {
        *slot = Some(controller);
    }
}

fn changed() -> bool {
    disk::ports_changed() || hosts().any(|host| match host {
        Controller::Xhci(ports) => ports.changed(),
        Controller::Uhci(ports) => ports.changed(),
    })
}

// ホームのタスクから呼ぶ。つなぎ方が変わっていたら、探すタスクを動かす
pub fn poll() {
    let now = timer::ticks();
    unsafe {
        if WORKING || now < NEXT_CHECK {
            return;
        }
        NEXT_CHECK = now + CHECK_INTERVAL;
        if READY {
            if !changed() {
                CHANGED_AT = None;
                return;
            }
            if now - *(*(&raw mut CHANGED_AT)).get_or_insert(now) < SETTLE {
                return;
            }
            CHANGED_AT = None;
        }
        WORKING = process::spawn_worker(work);
    }
}

// タイマー割り込みが HOSTS を触っている途中に始めないよう、ロックを取って印を付ける
fn start_scanning() {
    lock::with(|| SCANNING.store(true, Ordering::SeqCst));
}

// 割り込みを止めた状態で始まり、止めた状態で終わる
extern "C" fn work() {
    lock::leave();
    if !unsafe { READY } {
        start_scanning();
        open_controllers();
        SCANNING.store(false, Ordering::SeqCst);
    }
    lock::enter();
    disk::locked(|| {
        if disk::ports_changed() {
            disk::scan();
        }
    });
    lock::leave();
    start_scanning();
    for host in hosts() {
        match host {
            Controller::Xhci(ports) => ports.scan(),
            Controller::Uhci(ports) => ports.scan(),
        }
    }
    lock::enter();
    SCANNING.store(false, Ordering::SeqCst);
    unsafe { (READY, WORKING) = (true, false) };
}

fn open_controllers() {
    if disk::open_usb() {
        return;
    }
    unsafe { HOSTS = memory::alloc_table() };
    let boot = disk::controller_pci();
    pci::find(ehci::PCI_CLASS, |pci| {
        if Some(pci) != boot {
            ehci::release(pci);
        }
        None::<()>
    });
    pci::find(xhci::PCI_CLASS, |pci| {
        if Some(pci) != boot {
            if let Some(host) = Xhci::open(pci) {
                add(Controller::Xhci(Ports { host, others: 0 }));
            }
        }
        None::<()>
    });
    pci::find(uhci::PCI_CLASS, |pci| {
        if Some(pci) != boot {
            if let Some(host) = Uhci::open(pci) {
                add(Controller::Uhci(Ports { host, others: 0 }));
            }
        }
        None::<()>
    });
}

// タイマー割り込みから呼ばれる
pub fn tick() {
    disk::poll_inputs();
    let scanning = SCANNING.load(Ordering::SeqCst);
    if !scanning {
        for host in hosts() {
            match host {
                Controller::Xhci(ports) => ports.host.poll_inputs(),
                Controller::Uhci(ports) => ports.host.poll_inputs(),
            }
        }
    }
    // レポートを受け取れない間は、離したことも分からないので、キーを繰り返さない
    usb_keyboard::tick(!scanning && !disk::busy());
}
