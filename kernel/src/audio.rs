// 音。音源の機器は、ドライバが届け出た関数表（AudioOps）だけを通して使う
// 機器は、輪っか状のバッファを端から順に鳴らし続ける。
// 鳴らし終わった所は無音に戻し、新しい音はまだ鳴っていない音の後ろに書き足す
use driver::abi::AudioOps;
pub use driver::Volume;

pub const RATE: usize = 48_000; // 1秒あたりのサンプル数
const FRAME: usize = 4;         // 1サンプルは 16bit × 左右 = 4byte
const LEAD: usize = RATE / 50 * FRAME; // 音が途切れたあとは、鳴っている位置の 20ms 先から書く（書く前に通り過ぎられないように）

static mut DEVICE: Option<&'static AudioOps> = None;
static mut NAME: [u8; 32] = [0; 32]; // 音源の名前（システム情報に出す）
static mut NAME_LEN: usize = 0;
static mut PLAYED: usize = 0; // ここまでは鳴らし終わって、無音に戻してある
static mut QUEUED: usize = 0; // PLAYED から先の、まだ鳴っていない音の量（byte）
static mut WRITING: bool = false; // write の途中でタイマーが割り込んでも、PLAYED と QUEUED を動かさないように

pub fn register(device: &'static AudioOps, name: &[u8]) {
    let buf = unsafe { &mut *(&raw mut NAME) };
    let len = name.len().min(buf.len());
    buf[..len].copy_from_slice(&name[..len]);
    unsafe {
        DEVICE = Some(device);
        NAME_LEN = len;
    }
}

// 音源の名前。音源がなければ None
pub fn name() -> Option<&'static [u8]> {
    device()?;
    Some(unsafe { &(&*(&raw const NAME))[..NAME_LEN] })
}

fn device() -> Option<&'static AudioOps> {
    unsafe { DEVICE }
}

// バッファの start から len byte の範囲。端をまたぐときは、2つに分かれる
fn spans(start: usize, len: usize, size: usize) -> [core::ops::Range<usize>; 2] {
    let first = len.min(size - start);
    [start..start + first, 0..len - first]
}

// 前に見たときから鳴らし終わった所を、無音に戻す
fn advance(device: &AudioOps) {
    let position = device.position();
    let buffer = device.buffer();
    let position = position % buffer.len() / FRAME * FRAME;
    unsafe {
        let played = (position + buffer.len() - PLAYED) % buffer.len();
        for span in spans(PLAYED, played, buffer.len()) {
            buffer[span].fill(0);
        }
        PLAYED = position;
        QUEUED = QUEUED.saturating_sub(played);
    }
}

// タイマーから 1ms ごとに呼ばれる
pub fn tick(ticks: u64) {
    if ticks % 200 == 0 {
        watch_volume();
    }
    if unsafe { WRITING } {
        return;
    }
    if let Some(device) = device() {
        advance(device);
    }
}

// 音量。キーボードの音量キーか設定アプリで変えて、音源の機器に伝える。
// 音量を変えると REVISION が変わる。次の起動でも同じ音量にするのはシェル（設定を書いて、起動時に SET_VOLUME で渡す）
//
// OS を通さずに本体が音量を変える機種（ThinkPad）では、音量キーは本体に任せて、本体の音量を画面に出すだけにする
static mut VOLUME: Volume = Volume { level: 15, max: 15, muted: false };
static mut HARDWARE: Option<fn() -> Option<Volume>> = None; // 本体が持っている音量を読む関数
static mut SEEN: Option<Volume> = None;                     // 前に読んだ、本体の音量

pub fn register_volume(read: fn() -> Option<Volume>) {
    unsafe {
        HARDWARE = Some(read);
        SEEN = read();
    }
}

// 音量キーが押された。change は音量を変える段数（0 なら、消音を切り替える）
pub fn press_volume(change: isize) {
    unsafe {
        let hardware = HARDWARE;
        if hardware.is_some() {
            return;
        }
        let volume = VOLUME;
        if change == 0 {
            update(Volume { muted: !volume.muted, ..volume });
        } else {
            set_volume(volume.level.saturating_add_signed(change));
        }
    }
}

pub fn volume() -> Volume {
    unsafe { VOLUME }
}

// 本体が音量を持つ機種なら、本体の音量
pub fn hardware_volume() -> Option<Volume> {
    let hardware = unsafe { HARDWARE };
    unsafe { SEEN }.filter(|_| hardware.is_some())
}

// 音量を level にする（消音は解く）
pub fn set_volume(level: usize) {
    unsafe {
        let volume = VOLUME;
        update(Volume { level: level.min(volume.max), muted: false, ..volume });
    }
}

fn update(volume: Volume) {
    unsafe { VOLUME = volume };
    crate::syscall::changed();
    if let Some(device) = device() {
        device.set_volume(if volume.muted { 0 } else { crate::js_driver::profiles::gain(volume.level,volume.max) }, volume.max);
    }
}

// 本体が持っている音量が変わっていたら、REVISION を進める（シェルが画面に出す）
fn watch_volume() {
    unsafe {
        // 本体の音量は EC から読むので、ACPI が EC とやりとりしている間は読まない
        let hardware = HARDWARE.filter(|_| !crate::acpi::ec_busy());
        let Some(volume) = hardware.and_then(|read| read()) else {
            return;
        };
        let seen = SEEN;
        if seen != Some(volume) {
            SEEN = Some(volume);
            crate::syscall::changed();
        }
    }
}

// 鳴らし終わった所を無音に戻してから、バッファを f に渡す。音源の機器がなければ None
fn with_buffer<T>(f: impl FnOnce(&mut [u8]) -> T) -> Option<T> {
    let device = device()?;
    unsafe { WRITING = true };
    advance(device);
    let result = f(device.buffer());
    unsafe { WRITING = false };
    Some(result)
}

// 音（48kHz・16bit・ステレオ）を、まだ鳴っていない音の後ろに足す。足せた量（byte）を返す。
// 同時に鳴らせるのは1つだけ（2つのアプリが足すと、音が交互にまざる）
pub fn write(data: &[u8]) -> Option<usize> {
    with_buffer(|buffer| unsafe {
        QUEUED = QUEUED.max(LEAD);
        let count = data.len().min(buffer.len() - QUEUED) / FRAME * FRAME;
        let [first, second] = spans((PLAYED + QUEUED) % buffer.len(), count, buffer.len());
        let (head, tail) = data[..count].split_at(first.len());
        buffer[first].copy_from_slice(head);
        buffer[second].copy_from_slice(tail);
        QUEUED += count;
        count
    })
}

// まだ鳴っていない音の量（byte）
pub fn queued() -> Option<usize> {
    with_buffer(|_| unsafe { QUEUED })
}

// まだ鳴っていない音を捨てて、すぐに静かにする。捨てた量（byte）を返す
pub fn stop() -> Option<usize> {
    with_buffer(|buffer| unsafe {
        let dropped = QUEUED;
        for span in spans(PLAYED, dropped, buffer.len()) {
            buffer[span].fill(0);
        }
        QUEUED = 0;
        dropped
    })
}
