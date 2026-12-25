// USB のトラックパッド。はじめはふつうのマウスとして動くので、指ごとの位置が届く形式に切り替えて、touchpad に渡す。
// 切り替え方・待つ時間・データの読み方はドライバ（driver の UsbTouchpad）が決める。切り替えられなければ、マウスのまま使う
use crate::{hid::MAX_DRIVERS, io::without_interrupts, log::{self, Part}, timer, touchpad, usb::{Endpoint, Host}};
use driver::abi::{Control, UsbTouchpadOps};

const STRAY: usize = 5;  // マウスの形式のレポートがこれだけ続いたら、つなぎ直す
const GRACE: u64 = 300;  // つないですぐに届いた分は数えない（ms）
const QUIET: u64 = 1000; // 指の位置がこれだけ届かずにマウスの形式が続いたら、つなぎ直す（ms）

struct Pad {
    source: usize, // mouse::connect の番号
    ops: &'static UsbTouchpadOps,
    started: u64,
    stray: usize,
    working: bool, // 指の位置が届いた
    heard: u64,    // 最後に届いた時刻
}

static mut DRIVERS: [Option<&'static UsbTouchpadOps>; MAX_DRIVERS] = [None; MAX_DRIVERS];
static mut PAD: Option<Pad> = None; // 使うのは1つだけ。2つ目からはマウスとして使う
static mut FAILED: Option<(&'static UsbTouchpadOps, usize)> = None; // 続けて切り替わらなかったドライバと、その回数

pub fn register(ops: &'static UsbTouchpadOps) {
    match unsafe { (*(&raw mut DRIVERS)).iter_mut().find(|slot| slot.is_none()) } {
        Some(slot) => *slot = Some(ops),
        None => log::text(b"touchpad: too many drivers"),
    }
}

fn tries(ops: &UsbTouchpadOps) -> usize {
    unsafe { FAILED }.filter(|(failed, _)| core::ptr::eq(*failed, ops)).map_or(0, |(_, count)| count)
}

// 割り込みを止めた状態で呼ぶ
fn pad() -> Option<&'static mut Pad> {
    unsafe { (*(&raw mut PAD)).as_mut() }
}

// この機器を切り替えられるドライバ。もう試さないときは None
pub fn driver(vendor: u16, product: u16) -> Option<&'static UsbTouchpadOps> {
    if without_interrupts(|| pad().is_some()) {
        return None;
    }
    unsafe { DRIVERS }.into_iter().flatten().find(|ops| ops.supports(vendor, product)).filter(|ops| ops.wait(tries(ops)).is_some())
}

// 指の位置が届く形式にする。だめなら None（マウスのまま）
pub fn switch<H: Host>(host: &mut H, device: &mut H::Device, ops: &UsbTouchpadOps, endpoint: &Endpoint) -> Option<()> {
    struct Target<'a, H: Host>(&'a mut H, &'a mut H::Device);
    unsafe extern "C" fn request<H: Host>(target: *mut (), request_type: u8, request: u8, value: u16, index: u16, length: u16) -> bool {
        let Target(host, device) = unsafe { &mut *(target as *mut Target<H>) };
        host.control(device, request_type, request, value, index, length).is_some()
    }
    let tries = tries(ops);
    timer::sleep(ops.wait(tries)?);
    let buffer = H::buffer(device) as *mut u8;
    let mut target = Target(host, device);
    let done = ops.switch(&mut unsafe { Control::new(&raw mut target as *mut (), buffer, request::<H>) });
    log::line(&[
        Part::Text(b"touchpad: switch try "), Part::Number(tries as u64), Part::Text(if done { b" ok" } else { b" refused" }),
        Part::Text(b" packet "), Part::Number(endpoint.max_packet as u64), Part::Text(b" interval "), Part::Number(endpoint.interval as u64),
    ]);
    done.then_some(())
}

pub fn start(source: usize, ops: &'static UsbTouchpadOps) {
    without_interrupts(|| unsafe {
        if pad().is_some() {
            return; // マウスの口の分
        }
        PAD = Some(Pad { source, ops, started: timer::ticks(), stray: 0, working: false, heard: 0 });
        touchpad::start(source, ops.pad().1);
    });
}

pub fn stop() {
    without_interrupts(|| unsafe {
        let Some(pad) = (*(&raw mut PAD)).take() else { return };
        touchpad::stop();
        if !pad.working {
            FAILED = Some((pad.ops, tries(pad.ops) + 1)); // 指の位置が届かないまま外れた
        }
    });
}

pub enum Received {
    Done,
    Mouse, // マウスの形式のレポートだった
    Retry, // 切り替わっていない。つなぎ直す
}

pub fn report(data: &[u8]) -> Received {
    without_interrupts(|| {
        let Some(pad) = pad() else { return Received::Mouse };
        let now = timer::ticks();
        let Some(frame) = pad.ops.fingers(data) else {
            // 指の位置が届いている間は、マウスの形式の分は使わない
            let other = if pad.working { Received::Done } else { Received::Mouse };
            let since = if pad.working { pad.heard + QUIET } else { pad.started + GRACE };
            // 切り替えの返事などと、動きもボタンもないレポート（切り替わったあとも、マウスの口に届き続ける）は数えない
            if data.len() <= 2 || now < since || data.iter().all(|&byte| byte == 0) {
                return other;
            }
            pad.stray += 1;
            if pad.stray == 1 && !pad.working {
                touchpad::stop(); // マウスとして使っている間は、トラックパッドの設定を出さない
            }
            if pad.stray < STRAY {
                return other;
            }
            if pad.stray == STRAY {
                log::line(&[Part::Text(b"touchpad: still a mouse, report length "), Part::Number(data.len() as u64)]);
            }
            return Received::Retry;
        };
        if !pad.working {
            pad.working = true;
            unsafe { FAILED = None };
            if pad.stray > 0 {
                touchpad::start(pad.source, pad.ops.pad().1);
            }
            log::line(&[Part::Text(b"touchpad: ready, report length "), Part::Number(data.len() as u64)]);
        }
        (pad.heard, pad.stray) = (now, 0);
        touchpad::frame(&frame);
        Received::Done
    })
}
