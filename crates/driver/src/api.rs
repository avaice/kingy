// ドライバがカーネルに頼める用事。ドライバはここ以外からカーネルを触らない
use crate::abi::{AcpiNode, Api, Bytes};
use crate::device::{self, AcpiDevice, AudioDevice, NetDevice, UsbKeyboard, UsbTouchpad, WifiDevice};
use crate::{Light, Network, Volume};

pub use crate::io::{inb, inl, inw, outb, outl, outw};
use touchpad::{Frame, Size};

static mut API: *const Api = core::ptr::null();

// driver! が、入口で最初に呼ぶ
#[doc(hidden)]
pub fn start(api: &'static Api) {
    unsafe { API = api };
}

fn api() -> &'static Api {
    unsafe { &*API }
}

fn address(addr: usize) -> Option<usize> {
    (addr != 0).then_some(addr)
}

// 機器のレジスタの番地を、読み書きできるようにする
pub fn map_mmio(addr: usize, size: usize) -> Option<usize> {
    address((api().map_mmio)(addr, size))
}

// 機器と共有するメモリを1ページ（4KB）借りる
// 物理番地がそのまま見えるので、返した番地をそのまま機器に教えてよい
pub fn alloc_dma() -> Option<usize> {
    address((api().alloc_dma)())
}

// 機器と共有するメモリを、番地が続いた count ページ借りる
pub fn alloc_dma_pages(count: usize) -> Option<usize> {
    address((api().alloc_dma_pages)(count))
}

// alloc_dma_pages で借りたメモリを返す
pub fn free_dma_pages(addr: usize, count: usize) {
    (api().free_dma_pages)(addr, count);
}

// USB メモリのファイルを buf に読む。ないか、buf に入らなければ None（割り込みを止めた状態で呼ぶ）
pub fn read_file(path: &[u8], buf: &mut [u8]) -> Option<usize> {
    usize::try_from((api().read_file)(Bytes::new(path), buf.as_mut_ptr(), buf.len())).ok()
}

// 予測できない乱数
pub fn random() -> [u8; 32] {
    let mut random = [0; 32];
    (api().random)(&mut random);
    random
}

// 起動してからのミリ秒
pub fn now() -> u64 {
    (api().now)()
}

// 他のタスクに順番を譲って、少し待つ（無線LANの仕事から、割り込みを止めた状態で呼ぶ）
pub fn rest() {
    (api().rest)();
}

// 割り込みを受け付けながら、時間のかかる計算をする（無線LANの仕事から、割り込みを止めた状態で呼ぶ）
pub fn unmasked<T>(f: impl FnOnce() -> T) -> T {
    unsafe { core::arch::asm!("sti") };
    let result = f();
    unsafe { core::arch::asm!("cli") };
    result
}

// 割り込みを止めて f を動かす（割り込みを受け付けながら動くタスクから呼ぶ）。途中でほかのタスクに替わると困るときに使う
pub fn masked<T>(f: impl FnOnce() -> T) -> T {
    unsafe { core::arch::asm!("cli") };
    let result = f();
    unsafe { core::arch::asm!("sti") };
    result
}

// us マイクロ秒待つ（割り込みが止まっている間も使える）
pub fn delay_us(us: u64) {
    (api().delay_us)(us);
}

pub enum LogPart<'a> {
    Text(&'a [u8]),
    Number(u64),
    Hex(u64),
}

// parts をつなげて、ログに1行書く
pub fn log(parts: &[LogPart]) {
    let mut line = [0u8; 256];
    let mut len = 0;
    let mut push = |bytes: &[u8]| {
        let end = line.len().min(len + bytes.len());
        line[len..end].copy_from_slice(&bytes[..end - len]);
        len = end;
    };
    for part in parts {
        let (mut n, base) = match part {
            LogPart::Text(text) => {
                push(text);
                continue;
            }
            LogPart::Number(n) => (*n, 10),
            LogPart::Hex(n) => {
                push(b"0x");
                (*n, 16)
            }
        };
        let mut digits = [0u8; 20];
        let mut at = digits.len();
        loop {
            at -= 1;
            digits[at] = b"0123456789ABCDEF"[(n % base) as usize];
            n /= base;
            if n == 0 {
                break;
            }
        }
        push(&digits[at..]);
    }
    (api().log)(Bytes::new(&line[..len]));
}

pub(crate) fn panic() -> ! {
    (api().panic)()
}

// 画面に使えるメモリのバイト数
pub fn video_memory() -> usize {
    (api().video_memory)()
}

static mut ENABLE_PANEL: Option<fn() -> bool> = None;

extern "C" fn enable_panel() -> bool {
    unsafe { ENABLE_PANEL }.is_some_and(|enable| enable())
}

// 「BIOS のモードにない、パネル本来の解像度にできる」と届け出る。enable は、その解像度に切り替える（失敗したら false）
pub fn register_panel(width: u16, height: u16, pitch: u16, enable: fn() -> bool) {
    unsafe { ENABLE_PANEL = Some(enable) };
    (api().register_panel)(width, height, pitch, enable_panel);
}

// 「LANの機器が使えるようになった」と届け出る。name はシステム情報に出す名前
pub fn register_net(device: &'static mut dyn NetDevice, name: &'static [u8]) {
    unsafe { device::NET = Some(device) };
    (api().register_net)(&device::NET_OPS, Bytes::new(name));
}

// 「無線LANの機器がある」と届け出る。つなぐのは、設定を読んだカーネルが頼んでから。name はシステム情報に出す名前
pub fn register_wifi(device: &'static mut dyn WifiDevice, name: &'static [u8]) {
    unsafe { device::WIFI = Some(device) };
    (api().register_wifi)(&device::WIFI_OPS, Bytes::new(name));
}

// 「まわりにこのネットワークがあった」と届け出る（WifiDevice::scan の間に呼ぶ）
pub fn found_network(network: Network) {
    (api().found_network)(&network);
}

// 「音源の機器が使えるようになった」と届け出る。name はシステム情報に出す名前
pub fn register_audio(device: &'static mut dyn AudioDevice, name: &[u8]) {
    unsafe { device::AUDIO = Some(device) };
    (api().register_audio)(&device::AUDIO_OPS, Bytes::new(name));
}

static mut READ_VOLUME: Option<fn() -> Option<Volume>> = None;

extern "C" fn read_volume(out: &mut Volume) -> bool {
    let volume = unsafe { READ_VOLUME }.and_then(|read| read());
    if let Some(volume) = volume {
        *out = volume;
    }
    volume.is_some()
}

// 「OS を通さずに本体が音量を変える機種で、その音量を読める」と届け出る。
// read はタイマー割り込みの中から呼ばれる。音量が変わっていたら、カーネルが画面に出す
pub fn register_volume(read: fn() -> Option<Volume>) {
    unsafe { READ_VOLUME = Some(read) };
    (api().register_volume)(read_volume);
}

static mut CHANGE_LIGHT: [Option<fn(isize)>; Light::COUNT] = [None; Light::COUNT];

extern "C" fn change_light(light: Light, change: isize) {
    if let Some(f) = unsafe { CHANGE_LIGHT[light as usize] } {
        f(change);
    }
}

// 「明るさのキーが押されたら、light の明るさを変えられる」と届け出る。
// change は割り込みの中から呼ばれる。渡されるのは、変える段数（負なら暗くする）
pub fn register_light(light: Light, change: fn(isize)) {
    unsafe { CHANGE_LIGHT[light as usize] = Some(change) };
    (api().register_light)(light, change_light);
}

static mut SLEEP: Option<fn(bool)> = None;

extern "C" fn change_sleep(asleep: bool) {
    if let Some(f) = unsafe { SLEEP } {
        f(asleep);
    }
}

// 「スリープに入るとき（true）と復帰するとき（false）に、することがある」と届け出る。
// change は割り込みを止めた状態で呼ばれる
pub fn register_sleep(change: fn(bool)) {
    unsafe { SLEEP = Some(change) };
    (api().register_sleep)(change_sleep);
}

// 「この USB のキーボードは、決まった形式のほかに、独自の形式でも読める」と届け出る
pub fn register_usb_keyboard(device: &'static mut dyn UsbKeyboard) {
    unsafe { device::KEYBOARD = Some(device) };
    (api().register_usb_keyboard)(&device::KEYBOARD_OPS);
}

// 「この USB のトラックパッドは、指の位置を読める」と届け出る
pub fn register_usb_touchpad(device: &'static mut dyn UsbTouchpad) {
    unsafe { device::TOUCHPAD = Some(device) };
    (api().register_usb_touchpad)(&device::TOUCHPAD_OPS);
}

// 「ACPI の表に _HID が id の機器があれば、扱える」と届け出る。表は起動のあとで読むので、device.found が呼ばれるのもそのとき
pub fn register_acpi(id: &[u8; 7], device: &'static mut dyn AcpiDevice) {
    unsafe { device::ACPI = Some(device) };
    (api().register_acpi)(id, &device::ACPI_OPS);
}

// node の name（メソッドなら argument を渡して動かす）の値。整数でなければ 0、名前がないか失敗したら None。
// AcpiDevice::found の間だけ使える
pub fn acpi_call(node: AcpiNode, name: &[u8; 4], argument: Option<u64>) -> Option<u64> {
    let mut value = 0;
    (api().acpi_call)(node, name, argument.as_ref(), &mut value).then_some(value)
}

// ACPI の General-Purpose Event の number 番が起きているか
pub fn acpi_event(number: u32) -> bool {
    (api().acpi_event)(number)
}

// 起きた印を消す
pub fn clear_acpi_event(number: u32) {
    (api().clear_acpi_event)(number);
}

// キーボードの今の状態を渡す（USB のブートプロトコルの形）。割り込みの中から呼ぶ
pub fn keys(report: &[u8; 8]) {
    (api().keys)(report);
}

// 「size の大きさのトラックパッドが使えるようになった」と届け出る
pub fn start_touchpad(size: Size) {
    (api().start_touchpad)(&size);
}

// トラックパッドの今の様子を渡す。割り込みの中から呼ぶ
pub fn touchpad(frame: &Frame) {
    (api().touchpad)(frame);
}
