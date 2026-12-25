// 機器の窓口。ドライバが実装して、api::register_* で届け出る。
// カーネルには、届け出た機器を呼ぶ関数表（abi の *Ops）を渡す。届け出られるのは、1つのドライバにつき種類ごとに1つ
use crate::abi::{AcpiNode, AcpiOps, AudioOps, Bytes, Control, NetOps, UsbKeyboardOps, UsbTouchpadOps, WifiOps, WifiResult};
use crate::{FrameCounts, WifiError};
use touchpad::{Frame, Size};

pub trait NetDevice {
    fn mac(&self) -> [u8; 6];
    fn link_up(&self) -> bool;
    fn take_frame_counts(&self) -> FrameCounts;
    fn send(&mut self, frame: &[u8]) -> bool;
    fn recv(&mut self, buf: &mut [u8]) -> Option<usize>; // 届いていなければ None
}

pub trait WifiDevice: NetDevice {
    // まわりのネットワークを探して、見つけるたびに api::found_network を呼ぶ。つながっていたら、つながったまま探す
    fn scan(&mut self) -> Result<(), WifiError>;
    // つなぐ。前につないでいたネットワークからは離れる
    fn connect(&mut self, ssid: &[u8], password: &[u8]) -> Result<(), WifiError>;
    fn disconnect(&mut self);
}

pub trait AudioDevice {
    fn buffer(&mut self) -> &mut [u8]; // 輪っか状のバッファ（48kHz・16bit・ステレオ）
    fn position(&self) -> usize;       // いま鳴らしている位置（バッファの先頭からの byte 数）
    fn set_volume(&mut self, level: usize, max: usize); // 音量を max 段階の level にする（0 = 無音）。割り込みの中から呼ばれる
}

// 独自の形式を持つ、USB のキーボード。読めなければ、カーネルは決まった形式のキーボードとして使う
pub trait UsbKeyboard {
    fn supports(&self, vendor: u16, product: u16) -> bool;
    fn open(&mut self, descriptor: &[u8]) -> bool; // レポートディスクリプタを見て、読めるか
    fn keys(&mut self, report: &[u8]) -> Option<[u8; 8]>; // ブートプロトコルの形に直す。割り込みの中から呼ばれる
}

// 指の位置を送れる、USB のトラックパッド。切り替えられなければ、カーネルはマウスとして使う
pub trait UsbTouchpad {
    fn supports(&self, vendor: u16, product: u16) -> bool;
    fn pad(&self) -> (u8, Size); // 指の位置が届くエンドポイントと、パッドの大きさ
    fn wait(&self, tries: usize) -> Option<u64>; // tries 回失敗したあと、次に切り替えるまで待つ時間（ms）。もう試さないなら None
    fn switch(&mut self, control: &mut Control) -> bool; // 指の位置が届く形式に切り替える
    fn fingers(&self, report: &[u8]) -> Option<Frame>; // 指の位置を読む。割り込みの中から呼ばれる
}

// PCI の設定空間にはなく、ACPI の表に名前だけがある機器
pub trait AcpiDevice {
    // 機器が表にあった。parent は、つながっている先の番地（_ADR。PCI の機器なら、上位16bit がデバイス、下位16bit が機能）。
    // 使えるようにできたら true。割り込みを受け付けながら動くタスクから呼ばれる
    fn found(&mut self, node: AcpiNode, parent: u32) -> bool;
    fn tick(&mut self); // found が true を返したあと、タイマー割り込みの中から 1ms ごとに呼ばれる
}

pub(crate) static mut NET: Option<&'static mut dyn NetDevice> = None;
pub(crate) static mut WIFI: Option<&'static mut dyn WifiDevice> = None;
pub(crate) static mut AUDIO: Option<&'static mut dyn AudioDevice> = None;
pub(crate) static mut KEYBOARD: Option<&'static mut dyn UsbKeyboard> = None;
pub(crate) static mut TOUCHPAD: Option<&'static mut dyn UsbTouchpad> = None;
pub(crate) static mut ACPI: Option<&'static mut dyn AcpiDevice> = None;

fn net() -> &'static mut dyn NetDevice {
    unsafe {
        if let Some(wifi) = (*(&raw mut WIFI)).as_deref_mut() {
            return wifi;
        }
        (*(&raw mut NET)).as_deref_mut().unwrap()
    }
}

fn wifi() -> &'static mut dyn WifiDevice {
    unsafe { (*(&raw mut WIFI)).as_deref_mut().unwrap() }
}

fn audio() -> &'static mut dyn AudioDevice {
    unsafe { (*(&raw mut AUDIO)).as_deref_mut().unwrap() }
}

fn keyboard() -> &'static mut dyn UsbKeyboard {
    unsafe { (*(&raw mut KEYBOARD)).as_deref_mut().unwrap() }
}

fn touchpad() -> &'static mut dyn UsbTouchpad {
    unsafe { (*(&raw mut TOUCHPAD)).as_deref_mut().unwrap() }
}

fn acpi() -> &'static mut dyn AcpiDevice {
    unsafe { (*(&raw mut ACPI)).as_deref_mut().unwrap() }
}

const NET_FUNCTIONS: NetOps = NetOps { mac, link_up, take_frame_counts, send, recv };
pub(crate) static NET_OPS: NetOps = NET_FUNCTIONS;
pub(crate) static WIFI_OPS: WifiOps = WifiOps { net: NET_FUNCTIONS, scan, connect, disconnect };
pub(crate) static AUDIO_OPS: AudioOps = AudioOps { buffer, position, set_volume };
pub(crate) static KEYBOARD_OPS: UsbKeyboardOps = UsbKeyboardOps { supports: supports_keyboard, open, keys };
pub(crate) static TOUCHPAD_OPS: UsbTouchpadOps = UsbTouchpadOps { supports: supports_touchpad, pad, wait, switch, fingers };
pub(crate) static ACPI_OPS: AcpiOps = AcpiOps { found, tick };

extern "C" fn mac(out: &mut [u8; 6]) {
    *out = net().mac();
}

extern "C" fn link_up() -> bool {
    net().link_up()
}

extern "C" fn take_frame_counts(out: &mut FrameCounts) {
    *out = net().take_frame_counts();
}

extern "C" fn send(frame: Bytes) -> bool {
    net().send(unsafe { frame.get() })
}

extern "C" fn recv(buf: *mut u8, size: usize) -> isize {
    let buf = unsafe { core::slice::from_raw_parts_mut(buf, size) };
    net().recv(buf).map_or(-1, |len| len as isize)
}

extern "C" fn scan() -> WifiResult {
    WifiResult::new(wifi().scan())
}

extern "C" fn connect(ssid: Bytes, password: Bytes) -> WifiResult {
    WifiResult::new(wifi().connect(unsafe { ssid.get() }, unsafe { password.get() }))
}

extern "C" fn disconnect() {
    wifi().disconnect();
}

extern "C" fn buffer(len: &mut usize) -> *mut u8 {
    let buffer = audio().buffer();
    *len = buffer.len();
    buffer.as_mut_ptr()
}

extern "C" fn position() -> usize {
    audio().position()
}

extern "C" fn set_volume(level: usize, max: usize) {
    audio().set_volume(level, max);
}

extern "C" fn supports_keyboard(vendor: u16, product: u16) -> bool {
    keyboard().supports(vendor, product)
}

extern "C" fn supports_touchpad(vendor: u16, product: u16) -> bool {
    touchpad().supports(vendor, product)
}

extern "C" fn open(descriptor: Bytes) -> bool {
    keyboard().open(unsafe { descriptor.get() })
}

extern "C" fn keys(report: Bytes, out: &mut [u8; 8]) -> bool {
    keyboard().keys(unsafe { report.get() }).map(|keys| *out = keys).is_some()
}

extern "C" fn pad(size: &mut Size) -> u8 {
    let (endpoint, pad) = touchpad().pad();
    *size = pad;
    endpoint
}

extern "C" fn wait(tries: usize) -> i64 {
    touchpad().wait(tries).map_or(-1, |ms| ms as i64)
}

extern "C" fn switch(control: &mut Control) -> bool {
    touchpad().switch(control)
}

extern "C" fn fingers(report: Bytes, out: &mut Frame) -> bool {
    touchpad().fingers(unsafe { report.get() }).map(|frame| *out = frame).is_some()
}

extern "C" fn found(node: AcpiNode, parent: u32) -> bool {
    acpi().found(node, parent)
}

extern "C" fn tick() {
    acpi().tick();
}
