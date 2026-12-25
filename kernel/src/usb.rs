// USB のホストコントローラ（xHCI / EHCI / UHCI）に共通のもの
use crate::{hid::Inputs, log, memory, timer};

pub const SET_ADDRESS: u8 = 5;
pub const GET_DESCRIPTOR: u8 = 6;
pub const SET_CONFIGURATION: u8 = 9;

pub const CONTROL_TRIES: usize = 3; // 機器から読む制御用のリクエストを、断られても試す回数
pub const TIMEOUT: u64 = 2000; // 返事を待つ時間（ミリ秒）

pub fn read32(addr: usize) -> u32 {
    unsafe { core::ptr::read_volatile(addr as *const u32) }
}
pub fn write32(addr: usize, value: u32) {
    unsafe { core::ptr::write_volatile(addr as *mut u32, value) }
}
pub fn read64(addr: usize) -> u64 {
    read32(addr) as u64 | (read32(addr + 4) as u64) << 32
}
pub fn write64(addr: usize, value: u64) {
    write32(addr, value as u32);
    write32(addr + 4, (value >> 32) as u32);
}

pub fn clear_page(addr: usize) {
    unsafe { core::ptr::write_bytes(addr as *mut u8, 0, memory::PAGE_SIZE) };
}

// f() が true になるまで待つ
pub fn wait_until(f: impl Fn() -> bool) -> Option<()> {
    let end = timer::ticks() + TIMEOUT;
    while !f() {
        if timer::ticks() > end {
            return None;
        }
        core::hint::spin_loop();
    }
    Some(())
}

// USB メモリが見つからなかったとき、どこまで進めたか（実機で原因を絞るため）
const STAGES: [&[u8]; 7] = [
    b"USB controller init failed",
    b"USB device not found",
    b"USB device not responding", // ポートのリセットまでは通った
    b"USB device is not storage", // 番号を振るところまで通った
    b"USB storage not ready",     // マスストレージとして設定できた
    b"Boot sector read failed",
    b"Boot disk ID mismatch",
];
static mut STAGE: usize = 0;

pub fn progress(stage: usize) {
    unsafe { STAGE = STAGE.max(stage) };
}

pub fn stage_message() -> &'static [u8] {
    STAGES[unsafe { STAGE }]
}

pub fn reset_progress() {
    unsafe { STAGE = 0 };
}

// 機器に断られたリクエストをログに出す
pub fn log_refused(address: usize, request_type: u8, request: u8, value: u16, length: u16) {
    log::line(&[
        log::Part::Text(b"usb: address "), log::Part::Number(address as u64),
        log::Part::Text(b" refused request "), log::Part::Hex(request_type as u64), log::Part::Text(b" "), log::Part::Hex(request as u64),
        log::Part::Text(b" value "), log::Part::Hex(value as u64),
        log::Part::Text(b" length "), log::Part::Number(length as u64),
    ]);
}

// 転送が失敗した理由と、そのときしていたこと（実機で原因を絞るため）
#[derive(Clone, Copy)]
pub struct Failure {
    pub reason: &'static [u8],
    pub phase: &'static [u8], // cbw・read・write・data・csw
    pub length: usize,
}

static mut FAILURE: Failure = Failure { reason: b"", phase: b"", length: 0 };

pub fn fail(reason: &'static [u8]) {
    unsafe { FAILURE.reason = reason };
}

pub fn at(phase: &'static [u8], length: usize) {
    unsafe { FAILURE = Failure { reason: b"", phase, length } };
}

pub fn take_failure() -> Failure {
    unsafe { core::mem::replace(&mut *(&raw mut FAILURE), Failure { reason: b"", phase: b"", length: 0 }) }
}

// エンドポイントの設定
#[derive(Clone, Copy)]
pub struct Endpoint {
    pub address: u8,     // 番号。0x80 が立っていたら、機器 → こちら
    pub attributes: u8,  // 種類（下位2bit。2 = Bulk, 3 = Interrupt）
    pub max_packet: u16, // 一度に送れる量
    pub interval: u8,    // 機器に聞く間隔（Interrupt だけ）
}

impl Endpoint {
    pub fn parse(desc: &[u8]) -> Option<Endpoint> {
        (desc.len() >= 7).then(|| Endpoint {
            address: desc[2],
            attributes: desc[3],
            max_packet: u16::from_le_bytes([desc[4], desc[5]]) & 0x7FF,
            interval: desc[6],
        })
    }
}

// 設定の一覧（コンフィギュレーションディスクリプタ）を読む。中身は、次に control を呼ぶまで使える
pub fn read_configuration<H: Host>(host: &mut H, device: &mut H::Device) -> Option<&'static [u8]> {
    host.control(device, 0x80, GET_DESCRIPTOR, 0x0200, 0, 9)?;
    let header = unsafe { core::slice::from_raw_parts(H::buffer(device) as *const u8, 9) };
    let total = (u16::from_le_bytes([header[2], header[3]]) as usize).clamp(9, memory::PAGE_SIZE);
    host.control(device, 0x80, GET_DESCRIPTOR, 0x0200, 0, total as u16)?;
    Some(unsafe { core::slice::from_raw_parts(H::buffer(device) as *const u8, total) })
}

// 設定の一覧を、ディスクリプタ1つずつに分ける
pub fn descriptors(mut rest: &[u8]) -> impl Iterator<Item = &[u8]> {
    core::iter::from_fn(move || {
        let length = *rest.first()? as usize;
        if length < 2 || length > rest.len() {
            return None;
        }
        let (desc, next) = rest.split_at(length);
        rest = next;
        Some(desc)
    })
}

// ホストコントローラが usb_storage と hid に見せる口
pub trait Host {
    type Device;

    const MAX_TRANSFER: usize; // 1回の transfer で送れる最大
    const INPUTS: bool = true; // マウス・キーボードを扱える
    const LONG_REPORTS: bool = false; // いくつものパケットに分かれたレポートを受け取れる

    fn ports(&self) -> usize;

    // ポートに機器がつながっているか
    fn connected(&self, port: usize) -> bool;

    // コントローラをリセットして動かし直す（つないである機器は、open_port からやり直す）
    fn restart(&mut self) -> Option<()> {
        Some(())
    }

    // ポートにつながっている機器に番号を振って、制御用の口（エンドポイント0）で話せるようにする
    fn open_port(&mut self, port: usize) -> Option<Self::Device>;

    fn close(&mut self, device: Self::Device);

    // やりとりに使う1ページ
    fn buffer(device: &Self::Device) -> usize;

    // エンドポイント0で、制御用のリクエストを送る。データは buffer に読み書きする
    fn control(&mut self, device: &mut Self::Device, request_type: u8, request: u8, value: u16, index: u16, length: u16) -> Option<()>;

    // エンドポイントを使えるようにして、機器の設定（コンフィギュレーション）を選ぶ
    fn configure(&mut self, device: &mut Self::Device, configuration: u8, endpoints: &[Endpoint]) -> Option<()>;

    // Bulk のエンドポイントで、addr から length バイトを送る（受け取る）。実際の量を返す
    fn transfer(&mut self, device: &mut Self::Device, endpoint: u8, addr: usize, length: usize) -> Option<usize>;

    // USB メモリでもマウス・キーボードでもない機器を手放す
    fn reject(&mut self, _port: usize) {}

    // configure したマウス・キーボードのレポートを受け取り始める
    fn attach_input(&mut self, port: usize, device: Self::Device, inputs: Inputs);

    fn has_input(&self, _port: usize) -> bool {
        false
    }

    // ハブの下のポートで、何かがつながったか抜かれた
    fn hub_changed(&self) -> bool {
        false
    }

    // 抜かれたハブを外し、ハブの下のポートの状態を読み直す（つながっているものを探す前に呼ぶ）。
    // 外したハブがつながっていたポートを返す（bit = 番号 % 64）
    fn refresh_hubs(&mut self) -> u64 {
        0
    }

    // 抜かれたか、返事をしなくなったマウス・キーボードがある
    fn input_gone(&self) -> bool {
        false
    }

    // 抜かれたか、返事をしなくなったマウス・キーボードを外す
    fn drop_inputs(&mut self) {}

    // 届いているマウス・キーボードのレポートを受け取る（タイマー割り込みから呼ぶ）
    fn poll_inputs(&mut self) {}
}
