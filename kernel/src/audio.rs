// 音。音源の機器は、ドライバが届け出た関数表（AudioOps）だけを通して使う
// 機器は、輪っか状のバッファを端から順に鳴らし続ける。
// 鳴らし終わった所は無音に戻し、新しい音はまだ鳴っていない音の後ろに書き足す
use crate::{config, disk, fat32::Fat32, launcher, system_ui, timer};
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
    play_chime();
}

// 音量。キーボードの音量キーか設定アプリで変えて、音源の機器に伝える。
// 変えた音量は USB メモリの system/config/audio.ini に書いておき、次の起動でも同じ音量にする
//
//   volume=12
//
// OS を通さずに本体が音量を変える機種（ThinkPad）では、音量キーは本体に任せて、本体の音量を画面に出すだけにする
const CONFIG: &[u8] = b"system/config/audio.ini";
const SAVE_DELAY: u64 = 2000; // 音量キーを続けて押している間は書かないように、最後に変えてから書くまで待つ時間（ms）
static mut VOLUME: Volume = Volume { level: 15, max: 15, muted: false };
static mut SAVE_AT: u64 = 0; // audio.ini に書く時刻（起動からの ms）。0 = 書くものがない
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
        system_ui::show_volume(VOLUME);
    }
}

pub fn volume() -> Volume {
    unsafe { VOLUME }
}

// 音量を level にして（消音は解く）、少し後で audio.ini に書く
pub fn set_volume(level: usize) {
    unsafe {
        let volume = VOLUME;
        update(Volume { level: level.min(volume.max), muted: false, ..volume });
        SAVE_AT = timer::ticks() + SAVE_DELAY;
    }
}

fn update(volume: Volume) {
    unsafe { VOLUME = volume };
    if let Some(device) = device() {
        device.set_volume(if volume.muted { 0 } else { volume.level }, volume.max);
    }
}

// audio.ini を読んで、そのとおりの音量にする
pub fn apply(fs: &Fat32) -> Option<()> {
    let mut text = [0; 64];
    let level = config::number(config::read(fs, CONFIG, &mut text)?, b"volume")?;
    let volume = volume();
    update(Volume { level: level.min(volume.max), ..volume });
    Some(())
}

// 変えた音量を audio.ini に書く。ホームのループから、割り込みを止めた状態で呼ばれる（割り込みの中からは、ファイルを書けないため）
pub fn save() {
    unsafe {
        if SAVE_AT == 0 || timer::ticks() < SAVE_AT {
            return;
        }
        SAVE_AT = 0;
    }
    let mut text = [0; 32];
    let (Some(fs), Some(len)) = (launcher::fs(), config::put(&mut text, 0, b"volume", volume().level)) else {
        return;
    };
    disk::locked(|| {
        fs.create_dir(b"system"); // すでにあれば何も起きない
        fs.create_dir(b"system/config");
        fs.write_file(CONFIG, &text[..len]);
    });
}

// 本体が持っている音量が変わっていたら、画面に出す
fn watch_volume() {
    unsafe {
        let hardware = HARDWARE;
        let Some(volume) = hardware.and_then(|read| read()) else {
            return;
        };
        let seen = SEEN;
        if seen != Some(volume) {
            SEEN = Some(volume);
            system_ui::show_volume(volume);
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

// 起動音。低い B♭ の音を伸ばしながら、上に E♭（短く伸ばす）・F・A♭・B♭・C・D を順に重ねる。
// 1回で書くとバッファに収まらないので、タイマーから少しずつ作って足す
#[derive(Clone, Copy)]
struct Partial {
    step: u64,    // 1サンプルで進む位相（波1つを 2^32 とする）
    start: usize, // 鳴り始め（ms）
    level: i64,   // 鳴り始めの大きさ（最大は 32767）
    half: usize,  // 大きさが半分になるまでの時間（ms）
    stop: usize,  // 鳴り始めからこの時間（ms）が過ぎたら、すぐに消していく
}

const fn partial(hz: u64, start: usize, level: i64, half: usize) -> Partial {
    Partial { step: step(hz), start, level, half, stop: usize::MAX }
}

const fn held(hz: u64, start: usize, level: i64, stop: usize) -> Partial {
    Partial { step: step(hz), start, level, half: 1500, stop }
}

// 音の高さ（0.01Hz 単位）から、1サンプルで進む位相を求める
const fn step(hz: u64) -> u64 {
    (hz << 32) / (RATE as u64 * 100)
}
const STOP_HALF: usize = 60; // 消していくときに、大きさが半分になるまでの時間（ms）

const BASS: u64 = 5827; // B♭1
const EIGHTH: usize = 250; // 120BPM の8分音符（ms）
const fn note(hz: u64, start: usize) -> [Partial; 3] {
    // 弾いてすぐ消える音・あとに残る響き・1オクターブ上の倍音
    [partial(hz, start, 2500, 125), partial(hz, start, 310, 832), partial(hz * 2, start, 1250, 69)]
}
const NOTES: [[Partial; 3]; 5] = [note(34923, EIGHTH * 2), note(41530, EIGHTH * 3), note(46616, EIGHTH * 4), note(52325, EIGHTH * 5), note(58733, EIGHTH * 6)];
const PARTIALS: [Partial; 11] = [
    partial(BASS, 0, 8100, 2426),
    partial(BASS * 2, 0, 11250, 347),
    partial(BASS * 3, 0, 6250, 693),
    partial(BASS * 4, 0, 1375, 208),
    partial(BASS * 5, 0, 2125, 139),
    partial(BASS * 6, 0, 1000, 104),
    partial(BASS * 7, 0, 750, 104),
    partial(BASS * 8, 0, 750, 104),
    held(31113, EIGHTH, 850, 300), // E♭4。倍音と合わせて3つ
    held(31113 * 2, EIGHTH, 200, 300),
    held(31113 * 3, EIGHTH, 130, 300),
];
const COUNT: usize = PARTIALS.len() + NOTES.len() * 3;
const ALL: [Partial; COUNT] = {
    let mut all = [PARTIALS[0]; COUNT];
    let mut i = 0;
    while i < COUNT {
        all[i] = if i < PARTIALS.len() { PARTIALS[i] } else { NOTES.as_flattened()[i - PARTIALS.len()] };
        i += 1;
    }
    all
};
const MS: usize = RATE / 1000; // 1ms のサンプル数
const SKIP: usize = 3;         // 波形はこのサンプルおきに計算して、間は直線でつなぐ（高い音でも 1.2kHz ほどなので）
const CHIME_END: usize = 3000; // ここで止める（ms）
const CHIME_FADE: usize = 40;  // 止めるときに小さくしていく長さ（ms）
const CHIME_VOLUME: i64 = 50;  // 音量（元にした音に対する %）
const CHIME_LEN: usize = (CHIME_END + CHIME_FADE) * MS;
static mut CHIME_AT: usize = CHIME_LEN; // 次に作るサンプルの番号。CHIME_LEN なら鳴らしていない

pub fn chime() {
    unsafe { CHIME_AT = 0 };
}

// 起動音を、まだ鳴っていない音が 200ms になるまで作って足す（タイマーは 1ms ごとに来るとは限らない）。
// 割り込みを長く止めないように、1回に足すのは 40ms まで
fn play_chime() {
    for _ in 0..8 {
        if unsafe { CHIME_AT } >= CHIME_LEN || queued().is_none_or(|bytes| bytes >= RATE / 5 * FRAME) {
            return;
        }
        add_chime();
    }
}

// 起動音を 5ms ぶん作って足す
fn add_chime() {
    const CHUNK: usize = 5 * MS;
    let at = unsafe { CHIME_AT };
    let count = (CHIME_LEN - at).min(CHUNK);
    let first = at / SKIP * SKIP;
    let mut keys = [0; CHUNK / SKIP + 2]; // first から SKIP おきの波形
    let mut levels = (usize::MAX, [0; COUNT]); // 音の大きさは 1ms ごとに決める
    for (k, key) in keys.iter_mut().enumerate() {
        let n = first + k * SKIP;
        if levels.0 != n / MS {
            levels = (n / MS, chime_levels(n / MS));
        }
        *key = chime_key(n, &levels.1);
    }
    let mut chunk = [0u8; CHUNK * FRAME];
    for i in 0..count {
        let n = at + i - first;
        let (a, b) = (keys[n / SKIP], keys[n / SKIP + 1]);
        let sample = ((a + (b - a) * (n % SKIP) as i64 / SKIP as i64).clamp(-32767, 32767) as i16).to_le_bytes();
        chunk[i * FRAME..i * FRAME + 2].copy_from_slice(&sample);
        chunk[i * FRAME + 2..i * FRAME + 4].copy_from_slice(&sample);
    }
    let written = write(&chunk[..count * FRAME]).unwrap_or(0) / FRAME;
    unsafe { CHIME_AT = if written == 0 { CHIME_LEN } else { at + written } };
}

// n 番目のサンプルの波形
fn chime_key(n: usize, levels: &[i64; COUNT]) -> i64 {
    let mut sum = 0;
    for (p, &level) in ALL.iter().zip(levels) {
        if level != 0 {
            let phase = ((n - p.start * MS) as u64 * p.step) as u32;
            sum += level * sine(phase) >> 15;
        }
    }
    sum
}

// 起動から ms ミリ秒の、それぞれの音の大きさ。まだ鳴っていない音・鳴り終わった音は 0
fn chime_levels(ms: usize) -> [i64; COUNT] {
    let mut levels = [0; COUNT];
    if ms >= CHIME_END + CHIME_FADE {
        return levels;
    }
    for (p, level) in ALL.iter().zip(&mut levels) {
        let Some(ms) = ms.checked_sub(p.start) else {
            continue;
        };
        *level = decay(p.level * CHIME_VOLUME / 100, ms, p.half);
        if let Some(after) = ms.checked_sub(p.stop) {
            *level = decay(*level, after, STOP_HALF);
        }
    }
    if let Some(after) = ms.checked_sub(CHIME_END) {
        for level in &mut levels {
            *level = *level * (CHIME_FADE - after) as i64 / CHIME_FADE as i64;
        }
    }
    levels
}

// level × 2^(−ms / half)。半分になる回数の端数は、2次式で近づける
fn decay(level: i64, ms: usize, half: usize) -> i64 {
    let q = ms * 1024 / half;
    if q >= 16 * 1024 {
        return 0;
    }
    let f = (q % 1024) as i64;
    (level >> (q / 1024)) * (1024 - (672 * f >> 10) + (160 * f * f >> 20)) >> 10
}

// 波1つを 2^32 等分した phase での sin（最大 32767）。表の間は直線でつなぐ
fn sine(phase: u32) -> i64 {
    const BITS: u32 = 10; // 表は波1つを 2^BITS 等分する
    let index = (phase >> (32 - BITS)) as usize;
    let frac = (phase >> (16 - BITS) & 0xFFFF) as i64;
    let (a, b) = (SINE[index] as i64, SINE[index + 1] as i64);
    a + ((b - a) * frac >> 16)
}

// sin の表。半分の波は Bhaskara の式で近づける
static SINE: [i16; 1025] = {
    const HALF: i64 = 512;
    let mut table = [0; 1025];
    let mut i = 0;
    while i < 1025 {
        let x = i as i64 % HALF;
        let p = x * (HALF - x);
        let value = (16 * p * 32767 / (5 * HALF * HALF - 4 * p)) as i16;
        table[i] = if (i as i64 / HALF) % 2 == 0 { value } else { -value };
        i += 1;
    }
    table
};
