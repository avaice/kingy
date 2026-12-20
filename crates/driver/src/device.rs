// 機器の窓口。ドライバが実装して、api::register_* で届け出る。
// カーネルには、届け出た機器を呼ぶ関数表（abi の *Ops）を渡す。届け出られるのは、1つのドライバにつき種類ごとに1つ
use crate::abi::{AudioOps, Bytes, NetOps, WifiOps, WifiResult};
use crate::{FrameCounts, WifiError};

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

pub(crate) static mut NET: Option<&'static mut dyn NetDevice> = None;
pub(crate) static mut WIFI: Option<&'static mut dyn WifiDevice> = None;
pub(crate) static mut AUDIO: Option<&'static mut dyn AudioDevice> = None;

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

const NET_FUNCTIONS: NetOps = NetOps { mac, link_up, take_frame_counts, send, recv };
pub(crate) static NET_OPS: NetOps = NET_FUNCTIONS;
pub(crate) static WIFI_OPS: WifiOps = WifiOps { net: NET_FUNCTIONS, scan, connect, disconnect };
pub(crate) static AUDIO_OPS: AudioOps = AudioOps { buffer, position, set_volume };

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
