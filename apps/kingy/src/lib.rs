#![no_std]

#[cfg(feature = "heap")]
extern crate alloc;

pub mod ui;

#[path = "../../../shared/remote_update.rs"]
pub mod remote_update;

#[path = "../../../shared/keyboard.rs"]
mod keyboard;

#[path = "../../../shared/romaji.rs"]
mod romaji;

#[path = "../../../shared/ime.rs"]
pub mod ime;

use core::sync::atomic::{AtomicI32, Ordering};

mod dictionary;
mod lm;
mod rerank;
mod sentence;

#[cfg(all(feature = "heap", not(feature = "host")))]
mod heap;
#[cfg(all(feature = "heap", not(feature = "host")))]
mod slab;
#[cfg(all(feature = "heap", not(feature = "host")))]
pub use heap::usage as heap_usage;
#[cfg(feature = "heap")]
pub mod thread;

// host: Mac の上で動かすとき、システムコールなどを動かす側（crates/apprun）が用意する
#[cfg(feature = "host")]
unsafe extern "Rust" {
    fn kingy_host_syscall(number: u64, args: [u64; 6]) -> u64;
    fn kingy_host_ticks() -> u64;
    fn kingy_host_heap() -> (usize, usize);
}

#[cfg(feature = "host")]
pub fn heap_usage() -> (usize, usize) {
    unsafe { kingy_host_heap() }
}

#[cfg(not(feature = "host"))]
use core::panic::PanicInfo;

const WRITE: u64 = 1;
const PRINT: u64 = 2;
const RECT: u64 = 3;
const CLEAR: u64 = 4;
const DRAW_KBMP: u64 = 5;
const GET_KEY_CODE: u64 = 6;
const PRINT_SMALL: u64 = 7;
const DNS_RESOLVE: u64 = 8;
const TCP_CONNECT: u64 = 9;
const TCP_SEND: u64 = 10;
const TCP_RECV: u64 = 11;
const TCP_CLOSE: u64 = 12;
const SCREEN_SIZE: u64 = 13;
const TIME: u64 = 14;
const ENTROPY: u64 = 15;
const GROW: u64 = 16;
const FIT_TEXT: u64 = 17;
const BEGIN_FRAME: u64 = 18;
const PRESENT_FRAME: u64 = 19;
const READ_FILE: u64 = 21;
const WRITE_FILE: u64 = 22;
const DELETE_FILE: u64 = 23;
const READ_DIR: u64 = 24;
const CREATE_DIR: u64 = 25;
const CALL: u64 = 26;
const REPLY: u64 = 27;
const DISPLAY: u64 = 28;
const RESOLUTIONS: u64 = 29;
const SET_DISPLAY: u64 = 30;
const PROCESSES: u64 = 31;
const MEMORY: u64 = 32;
const LANGUAGE: u64 = 33;
const SET_LANGUAGE: u64 = 34;
const TICKS_PER_SECOND: u64 = 35;
const PROFILE_START: u64 = 36;
const PROFILE_STOP: u64 = 37;
const SURFACE: u64 = 38;
const PRESENT: u64 = 39;
const AUDIO_WRITE: u64 = 40;
const AUDIO_QUEUED: u64 = 41;
const AUDIO_STOP: u64 = 42;
const VOLUME: u64 = 44;
const SET_VOLUME: u64 = 45;
const DISK_USAGE: u64 = 46;
const DICTIONARY: u64 = 47;
const SET_IME: u64 = 48;
#[cfg(not(feature = "host"))]
const PANIC: u64 = 49;
const CONNECTORS: u64 = 50;
const READ_SYSTEM_LOG: u64 = 51;
const READ_SYSCALL_LOG: u64 = 52;
const APPLY_UPDATE: u64 = 53;
const INSTALL_APP: u64 = 102;
const REMOVE_APP: u64 = 103;
const RESTART_SHELL: u64 = 104;
const POLL_CLOSE_REQUEST: u64 = 54;
const POLL_CLICK: u64 = 55;
const POLL_POINTER: u64 = 56;
const APP_NAME: u64 = 57;
const READ_SELF: u64 = 58;
const POWER: u64 = 59;
const PERMISSIONS: u64 = 60;
const FONT: u64 = 61;
const WINDOW_SIZE: u64 = 62;
const RESIZE_WINDOW: u64 = 63;
const KILL: u64 = 64;
const SYSTEM_INFO: u64 = 65;
const CLIPBOARD_WRITE: u64 = 66;
const CLIPBOARD_READ: u64 = 67;
const DRIVES: u64 = 68;
const APPLY_WALLPAPER: u64 = 69;
const REVISION: u64 = 86;
const LAUNCH: u64 = 87;
const OVERLAY: u64 = 88;
const FOCUSED: u64 = 89;
const LOCK_POINTER: u64 = 90;
const POLL_MOTION: u64 = 91;
const FULLSCREEN: u64 = 92;
const SCREENSHOT: u64 = 110;
const WINDOWS: u64 = 93;
const WINDOW: u64 = 94;
const APPS: u64 = 95;
const OPENERS: u64 = 111;
const FORMAT_DRIVE: u64 = 112;
const RESERVE_AREA: u64 = 96;
const NET_LIGHTS: u64 = 97;
const BATTERY: u64 = 98;
const USER_DICTIONARY: u64 = 99;
const FRAME: u64 = 100;
const FRAME_STYLE: u64 = 101;
const APPEARANCE: u64 = 105;
const APPEND_FILE: u64 = 106;
const RENAME_FILE: u64 = 113;
const RUN_FOLDER: u64 = 107;
const DROP_PERMISSIONS: u64 = 108;
const LOG: u64 = 109;
const RESTART_INSTALLER: u64 = 114;
const TOUCHPAD: u64 = 115;
const SET_TOUCHPAD: u64 = 116;
const WAIT: u64 = 117;
const KEYBOARD: u64 = 119;
const SET_KEYBOARD: u64 = 120;
const RESERVE: u64 = 70;
const RELEASE: u64 = 71;
const DISCARD: u64 = 72;
const RESIDENT: u64 = 73;
const READ_FILE_AT: u64 = 74;
const SPAWN_CHILD: u64 = 75;
const PLACE_CHILD: u64 = 76;
const SEND: u64 = 77;
const RECEIVE: u64 = 78;
const CHILD_FOCUS: u64 = 79;
const PARENT: u64 = 80;
const TIMEZONE: u64 = 81;
const SET_TIMEZONE: u64 = 82;
const SET_TIME: u64 = 118;
const NETWORK_TIME: u64 = 121;
const FIND_SERVICES: u64 = 129;
const DRIVER_TRIAL: u64 = 130;
const DRIVER_SETUP: u64 = 131;
const CONNECTIONS: u64 = 122;
const WIFI_STATUS: u64 = 83;
const WIFI_SCAN: u64 = 84;
const SET_WIFI: u64 = 85;
const EXIT: u64 = u64::MAX - 1;
pub const ERROR: u64 = u64::MAX;

#[cfg(feature = "host")]
fn syscall(number: u64, args: [u64; 6]) -> u64 {
    unsafe { kingy_host_syscall(number, args) }
}

// rax=番号, rdi, rsi, rdx, r10, r8, r9 = 引数1〜6 でカーネルに渡す
#[cfg(all(not(feature = "host"), target_arch = "x86"))]
fn syscall(number: u64, args: [u64; 6]) -> u64 {
    let (lo, hi): (u32, u32);
    unsafe {
        core::arch::asm!("int 0x80", inlateout("eax") number as u32 => lo,
                         in("ecx") args.as_ptr(), lateout("edx") hi);
    }
    (hi as u64) << 32 | lo as u64
}

#[cfg(all(not(feature = "host"), target_arch = "x86_64"))]
fn syscall(number: u64, args: [u64; 6]) -> u64 {
    let result: u64;
    unsafe {
        core::arch::asm!(
            "int 0x80",
            inlateout("rax") number => result,
            in("rdi") args[0],
            in("rsi") args[1],
            in("rdx") args[2],
            in("r10") args[3],
            in("r8") args[4],
            in("r9") args[5],
        );
    }
    result
}

pub fn write(text: &[u8]) -> u64 {
    syscall(WRITE, [text.as_ptr() as u64, text.len() as u64, 0, 0, 0, 0])
}

pub fn print(text: &[u8], x: u64, y: u64, color: u8) -> u64 {
    syscall(PRINT, [text.as_ptr() as u64, text.len() as u64, x, y, color as u64, 0])
}

// 小さい文字で書く（1回に256バイトまで）
pub fn print_small(text: &[u8], x: u64, y: u64, color: u8) -> u64 {
    syscall(PRINT_SMALL, [text.as_ptr() as u64, text.len() as u64, x, y, color as u64, 0])
}

fn fit_text(text: &[u8], width: u64, small: bool) -> (usize, u64) {
    if text.is_empty() {
        return (0, 0);
    }
    let len = text.len().min(259); // 256バイト目にかかるUTF-8文字も判定する
    let result = syscall(FIT_TEXT, [text.as_ptr() as u64, len as u64, width, small as u64, 0, 0]);
    if result == ERROR {
        return (0, 0);
    }
    ((result >> 32) as usize, result & 0xFFFF_FFFF)
}

pub fn rect(x: u64, y: u64, width: u64, height: u64, color: u8) -> u64 {
    syscall(RECT, [x, y, width, height, color as u64, 0])
}

pub fn clear() -> u64 {
    syscall(CLEAR, [0; 6])
}

pub fn draw_kbmp(data: &[u8], x: u64, y: u64, scale: u64, transparent: bool) -> u64 {
    syscall(DRAW_KBMP, [data.as_ptr() as u64, data.len() as u64, x, y, scale, transparent as u64])
}

// 押されたキーのスキャンコード（JIS 配列なら ui::JIS を足したもの）。無ければ None
pub fn get_key_code() -> Option<u16> {
    match syscall(GET_KEY_CODE, [0; 6]) {
        ERROR => {
            #[cfg(not(feature = "host"))]
            if let Some((ns, _, _)) = unsafe { (*(&raw mut CLOCK)).as_mut() } {
                *ns += CLOCK_STEP;
            }
            dictionary::idle(); // キーを待つ間に、かな漢字変換の先読みを進める
            None
        }
        code => Some(code as u16),
    }
}

/// 決まった予定がないときに [`wait`] で眠る時間（ms）
pub const IDLE_MS: u64 = 100;

/// 入力、終了の求め、`send` の知らせ、通信、画面やウィンドウの変化があるか、`ms` 経つまで眠ります。
/// 前に戻ってから届いていれば、すぐ戻ります。用がなくても戻ることがあります。
pub fn wait(ms: u64) {
    // 仮の時計は、キーを待つたびに進むので眠らない
    #[cfg(not(feature = "host"))]
    if unsafe { (*(&raw const CLOCK)).is_none() } && !dictionary::busy() {
        syscall(WAIT, [ms, 0, 0, 0, 0, 0]);
    }
    #[cfg(feature = "host")]
    let _ = ms;
}

// test.json を流すあいだの仮の時計（webview の test.rs）。apprun と同じく、時刻は epoch から始まり、
// キーを待つたびに 10ms 進む。(進んだ ns, ticks_per_second, epoch)。apprun は元から仮の時計なので、何もしない
#[cfg(not(feature = "host"))]
static mut CLOCK: Option<(u64, u64, u64)> = None;
#[cfg(not(feature = "host"))]
const CLOCK_STEP: u64 = 10_000_000;

pub fn use_virtual_clock(epoch: u64) {
    #[cfg(not(feature = "host"))]
    unsafe {
        CLOCK = Some((0, ticks_per_second(), epoch))
    };
    #[cfg(feature = "host")]
    let _ = epoch;
}

/// 前面のウィンドウでクリックされた位置を、アプリ内の論理座標で返します。
pub fn poll_click() -> Option<(u64, u64)> {
    let click = ok(syscall(POLL_CLICK, [0; 6]))?.checked_sub(1)?;
    Some((click >> 32, click & u32::MAX as u64))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MouseButton {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PointerKind {
    Move,
    Down(MouseButton),
    Up(MouseButton),
    Wheel(i8), // 手前に回すと正
    Leave,     // ウィンドウの外へ出た
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pointer {
    pub kind: PointerKind,
    // アプリ内の論理座標。押したまま外へ出ると、負や画面より大きい値になる
    pub x: i64,
    pub y: i64,
    pub left: bool, // このウィンドウの中で押し始めて、まだ離していない
    pub right: bool,
}

/// 前面のウィンドウでのマウスの動きを、古い順に受け取ります。
/// トラックパッドの縦のスクロールは、溜めてホイールの目盛りにします。
pub fn poll_pointer() -> Option<Pointer> {
    static REST: AtomicI32 = AtomicI32::new(0); // 1 目盛りに満たない分
    loop {
        let event = poll_pointer_event()?;
        let Some(scroll) = scroll_event(event) else { return pointer_event(event) };
        let total = REST.load(Ordering::Relaxed) + scroll.dy;
        REST.store(total % SCROLL_NOTCH, Ordering::Relaxed);
        if total / SCROLL_NOTCH != 0 {
            let notches = (total / SCROLL_NOTCH) as i8; // 1回の量は 2047 まで
            return Some(Pointer { kind: PointerKind::Wheel(notches), x: scroll.x, y: scroll.y, left: false, right: false });
        }
    }
}

/// ホイール 1 目盛りにするスクロールの量（論理座標）
pub const SCROLL_NOTCH: i32 = 60;

/// トラックパッドのスクロール。量は論理座標で、右・下の中身を見る向きが正
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Scroll {
    pub dx: i32,
    pub dy: i32,
    pub x: i64,
    pub y: i64,
    pub phase: ScrollPhase,
}

/// スクロールが、指の動きのどこで起きたか
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScrollPhase {
    Inertia, // 指が離れた後の慣性
    Start,   // 2本指で動かし始めた
    Move,    // 続けて動かしている
}

/// ポインタのイベントを、カーネルが渡す値のまま受け取ります。`scroll_event` か `pointer_event` で読みます。
pub fn poll_pointer_event() -> Option<u64> {
    Some(syscall(POLL_POINTER, [0; 6])).filter(|&event| event != 0 && event != ERROR)
}

pub fn scroll_event(event: u64) -> Option<Scroll> {
    let part = |shift: u32| (event << (52 - shift)) as i64 >> 52;
    let phase = match event >> 32 & 0xF {
        1 => ScrollPhase::Start,
        2 => ScrollPhase::Move,
        _ => ScrollPhase::Inertia,
    };
    (event >> 48 & 0xF == 6).then(|| Scroll { dx: part(36) as i32, dy: part(52) as i32, x: (event >> 16) as i16 as i64, y: event as i16 as i64, phase })
}

/// カーネルが渡すポインタのイベント（POLL_POINTER の値）を読みます。
pub fn pointer_event(event: u64) -> Option<Pointer> {
    let button = if event >> 40 & 2 != 0 { MouseButton::Right } else { MouseButton::Left };
    Some(Pointer {
        kind: match event >> 48 {
            1 => PointerKind::Move,
            2 => PointerKind::Down(button),
            3 => PointerKind::Up(button),
            4 => PointerKind::Wheel((event >> 40) as i8),
            5 => PointerKind::Leave,
            _ => return None,
        },
        x: (event >> 16) as i16 as i64,
        y: event as i16 as i64,
        left: event >> 32 & 1 != 0,
        right: event >> 32 & 2 != 0,
    })
}

/// マウスポインターを隠し、動いた量を `poll_motion` で受け取ります。前面のウィンドウでなければ false。
/// 別のウィンドウやメニューに移ると、自動で解除されます。
pub fn lock_pointer() -> bool {
    syscall(LOCK_POINTER, [1, 0, 0, 0, 0, 0]) == 0
}

pub fn unlock_pointer() {
    syscall(LOCK_POINTER, [0; 6]);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Motion {
    // 前に呼んでから動いた量。右と下が正
    pub dx: i32,
    pub dy: i32,
    pub left: bool, // 押されている
    pub right: bool,
    pub left_pressed: bool, // 前に呼んでから押された（もう離していても true）
    pub right_pressed: bool,
    pub wheel: i32, // 前に呼んでからホイールを回した量。手前が正
}

/// `lock_pointer` している間のマウスの動き。解除されていれば None。
pub fn poll_motion() -> Option<Motion> {
    let motion = ok(syscall(POLL_MOTION, [0; 6]))?;
    let bit = |n: u32| motion >> n & 1 != 0;
    Some(Motion {
        dx: (motion >> 16) as i16 as i32,
        dy: motion as i16 as i32,
        left: bit(32),
        right: bit(33),
        left_pressed: bit(40),
        right_pressed: bit(41),
        wheel: (motion >> 48) as i8 as i32,
    })
}

/// ウィンドウを閉じる要求をアプリで扱うよう登録し、保留中の要求を受け取る。
pub fn poll_close_request() -> bool {
    syscall(POLL_CLOSE_REQUEST, [0; 6]) == 1
}

fn ok(result: u64) -> Option<u64> {
    if result == ERROR { None } else { Some(result) }
}

// 名前（example.com）から IPv4 アドレスを調べる
pub fn dns_resolve(name: &[u8]) -> Option<[u8; 4]> {
    dns_resolve_with_error(name).ok()
}

pub fn dns_resolve_with_error(name: &[u8]) -> Result<[u8; 4], &'static str> {
    dns_answer(name, false).unwrap_or(Err("DNS failed"))
}

// 待たずに調べる。まだ分からなければ None（同じ名前で呼び直す）
pub fn dns_try_resolve(name: &[u8]) -> Option<Result<[u8; 4], &'static str>> {
    dns_answer(name, true)
}

fn dns_answer(name: &[u8], no_wait: bool) -> Option<Result<[u8; 4], &'static str>> {
    let mut args = [name.as_ptr() as u64, name.len() as u64, 2, 1, no_wait as u64, 0];
    let mut result = syscall(DNS_RESOLVE, args);
    if result == ERROR {
        args[2] = 1; // DHCP の詳細コードに未対応のカーネル用
        result = syscall(DNS_RESOLVE, args);
    }
    if result == NOT_YET {
        return None;
    }
    Some(match result {
        0..=0xFFFF_FFFF => Ok((result as u32).to_be_bytes()),
        0x1_0000_0000 => Err("No supported Ethernet device"),
        0x1_0000_0001 => Err("Ethernet link down"),
        0x1_0000_0002 => Err("DHCP failed"),
        0x1_0000_0003 => Err("No DNS server from DHCP"),
        0x1_0000_0004 => Err("DHCP: could not queue packet"),
        0x1_0000_0005 => Err("DHCP: no address offer"),
        0x1_0000_0006 => Err("DHCP: no lease confirmation"),
        0x1_0000_0007 => Err("DHCP: lease rejected"),
        0x1_0000_0009 => Err("DHCP: no good Ethernet TX"),
        0x1_0000_000A => Err("DHCP: TX seen, no good Ethernet RX"),
        0x1_0000_000B => Err("DHCP: invalid address offer"),
        0x1_0000_000C => Err("DHCP: TX/RX seen, no address offer"),
        _ => Err("DNS failed"),
    })
}

// TCP でつなぐ。返ってくる番号を tcp_send などに渡す
pub fn tcp_connect(ip: [u8; 4], port: u16) -> Option<u64> {
    ok(syscall(TCP_CONNECT, [u32::from_be_bytes(ip) as u64, port as u64, 0, 0, 0, 0]))
}

// つなぎ始めて、待たずに戻る。tcp_connected が Some(true) になるまで、tcp_try_send は 0、tcp_try_recv は NotYet を返す。
// つながらなくても tcp_close で閉じる
pub fn tcp_start(ip: [u8; 4], port: u16) -> Option<u64> {
    ok(syscall(TCP_CONNECT, [u32::from_be_bytes(ip) as u64, port as u64, 1, 0, 0, 0]))
}

// つながったか。まだなら None、つながらなかったか切れたら Some(false)
pub fn tcp_connected(handle: u64) -> Option<bool> {
    match syscall(TCP_SEND, [handle, 0, 0, 1, 0, 0]) {
        NOT_YET => None,
        result => Some(result != ERROR),
    }
}

pub fn tcp_send(handle: u64, data: &[u8]) -> Option<usize> {
    ok(syscall(TCP_SEND, [handle, data.as_ptr() as u64, data.len() as u64, 0, 0, 0])).map(|n| n as usize)
}

// 待たずに、送れる分だけ渡す。渡した量を返す（今は渡せなければ 0）。切れていたら None
pub fn tcp_try_send(handle: u64, data: &[u8]) -> Option<usize> {
    match syscall(TCP_SEND, [handle, data.as_ptr() as u64, data.len() as u64, 1, 0, 0]) {
        ERROR => None,
        NOT_YET => Some(0), // つながる前に、空のデータを渡した
        n => Some(n as usize),
    }
}

// 届いた分を buf に受け取る。Some(0) は相手が送り終わった
pub fn tcp_recv(handle: u64, buf: &mut [u8]) -> Option<usize> {
    ok(syscall(TCP_RECV, [handle, buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0])).map(|n| n as usize)
}

// tcp_try_recv の結果
pub enum TcpRecv {
    Data(usize), // buf に受け取った量
    NotYet,      // まだ届いていない
    End,         // 相手が送り終わった
    Closed,      // 切れた
}

// 待たずに、届いている分だけ buf に受け取る
pub fn tcp_try_recv(handle: u64, buf: &mut [u8]) -> TcpRecv {
    match syscall(TCP_RECV, [handle, buf.as_mut_ptr() as u64, buf.len() as u64, 1, 0, 0]) {
        ERROR => TcpRecv::Closed,
        NOT_YET => TcpRecv::NotYet,
        0 => TcpRecv::End,
        n => TcpRecv::Data(n as usize),
    }
}

// 待たずに戻る。渡したデータの残りは、閉じた後もカーネルが送る
pub fn tcp_close(handle: u64) {
    syscall(TCP_CLOSE, [handle, 0, 0, 0, 0, 0]);
}

// アプリが描ける範囲の (幅, 高さ)
pub fn screen_size() -> (u64, u64) {
    let size = syscall(SCREEN_SIZE, [0; 6]);
    (size >> 32, size & 0xFFFF_FFFF)
}

// ウィンドウの (幅, 高さ)（枠を含む）。ウィンドウがなければ None
pub fn window_size() -> Option<(u64, u64)> {
    ok(syscall(WINDOW_SIZE, [0; 6])).map(|size| (size >> 32, size & 0xFFFF_FFFF))
}

// ウィンドウの大きさ（枠を含む）を変える。画面に収めた大きさを返す。アプリは screen_size で新しい大きさを知る
pub fn resize_window(width: u64, height: u64) -> Option<(u64, u64)> {
    ok(syscall(RESIZE_WINDOW, [width, height, 0, 0, 0, 0])).map(|size| (size >> 32, size & 0xFFFF_FFFF))
}

// 枠もバーもない全画面にするか、元のウィンドウに戻す。前面にいなければ false。アプリは screen_size で新しい大きさを知る。
// 別のウィンドウやスタートメニューが前に出ると、元のウィンドウに戻る
pub fn set_fullscreen(on: bool) -> bool {
    syscall(FULLSCREEN, [on as u64, 0, 0, 0, 0, 0]) == 0
}

// 今、全画面で出ているか
pub fn fullscreen() -> bool {
    const STATE: u64 = 2;
    syscall(FULLSCREEN, [STATE, 0, 0, 0, 0, 0]) == 1
}

// 今の日時（1970年1月1日 0時からの秒）
pub fn time() -> u64 {
    #[cfg(not(feature = "host"))]
    if let Some((ns, _, epoch)) = unsafe { *(&raw const CLOCK) } {
        return epoch + ns / 1_000_000_000;
    }
    syscall(TIME, [0; 6])
}

// 時計やタイムゾーンが変わるたびに変わる番号
pub fn clock_revision() -> u64 {
    syscall(TIME, [1, 0, 0, 0, 0, 0])
}

// 時計を合わせる（1970年1月1日 0時からの秒。2000年から2099年まで）
pub fn set_time(seconds: u64) -> Option<()> {
    ok(syscall(SET_TIME, [seconds, 0, 0, 0, 0, 0]))?;
    #[cfg(not(feature = "host"))]
    if let Some((ns, _, epoch)) = unsafe { (*(&raw mut CLOCK)).as_mut() } {
        *epoch = seconds - *ns / 1_000_000_000;
    }
    Some(())
}

// NTP サーバーに今の時刻（1970年からの ms）を聞く。待たずに戻り、まだ分からなければ None（同じ名前で呼び直す）
pub fn network_time(server: &str) -> Option<Option<u64>> {
    match syscall(NETWORK_TIME, [server.as_ptr() as u64, server.len() as u64, 0, 0, 0, 0]) {
        NOT_YET => None,
        time => Some(ok(time)),
    }
}

pub const SERVICES_MAX: usize = 16 << 10;
pub const QUESTIONS_MAX: usize = 1024;

// LAN のサービスを探す。questions は DNS の質問（名前、種類、クラス）の並び。待たずに戻り、探している間は None（同じ質問で呼び直す）
// 届いた返事は、[送り主の IP アドレス（4 バイト）, 長さ（u16）, DNS のメッセージ] の並びで buf に入り、そのバイト数を返す
pub fn find_services(questions: &[u8], buf: &mut [u8; SERVICES_MAX]) -> Option<Option<usize>> {
    match syscall(FIND_SERVICES, [questions.as_ptr() as u64, questions.len() as u64, buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0]) {
        NOT_YET => None,
        size => Some(ok(size).map(|size| size as usize)),
    }
}

// 乱数の種になる値（そのままでは偏りがあるので、ハッシュに通してから使う）
pub fn entropy(buf: &mut [u8; 256]) {
    syscall(ENTROPY, [buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0, 0]);
}

/// カーネルがユーザーに確認してから、システムログを buf に写す。戻り値は写したバイト数。
pub fn read_system_log(buf: &mut [u8]) -> Option<usize> {
    ok(syscall(READ_SYSTEM_LOG, [buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0, 0])).map(|size| size as usize)
}

/// ユーザーの確認後、buf に入る最新のシステムコール記録を古い順に写す。
/// 1件は改行で終わる。戻り値は写したバイト数。
pub fn read_syscall_log(buf: &mut [u8]) -> Option<usize> {
    ok(syscall(READ_SYSCALL_LOG, [buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0, 0])).map(|size| size as usize)
}

/// 署名付きの更新パッケージを確かめて入れ、再起動する。戻ったら 1: 検証失敗、2: 取り消し、3: 書き込み失敗
pub fn apply_update(package: &[u8]) -> u64 {
    syscall(APPLY_UPDATE, [package.as_ptr() as u64, package.len() as u64, 0, 0, 0, 0])
}

/// インストーラーで再起動する。戻ったら 1: インストーラーがない、2: 印を書けなかった
pub fn restart_installer() -> u64 {
    syscall(RESTART_INSTALLER, [0; 6])
}

pub enum Power {
    Shutdown = 0,
    Restart = 1,
}

pub fn power(kind: Power) -> ! {
    syscall(POWER, [kind as u64, 0, 0, 0, 0, 0]);
    loop {}
}

/// スリープする。すぐに戻り、そのあと復帰するまで止まる
pub fn sleep_computer() {
    syscall(POWER, [2, 0, 0, 0, 0, 0]);
}

// ヒープを bytes だけ伸ばす。新しく使えるようになった場所の先頭を返す
pub fn grow(bytes: usize) -> Option<usize> {
    ok(syscall(GROW, [bytes as u64, 0, 0, 0, 0, 0])).map(|addr| addr as usize)
}

// mmap（匿名）と同じ。bytes をページ単位で予約して、先頭を返す。0 で埋まっていて、さわるまでページは来ない
pub fn reserve(bytes: usize) -> Option<usize> {
    ok(syscall(RESERVE, [bytes as u64, 0, 0, 0, 0, 0])).map(|addr| addr as usize)
}

// munmap と同じ。予約した範囲（ページ境界から。一部でもよい）を手放して、ページを返す
pub fn release(addr: usize, bytes: usize) -> bool {
    ok(syscall(RELEASE, [addr as u64, bytes as u64, 0, 0, 0, 0])).is_some()
}

// madvise(DONTNEED) と同じ。ページだけ返して予約は残す。次にさわると 0 で埋まった新しいページが来る
pub fn discard(addr: usize, bytes: usize) -> bool {
    ok(syscall(DISCARD, [addr as u64, bytes as u64, 0, 0, 0, 0])).is_some()
}

// ヒープと予約の中で、いまページを持っている量（byte）
pub fn resident() -> usize {
    syscall(RESIDENT, [0; 6]) as usize * 4096
}

// ファイル。道すじは USB メモリのルートから（"memo/a.txt"）。名前は 255 文字（UTF-16）、道すじは 1024 バイトまで

fn with_path(number: u64, path: &str, addr: u64, len: usize) -> Option<u64> {
    ok(syscall(number, [path.as_ptr() as u64, path.len() as u64, addr, len as u64, 0, 0]))
}

// buf に入るだけ読む。ファイルの大きさを返す（buf より大きければ、途中までしか読んでいない）
pub fn read_file(path: &str, buf: &mut [u8]) -> Option<usize> {
    with_path(READ_FILE, path, buf.as_mut_ptr() as u64, buf.len()).map(|size| size as usize)
}

// ファイルの offset から buf に入るだけ読んで、読んだ長さを返す。カーネルが対応していなければ None
pub fn read_file_at(path: &str, offset: usize, buf: &mut [u8]) -> Option<usize> {
    ok(syscall(READ_FILE_AT, [path.as_ptr() as u64, path.len() as u64, buf.as_mut_ptr() as u64, buf.len() as u64, offset as u64, 0]))
        .map(|size| size as usize)
}

// ファイルの中身を data にする。なければ作る
pub fn write_file(path: &str, data: &[u8]) -> Option<()> {
    with_path(WRITE_FILE, path, data.as_ptr() as u64, data.len()).map(|_| ())
}

// ファイルの後ろに data を書き足す。ファイルがなければ None
pub fn append_file(path: &str, data: &[u8]) -> Option<()> {
    with_path(APPEND_FILE, path, data.as_ptr() as u64, data.len()).map(|_| ())
}

// ファイルか、空のディレクトリを消す
pub fn delete(path: &str) -> Option<()> {
    with_path(DELETE_FILE, path, 0, 0).map(|_| ())
}

// ファイルを to に移す。to にファイルがあれば置き換える。同じ USB メモリの中だけ
pub fn rename(from: &str, to: &str) -> Option<()> {
    with_path(RENAME_FILE, from, to.as_ptr() as u64, to.len()).map(|_| ())
}

pub fn create_dir(path: &str) -> Option<()> {
    with_path(CREATE_DIR, path, 0, 0).map(|_| ())
}

// data を apps/<name> に置く。apps/ はほかの方法では書けない。カーネルがユーザーに確かめる（画面のあるときだけ）
pub fn install_app(name: &str, data: &[u8]) -> Option<()> {
    with_path(INSTALL_APP, name, data.as_ptr() as u64, data.len()).map(|_| ())
}

// apps/<name> を消す。カーネルがユーザーに確かめる（画面のあるときだけ）
pub fn remove_app(name: &str) -> Option<()> {
    with_path(REMOVE_APP, name, 0, 0).map(|_| ())
}

pub struct DirEntry<'a> {
    pub name: &'a str,
    pub dir: bool,
}

// ディレクトリの中身（buf に入るだけ）
pub fn read_dir<'a>(path: &str, buf: &'a mut [u8]) -> Option<impl Iterator<Item = DirEntry<'a>>> {
    let len = with_path(READ_DIR, path, buf.as_mut_ptr() as u64, buf.len())? as usize;
    let list: &'a [u8] = &buf[..len.min(buf.len())];
    Some(list.split(|&c| c == b'\n').filter_map(|line| {
        let (name, dir) = match line.strip_suffix(b"/") {
            Some(name) => (name, true),
            None => (line, false),
        };
        let name = core::str::from_utf8(name).ok().filter(|name| !name.is_empty())?;
        Some(DirEntry { name, dir })
    }))
}

// 画面の設定

#[derive(Clone, Copy, Eq, PartialEq)]
#[repr(C)]
pub struct Resolution {
    pub width: u16,
    pub height: u16,
}

// 今の (解像度, 倍率（%）)
pub fn display() -> (Resolution, usize) {
    let display = syscall(DISPLAY, [0; 6]);
    (Resolution { width: (display >> 16) as u16, height: display as u16 }, (display >> 32) as usize)
}

// 選べる解像度（buf に入るだけ）
pub fn resolutions(buf: &mut [Resolution]) -> &[Resolution] {
    let count = ok(syscall(RESOLUTIONS, [buf.as_mut_ptr() as u64, size_of_val(buf) as u64, 0, 0, 0, 0])).unwrap_or(0);
    &buf[..count as usize]
}

// system/config/display.ini（width・height・scale）を読み直して、そのとおりの画面にする
pub fn apply_display() -> Option<()> {
    display_settings(false)
}

// boot なら、QEMU のネイティブモードがあればそちらにする（起動したときの設定）
fn display_settings(boot: bool) -> Option<()> {
    let mut buf = [0; 256];
    let text = read_config("system/config/display.ini", &mut buf)?;
    let number = |key| config_value(text, key)?.parse::<u64>().ok();
    let scale = number("scale").or_else(|| (number("hidpi") == Some(1)).then_some(200)).unwrap_or(100); // hidpi=1 は前の書き方
    ok(syscall(SET_DISPLAY, [number("width")?, number("height")?, scale, boot as u64, 0, 0])).map(|_| ())
}

// system/config/wallpaper.bmp をデスクトップの背景にする（なければ単色）
// ファイルや背景が書き換えられるたびに変わる数。見た目を作り直すかを調べる
pub fn revision() -> u64 {
    syscall(REVISION, [0; 6])
}

pub fn apply_wallpaper() -> Option<()> {
    ok(syscall(APPLY_WALLPAPER, [0; 6])).map(|_| ())
}

// 言語

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Language {
    English,
    Japanese,
}

// システムの設定言語
pub fn language() -> Language {
    match syscall(LANGUAGE, [0; 6]) {
        1 => Language::Japanese,
        _ => Language::English,
    }
}

// 設定言語の方を返す
pub fn tr<'a>(en: &'a str, ja: &'a str) -> &'a str {
    match language() {
        Language::English => en,
        Language::Japanese => ja,
    }
}

// system/config/language.ini（language=en か language=ja）を読み直して、そのとおりの言語にする
pub fn apply_language() -> Option<()> {
    let mut buf = [0; 64];
    let language = match config_value(read_config("system/config/language.ini", &mut buf)?, "language")? {
        "en" => Language::English,
        "ja" => Language::Japanese,
        _ => return None,
    };
    ok(syscall(SET_LANGUAGE, [language as u64, 0, 0, 0, 0, 0])).map(|_| ())
}

// アプリをすべて終わらせて、シェルを起動し直す（このアプリも終わる）。言語や画面の倍率を変えたあとに呼ぶ
pub fn restart_shell() {
    syscall(RESTART_SHELL, [0; 6]);
}

// 今のタイムゾーンの名前（Asia/Tokyo など。設定がなければ空）。buf に書いて返す
pub fn timezone(buf: &mut [u8]) -> Option<&str> {
    let len = ok(syscall(TIMEZONE, [buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0, 0]))? as usize;
    core::str::from_utf8(buf.get(..len)?).ok()
}

// system/config/timezone.ini（timezone=Asia/Tokyo）を読み直して、そのとおりのタイムゾーンにする（なければ UTC）
pub fn apply_timezone() -> Option<()> {
    let mut buf = [0; 256];
    let text = read_config("system/config/timezone.ini", &mut buf).unwrap_or("");
    let name = config_value(text, "timezone").unwrap_or("");
    ok(syscall(SET_TIMEZONE, [name.as_ptr() as u64, name.len() as u64, 0, 0, 0, 0])).map(|_| ())
}

// 無線LANの様子と、見つけたネットワーク
pub struct WifiStatus<'a> {
    pub state: &'a str,      // none（機器がない） off（設定がない） connecting connected failed
    pub error: &'a str,      // つなげなかった理由: firmware notFound password device
    pub ssid: &'a str,       // 設定にあるネットワーク
    pub scanning: bool,
    pub scan_error: &'a str, // 探せなかった理由
    networks: &'a str,
}

pub struct Network<'a> {
    pub ssid: &'a str,
    pub signal: i32,       // dBm
    pub security: &'a str, // open password unsupported
}

pub const WIFI_STATUS_MAX: usize = 2048;

pub fn wifi_status(buf: &mut [u8; WIFI_STATUS_MAX]) -> Option<WifiStatus<'_>> {
    let len = ok(syscall(WIFI_STATUS, [buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0, 0]))? as usize;
    let mut lines = core::str::from_utf8(buf.get(..len)?).ok()?.splitn(6, '\n');
    let mut next = || lines.next().unwrap_or("");
    Some(WifiStatus { state: next(), error: next(), ssid: next(), scanning: next() == "1", scan_error: next(), networks: next() })
}

impl<'a> WifiStatus<'a> {
    // 強い順
    pub fn networks(&self) -> impl Iterator<Item = Network<'a>> {
        self.networks.lines().filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            Some(Network { signal: -parts.next()?.parse().ok()?, security: parts.next()?, ssid: parts.next()? })
        })
    }
}

// まわりのネットワークを探し始める（結果は wifi_status に出る）
pub fn wifi_scan() -> Option<()> {
    ok(syscall(WIFI_SCAN, [0; 6])).map(|_| ())
}

// system/config/wifi.ini（ssid と password）を読み直して、そのネットワークにつなぎ始める（なければ切る）
pub fn apply_wifi() -> Option<()> {
    let mut buf = [0; 256];
    let text = read_config("system/config/wifi.ini", &mut buf).unwrap_or("");
    // 値の前後の空白も値に含める（パスワードなど）
    let exact = |key: &str| text.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix('='));
    let ssid = exact("ssid").unwrap_or("");
    let password = exact("password").unwrap_or("");
    let args = [ssid.as_ptr() as u64, ssid.len() as u64, password.as_ptr() as u64, password.len() as u64, 0, 0];
    ok(syscall(SET_WIFI, args)).map(|_| ())
}

// 設定ファイル（system/config/ の「key=値」を1行ずつ書いたファイル）の中身から、key の値を取り出す
pub fn config_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|line| Some(line.trim().strip_prefix(key)?.trim_start().strip_prefix('=')?.trim()))
}

// 設定ファイルを buf に入るだけ読む
fn read_config<'a>(path: &str, buf: &'a mut [u8]) -> Option<&'a str> {
    let len = read_file(path, buf)?.min(buf.len());
    core::str::from_utf8(&buf[..len]).ok()
}

// system/config/ の設定を読んで、カーネルに渡す。シェルが画面を作る前に呼ぶ
pub fn apply_settings() {
    let _ = apply_language();
    let _ = apply_timezone();
    apply_ime();
    let _ = display_settings(true);
    let mut buf = [0; 64];
    if let Some(level) = read_config("system/config/audio.ini", &mut buf).and_then(|text| config_value(text, "volume")?.parse().ok()) {
        syscall(SET_VOLUME, [level, 0, 0, 0, 0, 0]);
    }
    let _ = apply_touchpad();
    let _ = apply_keyboard();
    if read_config("system/config/wifi.ini", &mut buf).is_some_and(|text| !text.trim().is_empty()) {
        let _ = apply_wifi(); // 機器がなければ失敗するので、設定のあるときだけ
    }
}

// 動いているアプリとサービス

#[derive(Clone, Copy)]
pub struct Process {
    pub id: u16,              // タスクの番号
    pub service: bool,        // コネクタ経由で起動した、画面を持たないアプリ
    pub foreground: bool,     // 画面とキーボードを使っている
    pub waiting: bool,        // 呼んだコネクタの返事を待っている
    pub caller: Option<u16>,  // サービスを呼んだタスクの番号（0 はホーム）
    pub heap_kb: u32,
    pub permissions: u8,      // Permission を足したもの
    name: [u8; 24],
}

impl Process {
    pub const EMPTY: Process = Process { id: 0, service: false, foreground: false, waiting: false, caller: None, heap_kb: 0, permissions: 0, name: [0; 24] };

    pub fn name(&self) -> &str {
        let len = self.name.iter().position(|&c| c == 0).unwrap_or(self.name.len());
        core::str::from_utf8(&self.name[..len]).unwrap_or("?")
    }

    pub fn has(&self, permission: Permission) -> bool {
        self.permissions & permission as u8 != 0
    }
}

// buf に入るだけ書いて、その分を返す
pub fn processes(buf: &mut [Process]) -> &[Process] {
    let mut raw = [0u8; 40 * 16];
    let max = buf.len().min(16);
    let count = ok(syscall(PROCESSES, [raw.as_mut_ptr() as u64, (max * 40) as u64, 0, 0, 0, 0])).unwrap_or(0) as usize;
    for (slot, bytes) in buf.iter_mut().zip(raw.chunks_exact(40)).take(count) {
        *slot = Process {
            id: u16::from_le_bytes([bytes[0], bytes[33]]),
            service: bytes[1] == 1,
            foreground: bytes[2] == 1,
            waiting: bytes[2] == 2,
            caller: Some(u16::from_le_bytes([bytes[3], bytes[34]])).filter(|&caller| caller != 0xFFFF),
            heap_kb: u32::from_le_bytes(bytes[4..8].try_into().unwrap()),
            permissions: bytes[32],
            name: bytes[8..32].try_into().unwrap(),
        };
    }
    &buf[..count]
}

// タスクを終わらせる
pub fn kill(id: u16) -> bool {
    interactive() && ok(syscall(KILL, [u64::from(id), 0, 0, 0, 0, 0])).is_some()
}

// メモリの (使用中, 全体) のバイト数
pub fn memory() -> (u64, u64) {
    let pages = syscall(MEMORY, [0; 6]);
    ((pages >> 32) * 4096, (pages & 0xFFFF_FFFF) * 4096)
}

// ディスクの (使用中, 全体) のバイト数。初めて呼ぶときは空きを数えるので時間がかかる
pub fn disk_usage() -> Option<(u64, u64)> {
    let sectors = syscall(DISK_USAGE, [0; 6]);
    (sectors != ERROR).then_some(((sectors >> 32) * 512, (sectors & 0xFFFF_FFFF) * 512))
}

// CPU の名前・USB のコントローラ・音源の名前・LAN の機器の名前・IP アドレス・ビルド番号・バージョン（わからないものは空）
pub struct SystemInfo<'a> {
    pub cpu: &'a str,
    pub usb: &'a str,
    pub sound: &'a str,
    pub network: &'a str,
    pub ip: &'a str,
    pub build: &'a str, // YYMMDDHHMM
    pub version: &'a str, // リリースのバージョン（1.0 など）。リリース以外は空
}

pub fn system_info(buf: &mut [u8; 256]) -> SystemInfo<'_> {
    let len = ok(syscall(SYSTEM_INFO, [buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0, 0])).unwrap_or(0) as usize;
    let text = core::str::from_utf8(&buf[..len.min(buf.len())]).unwrap_or("");
    let mut lines = text.split('\n');
    let mut next = || lines.next().unwrap_or("");
    SystemInfo { cpu: next(), usb: next(), sound: next(), network: next(), ip: next(), build: next(), version: next() }
}

// かな漢字変換の辞書から、reading の index 番目の候補を word に写して、その長さを返す。なければ None。
// 送りがなのある語の reading は、送りがなの最初のローマ字で終わる（おくr → 送）
pub fn dictionary(reading: &[u8], index: usize, word: &mut [u8]) -> Option<usize> {
    let found = dictionary::lookup(reading, index).filter(|found| found.len() <= word.len())?;
    word[..found.len()].copy_from_slice(found);
    Some(found.len())
}

// 日本語入力
pub fn new_ime() -> ime::Ime {
    ime::Ime::new(dictionary, convert_sentence, dictionary::prepare, dictionary::ready)
}

pub(crate) fn convert_sentence(context: &[u8], reading: &[u8], after: &[u8], request: u64, out: &mut [u8]) -> Option<usize> {
    use ime::protocol::MAX_READING;
    if reading.is_empty() || reading.len() > MAX_READING {
        return None;
    }
    dictionary::convert(context, reading, after, request, out)
}

// 日本語入力の設定（system/config/ime.ini の toggle）を読み直し、ユーザー辞書（system/config/userdict.txt）を読み直させる
pub fn apply_ime() {
    let mut buf = [0; 64];
    let toggle = match read_config("system/config/ime.ini", &mut buf).and_then(|text| config_value(text, "toggle")) {
        Some("grave") => 1,
        Some("ctrl+space") => 2,
        Some("shift+space") => 3,
        Some("capslock") => 4,
        _ => 0, // Alt+`
    };
    syscall(SET_IME, [toggle, 0, 0, 0, 0, 0]);
}

// 画面に直接描く

// アプリが画素を直接書ける画面。借りた後は rect や print もここに描かれ、どれも present するまで画面には出ない
pub struct Surface {
    pixels: *mut u32,
    pub width: usize,  // 画素数（screen_size に倍率を掛けたもの）
    pub height: usize,
    pub stride: usize, // 1行の画素数（width 以上）
    pub scale: usize,  // 倍率（%）
    memory: bool,      // Surface::memory で作った
}

impl Surface {
    // メモリの上の画素（width × height。stride は width）を面にする。カーネルに出さず、present は何もしない。
    // pixels は面を使い終わるまで動かさない
    pub fn memory(pixels: &mut [u32], width: usize, height: usize, scale: usize) -> Surface {
        assert!(pixels.len() >= width * height);
        Surface { pixels: pixels.as_mut_ptr(), width, height, stride: width, scale, memory: true }
    }

    // 座標 v の画素の位置（rect や print と同じ丸め方）
    pub fn px(&self, v: usize) -> usize {
        v * self.scale / 100
    }

    // 画素（0x00RRGGBB）。左上から横に stride 個ずつ並ぶ（そのうち左の width 個が画面）
    pub fn pixels(&mut self) -> &mut [u32] {
        unsafe { core::slice::from_raw_parts_mut(self.pixels, self.stride * self.height) }
    }

    // (x, y) から width × height 画素を画面に出す。画面の大きさが変わっていたら false（surface で借り直す）
    pub fn present(&self, x: usize, y: usize, width: usize, height: usize) -> bool {
        if self.memory {
            return true;
        }
        syscall(PRESENT, [x as u64, y as u64, width as u64, height as u64, 0, 0]) == 0
    }
}

/// 開発用のコンピューターで動かしている（apprun）。子のタスクは作れない
pub const HOST: bool = cfg!(feature = "host");

// 子のタスク。窓を持たず、親の窓の一部に絵を出す（surface に描いて present すると、親が決めた場所に出る）。
// 親と子は send・receive で知らせを送り合う。親から見た子は spawn_child が返す番号、子から見た親は 0

/// 動いているアプリと同じものを、子のタスクとして起動します。子の番号を返します。
pub fn spawn_child(argument: &str) -> Option<u64> {
    ok(syscall(SPAWN_CHILD, [argument.as_ptr() as u64, argument.len() as u64, 0, 0, 0, 0]))
}

/// 子の絵を出す場所を決めます。rects[0] が場所、後ろは親が手前に出すもの（画素。x・y・幅・高さ）。空なら出しません。
pub fn place_child(child: u64, rects: &[[u32; 4]]) -> bool {
    ok(syscall(PLACE_CHILD, [child, rects.as_ptr() as u64, rects.len() as u64, 0, 0, 0])).is_some()
}

/// 知らせを送ります。相手の受け取りが追いついていなければ false。
pub fn send(to: u64, data: &[u8]) -> bool {
    ok(syscall(SEND, [to, data.as_ptr() as u64, data.len() as u64, 0, 0, 0])).is_some()
}

pub enum Received {
    Message(usize), // buf に入るだけ写した。数は全体の長さ
    Gone,           // 子が終わった
}

/// 届いた知らせを 1 つ受け取ります。
pub fn receive(from: u64, buf: &mut [u8]) -> Option<Received> {
    match syscall(RECEIVE, [from, buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0]) {
        ERROR | NOT_YET => None,
        GONE => Some(Received::Gone),
        size => Some(Received::Message(size as usize)),
    }
}

/// キーを渡す先を子にします（0 なら自分）。
pub fn focus_child(child: u64) -> bool {
    ok(syscall(CHILD_FOCUS, [child, 0, 0, 0, 0, 0])).is_some()
}

/// 子のタスクなら、親の番号。
pub fn parent() -> Option<u64> {
    ok(syscall(PARENT, [0; 6]))
}

const NOT_YET: u64 = u64::MAX - 1;
const GONE: u64 = u64::MAX - 2;

pub fn surface() -> Option<Surface> {
    let mut info = [0u64; 5];
    ok(syscall(SURFACE, [info.as_mut_ptr() as u64, 0, 0, 0, 0, 0]))?;
    Some(Surface { pixels: info[0] as *mut u32, width: info[1] as usize, height: info[2] as usize, stride: info[4] as usize, scale: info[3] as usize, memory: false })
}

// 音。48kHz・16bit・ステレオ（1サンプル 4byte）で渡す。同時に鳴らせるのは1つのアプリだけ

pub const AUDIO_RATE: usize = 48_000;

// まだ鳴っていない音の後ろに足す。足せた量（byte。いっぱいなら data より少ない）を返す。音源がなければ None
pub fn audio_write(data: &[u8]) -> Option<usize> {
    if !interactive() {
        return None;
    }
    ok(syscall(AUDIO_WRITE, [data.as_ptr() as u64, data.len() as u64, 0, 0, 0, 0])).map(|bytes| bytes as usize)
}

// まだ鳴っていない音の量（byte）
pub fn audio_queued() -> Option<usize> {
    ok(syscall(AUDIO_QUEUED, [0; 6])).map(|bytes| bytes as usize)
}

// まだ鳴っていない音を捨てて、すぐに静かにする。捨てた量（byte）を返す
pub fn audio_stop() -> Option<usize> {
    if !interactive() {
        return None;
    }
    ok(syscall(AUDIO_STOP, [0; 6])).map(|bytes| bytes as usize)
}

// 音量の (今の値, 最大の値)。0 は無音
pub fn volume() -> (usize, usize) {
    let volume = syscall(VOLUME, [0; 6]) as usize;
    (volume & 0xFF, volume >> 8 & 0xFF)
}

// 消音しているか
pub fn muted() -> bool {
    syscall(VOLUME, [0; 6]) >> 17 & 1 != 0
}

// 本体が音量を持つ機種（音量キーは本体が受け持つ。音量は書いておかない）
pub fn hardware_volume() -> bool {
    syscall(VOLUME, [0; 6]) >> 16 & 1 != 0
}

// 音量を変える
pub fn set_volume(level: usize) {
    syscall(SET_VOLUME, [level as u64, 0, 0, 0, 0, 0]);
}

// 今の音量を system/config/audio.ini に書く（次の起動でも同じ音量にする）。書いてあるものと同じなら何もしない
pub fn save_volume() -> Option<()> {
    const PATH: &str = "system/config/audio.ini";
    let mut buf = [0; 64];
    let saved = read_config(PATH, &mut buf).and_then(|text| config_value(text, "volume")?.parse::<usize>().ok());
    let level = volume().0;
    if saved == Some(level) || hardware_volume() {
        return Some(());
    }
    let digits = [b'0' + (level / 10 % 10) as u8, b'0' + (level % 10) as u8];
    let digits = if level < 10 { &digits[1..] } else { &digits[..] };
    let mut text = [0; 16];
    let len = 7 + digits.len() + 1;
    text[..7].copy_from_slice(b"volume=");
    text[7..len - 1].copy_from_slice(digits);
    text[len - 1] = b'\n';
    create_dir("system"); // すでにあれば何も起きない
    create_dir("system/config");
    write_file(PATH, &text[..len]).map(|_| ())
}

// トラックパッドの設定
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Touchpad {
    pub speed: u8, // ポインターの速さ。1〜max
    pub max: u8,
    pub tap: bool, // タップでクリック
}

const TOUCHPAD_CONFIG: &str = "system/config/touchpad.ini";

// 今の設定。トラックパッドがなければ None
pub fn touchpad() -> Option<Touchpad> {
    let state = syscall(TOUCHPAD, [0; 6]);
    (state != ERROR && state >> 17 & 1 != 0).then_some(Touchpad { speed: state as u8, max: (state >> 8) as u8, tap: state >> 16 & 1 != 0 })
}

// 設定を変えて、system/config/touchpad.ini に書く（次の起動でも同じにする）
pub fn set_touchpad(speed: u8, tap: bool) -> Option<()> {
    let speed = speed.clamp(1, 9);
    ok(syscall(SET_TOUCHPAD, [speed as u64, tap as u64, 0, 0, 0, 0]))?;
    let mut text = *b"speed=0\ntap=0\n";
    text[6] += speed;
    text[12] += tap as u8;
    create_dir("system"); // すでにあれば何も起きない
    create_dir("system/config");
    write_file(TOUCHPAD_CONFIG, &text).map(|_| ())
}

// 書いてある設定をカーネルに渡す（機器はあとから見つかることがある）
fn apply_touchpad() -> Option<()> {
    let mut buf = [0; 64];
    let text = read_config(TOUCHPAD_CONFIG, &mut buf)?;
    let speed = config_value(text, "speed")?.parse::<u8>().ok()?;
    let tap = config_value(text, "tap") != Some("0");
    ok(syscall(SET_TOUCHPAD, [speed as u64, tap as u64, 0, 0, 0, 0])).map(|_| ())
}

// キーボードの設定
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KeyboardSettings {
    pub jis: bool,  // JIS 配列（違えば US 配列）
    pub swap: bool, // Ctrl と Super（Cmd・Windows キー）を入れ替える
}

const KEYBOARD_CONFIG: &str = "system/config/keyboard.ini";

pub fn keyboard_settings() -> KeyboardSettings {
    let state = syscall(KEYBOARD, [0; 6]);
    KeyboardSettings { jis: state & 1 != 0, swap: state >> 1 & 1 != 0 }
}

// 設定を変えて、system/config/keyboard.ini に書く（次の起動でも同じにする）
pub fn set_keyboard(settings: KeyboardSettings) -> Option<()> {
    ok(syscall(SET_KEYBOARD, [settings.jis as u64, settings.swap as u64, 0, 0, 0, 0]))?;
    let text = match (settings.jis, settings.swap) {
        (false, false) => "layout=us\nswap=0\n",
        (false, true) => "layout=us\nswap=1\n",
        (true, false) => "layout=jis\nswap=0\n",
        (true, true) => "layout=jis\nswap=1\n",
    };
    create_dir("system"); // すでにあれば何も起きない
    create_dir("system/config");
    write_file(KEYBOARD_CONFIG, text.as_bytes()).map(|_| ())
}

// 書いてある設定をカーネルに渡す
fn apply_keyboard() -> Option<()> {
    let mut buf = [0; 64];
    let text = read_config(KEYBOARD_CONFIG, &mut buf)?;
    let jis = config_value(text, "layout") == Some("jis");
    let swap = config_value(text, "swap") == Some("1");
    ok(syscall(SET_KEYBOARD, [jis as u64, swap as u64, 0, 0, 0, 0])).map(|_| ())
}

// シェル（デスクトップのアプリ）が使う

// 窓を開いているアプリ（シェルを除く）
pub struct WindowInfo<'a> {
    pub task: usize,
    pub app: &'a str,     // apps/ の名前
    pub foreground: bool,
    pub minimized: bool,
    pub top: bool,        // いちばん手前に見えている
    pub fixed: bool,      // 大きさを変えられない（最大化のボタンは使えない）
    pub maximized: bool,
    pub width: usize,     // 窓の幅（画素。枠を含む）
}

pub fn windows(buf: &mut [u8]) -> impl Iterator<Item = WindowInfo<'_>> {
    let len = ok(syscall(WINDOWS, [buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0, 0])).unwrap_or(0) as usize;
    let text = core::str::from_utf8(&buf[..len.min(buf.len())]).unwrap_or("");
    text.lines().filter_map(|line| {
        let mut parts = line.split('\t');
        let task = parts.next()?.parse().ok()?;
        let app = parts.next()?;
        let flags = parts.next().unwrap_or("");
        let width = parts.next().and_then(|w| w.parse().ok()).unwrap_or(0);
        Some(WindowInfo {
            task,
            app,
            foreground: flags.contains('f'),
            minimized: flags.contains('m'),
            top: flags.contains('t'),
            fixed: flags.contains('x'),
            maximized: flags.contains('M'),
            width,
        })
    })
}

pub enum WindowOp {
    Focus = 0,    // 前に出す（最小化を戻す）。task が 0 ならシェル自身（メニューを開いて、キーを受け取るとき）
    Minimize = 1,
    Close = 2,    // 閉じるように頼む
}

pub fn window(task: usize, op: WindowOp) -> Option<()> {
    ok(syscall(WINDOW, [task as u64, op as u64, 0, 0, 0, 0])).map(|_| ())
}

// 窓の枠の絵（RGBA）。前面用と背面用を縦に並べ、それぞれ上の枠の top 行と下の枠の行。width は窓の幅（画素）
pub fn set_frame(task: usize, rgba: &[u8], width: usize, top: usize) -> Option<()> {
    set_frame_with_target(task, rgba, width, top, 0, 0)
}

pub fn set_frame_with_target(task: usize, rgba: &[u8], width: usize, top: usize, left: u32, span: u32) -> Option<()> {
    let target = left as u64 | ((span as u64) << 32);
    ok(syscall(FRAME, [task as u64, rgba.as_ptr() as u64, rgba.len() as u64, width as u64, top as u64, target])).map(|_| ())
}

// 枠の寸法（論理）とタイトルバーのボタンの絵（RGBA。行は閉じる・最大化・最小化、列は前面・背面・乗った（前面）・乗った（背面）・押した・使えない（前面）・使えない（背面））
pub struct FrameLayout {
    pub title: u8,
    pub edge: u8,
    pub button: (u8, u8),
    pub gap: u8,
    pub right: u8,
    pub top: u8,
    pub radius: u8, // タイトルバーの上の角の丸の半径
}

pub fn set_frame_style(layout: &FrameLayout, rgba: &[u8], width: usize) -> Option<()> {
    set_frame_effects(layout, rgba, width, 0, 0)
}

/// Current display preferences, or the original defaults with an older kernel.
pub fn appearance() -> u8 {
    ok(syscall(APPEARANCE, [0; 6])).unwrap_or(0) as u8
}

pub fn set_frame_effects(layout: &FrameLayout, rgba: &[u8], width: usize, close: u8, effects: u8) -> Option<()> {
    let bytes = [layout.title, layout.edge, layout.button.0, layout.button.1, layout.gap, layout.right, layout.top, close];
    ok(syscall(FRAME_STYLE, [u64::from_le_bytes(bytes), rgba.as_ptr() as u64, rgba.len() as u64, width as u64, effects as u64, layout.radius as u64])).map(|_| ())
}

// 一覧に出すアプリ（apps/ の名前, 今の言語の名前）
pub fn apps(buf: &mut [u8]) -> impl Iterator<Item = (&str, &str)> {
    let len = ok(syscall(APPS, [buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0, 0])).unwrap_or(0) as usize;
    let text = core::str::from_utf8(&buf[..len.min(buf.len())]).unwrap_or("");
    text.lines().filter_map(|line| line.split_once('\t'))
}

// 画面の下に height（論理）だけ取る。ほかの窓はその上に置かれる
pub fn reserve_area(height: usize) -> Option<()> {
    ok(syscall(RESERVE_AREA, [height as u64, 0, 0, 0, 0, 0])).map(|_| ())
}

// キーで撮った画面の控えを buf に写して、大きさを返す。なければ 0。buf に入りきれば、控えは消える
// 中身は u32（リトルエンディアン）の 種類（0 全画面、1 窓か範囲を選ぶ）・幅・高さ・窓の数、窓の x・y・幅・高さ（手前から。画素）、RGBA の画素
pub fn screenshot(buf: &mut [u8]) -> usize {
    ok(syscall(SCREENSHOT, [buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0, 0])).unwrap_or(0) as usize
}

// TCP の接続の様子（8 本）。0 使っていない、1 つながっている、2 送ったり受け取ったりしている
pub fn net_lights() -> [u8; 8] {
    let bits = syscall(NET_LIGHTS, [0; 6]);
    core::array::from_fn(|i| (bits >> (2 * i) & 3) as u8)
}

// 使っている TCP の接続
pub struct Connection<'a> {
    pub app: &'a str,     // つないだアプリ（apps/ の名前）
    pub local_port: u16,
    pub address: &'a str, // 相手の IP アドレス
    pub port: u16,        // 相手のポート
}

pub fn connections(buf: &mut [u8]) -> impl Iterator<Item = Connection<'_>> {
    let len = ok(syscall(CONNECTIONS, [buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0, 0])).unwrap_or(0) as usize;
    let text = core::str::from_utf8(&buf[..len.min(buf.len())]).unwrap_or("");
    text.lines().filter_map(|line| {
        let mut parts = line.split('\t');
        Some(Connection { app: parts.next()?, local_port: parts.next()?.parse().ok()?, address: parts.next()?, port: parts.next()?.parse().ok()? })
    })
}

// 電源の様子。バッテリーのない機械なら None
pub struct Battery {
    pub ac: bool,             // AC アダプターにつながっている
    pub percent: u8,
    pub minutes: Option<u16>, // 使える残り時間。AC につながっているか、分からなければ None
}

pub fn battery() -> Option<Battery> {
    let value = ok(syscall(BATTERY, [0; 6]))?;
    (value >> 9 & 1 != 0).then_some(Battery { ac: value >> 8 & 1 != 0, percent: value as u8, minutes: Some((value >> 16) as u16).filter(|&m| m != 0) })
}

// ファイルを開く

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpenError {
    NoApp,  // 開けるアプリがない
    Denied, // 開くアプリの権限を、このアプリが持っていない
    Failed, // アプリを起動できなかった
}

// path のファイルを、ユーザーが選んだアプリか、その種類を開けるアプリで開く。選んでいなくて 2 つ以上あれば、選ぶ画面（openwith）を開く。
// apps/ のアプリなら、そのアプリを起動する。フォルダはエクスプローラーで開く。
// ショートカット（○○.link）は、1 行目に書いた指し先を開く。
// 開いたアプリが前に出て、終わるとこのアプリが前に戻る
pub fn open(path: &str) -> Result<(), OpenError> {
    let mut link = [0; 1024 + 2]; // 道すじの上限と改行
    let path = if is_link(path) {
        let len = read_file(path, &mut link).ok_or(OpenError::Failed)?.min(link.len());
        let target = core::str::from_utf8(&link[..len]).ok().and_then(|text| text.lines().next()).map(str::trim);
        target.filter(|target| !target.is_empty() && !is_link(target)).ok_or(OpenError::Failed)?
    } else {
        path
    };
    if is_dir(path) {
        return launch("explorer", path);
    }
    if let Some(name) = path.strip_prefix("apps/").filter(|name| !name.contains('/')) {
        return launch(name, "");
    }
    let mut buf = [0; LIST_SIZE];
    if let Some(app) = chosen_opener(path, &mut buf) {
        return if app.is_empty() { Err(OpenError::NoApp) } else { launch(app, path) };
    }
    let mut apps = openers(path, &mut buf);
    let (first, _) = apps.next().ok_or(OpenError::NoApp)?;
    launch(if apps.next().is_some() { "openwith" } else { first }, path)
}

fn is_link(path: &str) -> bool {
    path.len() > 5 && path.as_bytes()[path.len() - 5..].eq_ignore_ascii_case(b".link")
}

fn is_dir(path: &str) -> bool {
    with_path(READ_DIR, path, 0, 0).is_some()
}

const LIST_SIZE: usize = 8192; // associations.ini とアプリの一覧を読む大きさ
const EXTENSION_LEN: usize = 16;

// path の拡張子を、小文字で buf に書いて返す
fn extension<'a>(path: &str, buf: &'a mut [u8; EXTENSION_LEN]) -> Option<&'a str> {
    let name = path.rsplit('/').next()?;
    let extension = &name[name.rfind('.')? + 1..];
    let key = buf.get_mut(..extension.len()).filter(|key| !key.is_empty())?;
    key.copy_from_slice(extension.as_bytes());
    key.make_ascii_lowercase();
    core::str::from_utf8(key).ok()
}

// path の種類を開けると app.json の file_types に書いたアプリ（apps/ の名前, 今の言語の名前）
pub fn openers<'a>(path: &str, buf: &'a mut [u8]) -> impl Iterator<Item = (&'a str, &'a str)> {
    let mut key = [0; EXTENSION_LEN];
    let key = extension(path, &mut key).unwrap_or("");
    let len = ok(syscall(OPENERS, [key.as_ptr() as u64, key.len() as u64, buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0])).unwrap_or(0) as usize;
    core::str::from_utf8(&buf[..len.min(buf.len())]).unwrap_or("").lines().filter_map(|line| line.split_once('\t'))
}

// path の種類を開くアプリとして、ユーザーが選んだもの（system/config/associations.ini の「拡張子=apps/ の名前」）。
// 空なら、どのアプリでも開かない。選んでいないか、もうないアプリなら None
pub fn chosen_opener<'a>(path: &str, buf: &'a mut [u8]) -> Option<&'a str> {
    let mut key = [0; EXTENSION_LEN];
    let app = config_value(read_config("system/config/associations.ini", buf)?, extension(path, &mut key)?)?;
    (app.is_empty() || installed(app) || openers(path, &mut [0; LIST_SIZE]).any(|(name, _)| name == app)).then_some(app)
}

fn installed(app: &str) -> bool {
    let mut path = [0; 64];
    let Some(name) = path.get_mut(5..5 + app.len()) else { return false };
    name.copy_from_slice(app.as_bytes());
    path[..5].copy_from_slice(b"apps/");
    core::str::from_utf8(&path[..5 + app.len()]).is_ok_and(|path| read_file(path, &mut []).is_some())
}

// デスクトップの画面の矩形 [x, y, 幅, 高さ]（画素。4 つまで）を、最前面に表示する
pub fn set_overlays(areas: &[[u32; 4]], glass: u8) {
    syscall(OVERLAY, [areas.as_ptr() as u64, areas.len() as u64, glass as u64, 0, 0, 0]);
}

// このアプリのウィンドウが前面にある（子のタスクでは、キーを受けている）
pub fn focused() -> bool {
    syscall(FOCUSED, [0; 6]) != 0
}

// apps/ の name のアプリを、引数を渡して起動する
pub fn launch(name: &str, argument: &str) -> Result<(), OpenError> {
    if !interactive() {
        return Err(OpenError::Failed);
    }
    match syscall(LAUNCH, [name.as_ptr() as u64, name.len() as u64, argument.as_ptr() as u64, argument.len() as u64, 0, 0]) {
        0 => Ok(()),
        2 => Err(OpenError::Denied),
        _ => Err(OpenError::Failed),
    }
}

// フォルダーのままの HTML アプリ（path はその index.html）を、permissions（Permission を足したもの）で動かす。
// 初めての組み合わせなら、カーネルがユーザーに確認する。断られたら Err
pub fn run_folder(path: &str, permissions: u8) -> Result<(), ()> {
    if !interactive() {
        return Err(());
    }
    (syscall(RUN_FOLDER, [path.as_ptr() as u64, path.len() as u64, permissions as u64, 0, 0, 0]) == 0).then_some(()).ok_or(())
}

// ファイルを開くために起動されたときの、そのファイルの道すじ。ランチャーから起動されたときは None
pub fn argument() -> Option<&'static str> {
    Some(unsafe { ARGUMENT }).filter(|argument| !argument.is_empty())
}

static mut ARGUMENT: &str = "";

// crates/apprun と、test.json を流すとき（webview の test.rs）に、開くファイルを渡す
pub fn set_argument(argument: &'static str) {
    unsafe { ARGUMENT = argument }
}

// 動いているアプリの apps/ の名前（HTML アプリなら、パッケージの名前）。buf に書いて返す
pub fn app_name(buf: &mut [u8]) -> Option<&str> {
    let len = ok(syscall(APP_NAME, [buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0, 0]))? as usize;
    core::str::from_utf8(buf.get(..len)?).ok()
}

// system/fonts/ の name（.ttf）。カーネルが読み取り専用で写したものを、ほかのアプリと共有する。権限は要らない
pub fn font(name: &str) -> Option<&'static [u8]> {
    let mut size = 0u64;
    let addr = ok(syscall(FONT, [name.as_ptr() as u64, name.len() as u64, (&raw mut size) as u64, 0, 0, 0]))?;
    Some(unsafe { core::slice::from_raw_parts(addr as *const u8, size as usize) })
}

// 画面を持つアプリだけが持つ権限（アプリを開く・音を出す・ほかのタスクを終わらせる・クリップボード）。
// 持たないタスク（コネクタなど）が呼ぶとカーネルに止められるので、その関数は呼ばずに失敗を返す
const INTERACTIVE: u8 = 0x80;

fn interactive() -> bool {
    permissions() & INTERACTIVE != 0
}

// このタスクが持つ権限（Permission などを足したもの）
pub fn permissions() -> u8 {
    syscall(PERMISSIONS, [0; 6]) as u8
}

// このタスクの権限を keep（Permission などを足したもの）にあるものだけにする。減らすだけで、戻せない。残った権限を返す
pub fn drop_permissions(keep: u8) -> u8 {
    syscall(DROP_PERMISSIONS, [keep as u64, 0, 0, 0, 0, 0]) as u8
}

// システムログに「アプリの名前: text」の1行を書く。改行より後と 200 バイトより後は捨てる
pub fn log(text: &str) {
    syscall(LOG, [text.as_ptr() as u64, text.len() as u64, 0, 0, 0, 0]);
}

pub fn has(permission: Permission) -> bool {
    permissions() & permission as u8 != 0
}

// 動いているアプリの apps/ のファイルを buf に入るだけ読んで、大きさを返す（buf が空なら大きさだけ）。権限は要らない
pub fn read_self(buf: &mut [u8]) -> Option<usize> {
    ok(syscall(READ_SELF, [buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0, 0])).map(|n| n as usize)
}

// クリップボード（アプリの間で共有する文字）を text にする。画面のあるアプリだけ
pub fn write_clipboard(text: &str) -> bool {
    write_clipboard_as(ClipFormat::Text, text.as_bytes(), false)
}

// クリップボードの中身の形式
#[derive(Clone, Copy)]
pub enum ClipFormat {
    Text,
    Png,
}

// クリップボードを format の data だけにする。keep なら、ほかの形式の中身を残す。画面のあるアプリだけ
pub fn write_clipboard_as(format: ClipFormat, data: &[u8], keep: bool) -> bool {
    interactive() && ok(syscall(CLIPBOARD_WRITE, [data.as_ptr() as u64, data.len() as u64, format as u64, keep as u64, 0, 0])).is_some()
}

// クリップボードの文字を buf に入るだけ写し、全体の長さを返す。画面のあるアプリだけ
pub fn read_clipboard(buf: &mut [u8]) -> Option<usize> {
    read_clipboard_as(ClipFormat::Text, buf)
}

// クリップボードの format の中身を buf に入るだけ写し、全体の長さを返す（なければ 0）。画面のあるアプリだけ
pub fn read_clipboard_as(format: ClipFormat, buf: &mut [u8]) -> Option<usize> {
    if !interactive() {
        return None;
    }
    ok(syscall(CLIPBOARD_READ, [buf.as_mut_ptr() as u64, buf.len() as u64, format as u64, 0, 0, 0])).map(|n| n as usize)
}

// 外部の USB メモリを探し直して、「usb1:<タブ>ラベル」の行を buf に入るだけ書き、全体の長さを返す。Read の権限が要る
// ファイルの関数に "usb1:/a.txt" のような道すじを渡すと、その USB メモリを読み書きする
pub fn drives(buf: &mut [u8]) -> Option<usize> {
    ok(syscall(DRIVES, [buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0, 0])).map(|n| n as usize)
}

// drives と同じ。FAT32 でない USB メモリも含めて、「usb1:<タブ>ラベル<タブ>製品名<タブ>大きさ（バイト）」の行を書く
pub fn disks(buf: &mut [u8]) -> Option<usize> {
    ok(syscall(DRIVES, [buf.as_mut_ptr() as u64, buf.len() as u64, 1, 0, 0, 0])).map(|n| n as usize)
}

// path（"usb1:"）の USB メモリの中身をすべて消して、空の FAT32 にする。カーネルがユーザーに確かめる（画面のあるときだけ）
// 0: できた、1: 小さすぎる、2: 許されなかった、3: 書き込めなかった、4: 名前と大きさが同じものがほかにある、5: 2 TB 以上。None: その USB メモリがないか、label が使えない
pub fn format_drive(path: &str, label: &str) -> Option<u64> {
    with_path(FORMAT_DRIVE, path, label.as_ptr() as u64, label.len())
}

// 計測

// CPU のクロックで数えた今の時刻。差を ticks_per_second で割ると秒になる
pub fn ticks() -> u64 {
    #[cfg(feature = "host")]
    return unsafe { kingy_host_ticks() };
    #[cfg(not(feature = "host"))]
    if let Some((ns, per_second, _)) = unsafe { *(&raw const CLOCK) } {
        return (ns as u128 * per_second as u128 / 1_000_000_000) as u64;
    }
    #[cfg(all(not(feature = "host"), target_arch = "x86"))]
    unsafe { core::arch::x86::_rdtsc() }
    #[cfg(all(not(feature = "host"), target_arch = "x86_64"))]
    unsafe { core::arch::x86_64::_rdtsc() }
}

pub fn ticks_per_second() -> u64 {
    syscall(TICKS_PER_SECOND, [0; 6])
}

// このアプリが実行している番地を、1ms ごとに記録し始める（約65秒ぶんまで）
pub fn profile_start() -> Option<()> {
    ok(syscall(PROFILE_START, [0; 6])).map(|_| ())
}

// 記録を止めて、path のファイルに書く（tools/profile.py で読む）。記録した数を返す
pub fn profile_stop(path: &str) -> Option<usize> {
    with_path(PROFILE_STOP, path, 0, 0).map(|count| count as usize)
}

// コネクタ。ほかのアプリが app! の connectors に並べた関数を呼ぶ

// "https.get" のように「アプリ.コネクタ」で呼ぶ。返事を buf に入るだけ受け取って、返事の大きさを返す
pub fn call(name: &str, request: &[u8], buf: &mut [u8]) -> Option<usize> {
    let args = [name.as_ptr() as u64, name.len() as u64, request.as_ptr() as u64, request.len() as u64, buf.as_mut_ptr() as u64, buf.len() as u64];
    ok(syscall(CALL, args)).map(|size| size as usize)
}

// コネクタの返事をして終わる
pub fn reply(data: &[u8]) -> ! {
    syscall(REPLY, [data.as_ptr() as u64, data.len() as u64, 0, 0, 0, 0]);
    exit(1) // コネクタ経由で起動されていない
}

// コネクタが使う権限。app! の permissions に書く。コネクタ経由で動いている間は、書いた権限の分しかシステムコールを呼べない
//   Read: ファイルを読む   Write: ファイルや設定を書く   External: ネットワークを使う
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Permission {
    Read = 1,
    Write = 2,
    External = 4,
}

// 権限を AI にどう使わせるか（設定アプリで決める）
#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Access {
    Always,   // 聞かずに使わせる
    Ask,      // 使うたびに聞く
    Restrict, // 使わせない
}

const TOOLS_CONFIG: &str = "system/config/ai_tools.ini";

impl Access {
    pub const ALL: [Access; 3] = [Access::Always, Access::Ask, Access::Restrict];

    // ai_tools.ini に書く名前
    pub const fn name(self) -> &'static str {
        match self {
            Access::Always => "always",
            Access::Ask => "ask",
            Access::Restrict => "restrict",
        }
    }
}

impl Permission {
    pub const ALL: [Permission; 3] = [Permission::Read, Permission::Write, Permission::External];

    // ai_tools.ini に書く名前
    pub const fn name(self) -> &'static str {
        match self {
            Permission::Read => "read",
            Permission::Write => "write",
            Permission::External => "external",
        }
    }

    // 設定がないときの扱い。読むだけなら聞かない
    const fn default_access(self) -> Access {
        match self {
            Permission::Read => Access::Always,
            Permission::Write | Permission::External => Access::Ask,
        }
    }
}

// permission を AI にどう使わせるか。ai_tools.ini を見る
pub fn access(permission: Permission) -> Access {
    let mut buf = [0; 128];
    let len = read_file(TOOLS_CONFIG, &mut buf).unwrap_or(0).min(buf.len());
    let value = core::str::from_utf8(&buf[..len]).ok().and_then(|text| config_value(text, permission.name()));
    Access::ALL.into_iter().find(|access| Some(access.name()) == value).unwrap_or(permission.default_access())
}

// 説明のあるコネクタ（AI がツールとして呼べるもの）の1つ。名前は「アプリ.コネクタ」で呼ぶ
pub struct ToolInfo<'a> {
    pub app: &'a str,
    pub name: &'a str,
    pub permissions: u8, // Permission を足したもの
    pub description: &'a str,
    pub parameters: &'a str, // 引数の JSON Schema
    pub label: &'a str,      // 今の言語の、チャットに出す文（なければ空）。「する|した|できなかった」を | で区切る
    pub app_argument: bool,  // 引数 path のフォルダーのアプリを動かす（使う権限は、そのアプリの権限のうち permissions にあるもの）
    pub permission_argument: bool, // 引数 permissions の権限だけで動く（使う権限は、そのうち permissions にあるもの）
}

impl ToolInfo<'_> {
    pub fn has(&self, permission: Permission) -> bool {
        self.permissions & permission as u8 != 0
    }
}

pub const TOOL_SIZE: usize = 744; // カーネルが返す、ツール1つ分の大きさ（アプリ名 16, コネクタ名 16, 権限 8, 説明 128, 引数 256, 文 160 × 2 言語）

// 説明のあるコネクタを buf に入るだけ集めて返す（buf は TOOL_SIZE byte のツールいくつか分）
pub fn tools(buf: &mut [u8]) -> impl Iterator<Item = ToolInfo<'_>> {
    let count = ok(syscall(CONNECTORS, [buf.as_mut_ptr() as u64, buf.len() as u64, 0, 0, 0, 0])).unwrap_or(0) as usize;
    fn text(bytes: &[u8]) -> &str {
        let len = bytes.iter().position(|&c| c == 0).unwrap_or(bytes.len());
        core::str::from_utf8(&bytes[..len]).unwrap_or("")
    }
    let japanese = language() == Language::Japanese;
    buf.chunks_exact(TOOL_SIZE).take(count).map(move |tool| {
        let (english, japanese_label) = (text(&tool[424..584]), text(&tool[584..744]));
        ToolInfo {
            app: text(&tool[..16]),
            name: text(&tool[16..32]),
            permissions: tool[32],
            description: text(&tool[40..168]),
            parameters: text(&tool[168..424]),
            label: if japanese && !japanese_label.is_empty() { japanese_label } else { english },
            app_argument: tool[33] == 1,
            permission_argument: tool[33] == 2,
        }
    })
}

// アプリの先頭に置くヘッダ（app! が作って、カーネルの user.rs が読む）
// S・L はタスクバー用のアイコンとアイコン（PNG）の大きさ。コネクタの表のあとに置く
#[repr(C)]
pub struct Header<const N: usize, const S: usize, const L: usize> {
    magic: [u8; 4],
    version: u8,
    kind: u8,
    connectors: u8,
    hidden: u8,
    entry: extern "C" fn(*const u8, usize) -> !,
    #[cfg(target_arch = "x86")]
    entry_high: u32,
    permissions: u8, // 画面として動くときの権限（Permission を足したもの）
    fixed_size: u8,  // ユーザーがウィンドウの大きさを変えられない
    file_types: [u8; 6], // 開けるファイルの拡張子（HTML アプリだけ。crates/package）
    names: [[u8; NAME_LEN]; 2],           // Language の順
    small_icon_at: [u32; 2], // タスクバー用のアイコンの (位置, 大きさ)。位置はヘッダの先頭から。大きさ 0 はなし
    icon_at: [u32; 2],
    min_size: [u16; 2], // ウィンドウの中身の最小の (幅, 高さ)。0 は決めない
    max_size: [u16; 2], // ウィンドウの中身の最大の (幅, 高さ)。0 は決めない
    table: [Connector; N],
    small_icon: [u8; S],
    icon: [u8; L],
}

const NAME_LEN: usize = 32;
const SMALL_ICON: u32 = 16; // タスクバー用のアイコンの幅と高さ
const ICON: u32 = 32;

// bytes の後ろを 0 で埋めて、M byte にする
const fn padded<const M: usize>(bytes: &[u8]) -> [u8; M] {
    let mut padded = [0; M];
    let mut i = 0;
    while i < bytes.len() {
        padded[i] = bytes[i];
        i += 1;
    }
    padded
}

const DESCRIPTION_LEN: usize = 128;
const PARAMETERS_LEN: usize = 256;
const LABEL_LEN: usize = 160;

#[repr(C)]
pub struct Connector {
    name: [u8; 16],
    entry: extern "C" fn(*const u8, usize) -> !,
    #[cfg(target_arch = "x86")]
    entry_high: u32,
    permissions: u8,
    reserved: [u8; 7],
    description: [u8; DESCRIPTION_LEN], // 英語の説明。空なら AI のツールにしない
    parameters: [u8; PARAMETERS_LEN],   // 引数の JSON Schema
    labels: [[u8; LABEL_LEN]; 2],       // チャットに出す文。Language の順
}

impl<const N: usize, const S: usize, const L: usize> Header<N, S, L> {
    pub const fn new(kind: u8, table: [Connector; N]) -> Self {
        assert!(N <= u8::MAX as usize, "too many connectors");
        Header {
            magic: *b"KNGY",
            version: 6,
            kind,
            connectors: N as u8,
            hidden: 0,
            entry: _start,
            #[cfg(target_arch = "x86")]
            entry_high: 0,
            permissions: 0,
            fixed_size: 0,
            file_types: [0; 6],
            names: [[0; NAME_LEN]; 2],
            small_icon_at: [core::mem::offset_of!(Self, small_icon) as u32, 0],
            icon_at: [core::mem::offset_of!(Self, icon) as u32, 0],
            min_size: [0; 2],
            max_size: [0; 2],
            table,
            small_icon: [0; S],
            icon: [0; L],
        }
    }

    pub const fn permissions(mut self, permissions: u8) -> Self {
        self.permissions = permissions;
        self
    }

    pub const fn visible(mut self, visible: bool) -> Self {
        self.hidden = (!visible) as u8;
        self
    }

    pub const fn resizable(mut self, resizable: bool) -> Self {
        self.fixed_size = (!resizable) as u8;
        self
    }

    pub const fn min_size(mut self, width: u16, height: u16) -> Self {
        assert!(width > 0 && height > 0, "min_size must be larger than 0");
        self.min_size = [width, height];
        self
    }

    pub const fn max_size(mut self, width: u16, height: u16) -> Self {
        assert!(width > 0 && height > 0, "max_size must be larger than 0");
        assert!(self.min_size[0] <= width && self.min_size[1] <= height, "min_size is larger than max_size");
        self.max_size = [width, height];
        self
    }

    pub const fn en(self, name: &str) -> Self {
        self.name(Language::English, name)
    }

    pub const fn ja(self, name: &str) -> Self {
        self.name(Language::Japanese, name)
    }

    const fn name(mut self, language: Language, name: &str) -> Self {
        assert!(name.len() <= NAME_LEN, "app name is too long (max 32 bytes)");
        self.names[language as usize] = padded(name.as_bytes());
        self
    }

    pub const fn small_icon(mut self, png: &[u8]) -> Self {
        assert!(png.len() == S && is_icon(png, SMALL_ICON), "small_icon must be a 16x16 PNG");
        self.small_icon = padded(png);
        self.small_icon_at[1] = S as u32;
        self
    }

    pub const fn icon(mut self, png: &[u8]) -> Self {
        assert!(png.len() == L && is_icon(png, ICON), "icon must be a 32x32 PNG");
        self.icon = padded(png);
        self.icon_at[1] = L as u32;
        self
    }
}

// size × size の PNG か（16: 幅, 20: 高さ。ビッグエンディアン）
const fn is_icon(png: &[u8], size: u32) -> bool {
    const SIGNATURE: &[u8; 16] = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR";
    if png.len() < 24 {
        return false;
    }
    let mut i = 0;
    while i < SIGNATURE.len() {
        if png[i] != SIGNATURE[i] {
            return false;
        }
        i += 1;
    }
    u32::from_be_bytes([png[16], png[17], png[18], png[19]]) == size && u32::from_be_bytes([png[20], png[21], png[22], png[23]]) == size
}

impl Connector {
    pub const fn new(name: &str, entry: extern "C" fn(*const u8, usize) -> !, permissions: u8) -> Self {
        assert!(name.len() <= 16, "connector name is too long (max 16)");
        Connector {
            name: padded(name.as_bytes()),
            entry,
            #[cfg(target_arch = "x86")]
            entry_high: 0,
            permissions,
            reserved: [0; 7],
            description: [0; DESCRIPTION_LEN],
            parameters: [0; PARAMETERS_LEN],
            labels: [[0; LABEL_LEN]; 2],
        }
    }

    // AI のツールにする。説明（英語）と、引数の JSON Schema を付ける
    pub const fn describe(mut self, description: &str, parameters: &str) -> Self {
        assert!(!description.is_empty() && description.len() <= DESCRIPTION_LEN, "connector description must be 1 to 128 bytes");
        assert!(description.is_ascii(), "connector description must be English");
        assert!(parameters.len() <= PARAMETERS_LEN, "connector parameters are too long (max 256)");
        self.description = padded(description.as_bytes());
        self.parameters = padded(parameters.as_bytes());
        self
    }

    pub const fn en(self, label: &str) -> Self {
        self.label(Language::English, label)
    }

    pub const fn ja(self, label: &str) -> Self {
        self.label(Language::Japanese, label)
    }

    // チャットに出す文。「する|した|できなかった」を | で区切って書く。{url} のように、AI が渡した引数の名前を入れられる
    const fn label(mut self, language: Language, label: &str) -> Self {
        assert!(label.len() <= LABEL_LEN, "connector label is too long (max 160 bytes)");
        self.labels[language as usize] = padded(label.as_bytes());
        self
    }
}

// コネクタの関数に request を渡して、戻り値を返事にする（app! が使う）
pub fn serve<R: AsRef<[u8]>>(connector: impl FnOnce(&[u8]) -> R, request: *const u8, len: usize) -> ! {
    let request = unsafe { core::slice::from_raw_parts(request, len) };
    reply(connector(request).as_ref())
}

// アプリの種類・名前・アイコンと、ほかのアプリから呼べる関数を決める。アプリに1つ書く。
// type のほかは省ける。書くときはこの順にする
//   type: app（画面を持つ）か service（画面を持たない）
//   visible: false でホームのアプリ一覧と検索候補から隠す（省略時は true）
//   resizable: false でユーザーがウィンドウの大きさを変えられなくする（省略時は true）
//   min_size: (320, 240) のように、ウィンドウの中身の最小の (幅, 高さ)
//   max_size: (800, 600) のように、ウィンドウの中身の最大の (幅, 高さ)
//   name: { en: "Memo", ja: "メモ" } のように、言語ごとの名前（32byte まで）。
//         設定言語の名前がなければ en、en もなければファイルの名前で表示される
//   icon: 32×32 の PNG のパス（Cargo.toml のある場所から）
//   small_icon: タスクバー用の、16×16 の PNG のパス
//   connectors: ほかのアプリから呼べる関数（fn(&[u8]) -> Vec<u8> など）。
//               呼ばれたときは画面を持たないサービスとして起動し、main は動かない。
//               名前だけなら権限なし。使う権限は permissions に書く（Read, Write, External）。
//               書いていない権限のシステムコールを呼ぶと、そのサービスは止められる。
//               description（英語）と parameters（JSON Schema）を書くと、チャットの AI がツールとして呼べる
//                 connectors: [read: { permissions: [Read], description: "Read a file.", parameters: SCHEMA }]
//               さらに label を書くと、チャットにその文が出る。「する|した|できなかった」を | で区切り、{path} のように引数を入れられる
//                 label: { en: "Read {path}|Read {path}|Could not read {path}", ja: "{path} を読み込みます|{path} を読み込みました|{path} を読み込めませんでした" }
#[macro_export]
macro_rules! app {
    (
        type: $kind:ident
        $(, permissions: [$($app_permission:ident),* $(,)?])?
        $(, visible: $visible:expr)?
        $(, resizable: $resizable:expr)?
        $(, min_size: ($min_width:expr, $min_height:expr))?
        $(, max_size: ($max_width:expr, $max_height:expr))?
        $(, name: { $($language:ident: $title:literal),* $(,)? })?
        $(, icon: $icon:literal)?
        $(, small_icon: $small_icon:literal)?
        $(, connectors: [$($name:ident $(: { permissions: [$($permission:ident),* $(,)?] $(, description: $description:expr, parameters: $parameters:expr $(, label: { $($label_language:ident: $label:expr),* $(,)? })?)? $(,)? })?),* $(,)?])?
        $(,)?
    ) => {
        // アプリの中の名前とぶつからないように、名前のない場所に置く
        const _: () = {
            #[used]
            #[unsafe(link_section = ".header")]
            static HEADER: $crate::Header<
                { <[&str]>::len(&[$($(stringify!($name)),*)?]) },
                { $crate::app!(@len $($small_icon)?) },
                { $crate::app!(@len $($icon)?) },
            > = $crate::Header::new(
                $crate::app!(@type $kind),
                [$($($crate::Connector::new(stringify!($name), {
                    extern "C" fn entry(request: *const u8, len: usize) -> ! {
                        $crate::serve($name, request, len)
                    }
                    entry
                }, 0 $($(| $crate::Permission::$permission as u8)*)?) $($(.describe($description, $parameters) $($(.$label_language($label))*)?)?)?),*)?],
            )
            .permissions(0 $($(| $crate::Permission::$app_permission as u8)*)?)
            $(.visible($visible))?
            $(.resizable($resizable))?
            $(.min_size($min_width, $min_height))?
            $(.max_size($max_width, $max_height))?
            $($(.$language($title))*)?
            $(.icon(include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/", $icon))))?
            $(.small_icon(include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/", $small_icon))))?;
        };
    };
    (@len) => { 0 };
    (@len $path:literal) => { include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/", $path)).len() };
    (@type app) => { 0 };
    (@type service) => { 1 };
}

pub fn exit(code: u64) -> ! {
    #[cfg(any(feature = "host", target_arch = "x86"))]
    {
        syscall(EXIT, [code, 0, 0, 0, 0, 0]);
        loop {}
    }
    #[cfg(all(not(feature = "host"), target_arch = "x86_64"))]
    unsafe {
        core::arch::asm!(
            "int 0x80",
            in("rax") EXIT,
            in("rdi") code,
            options(noreturn),
        );
    }
}

pub fn pause() -> ! {
    let (_, height) = screen_size();
    rect(10, height - 40, 300, 30, 15);
    print(b"[ESC] to continue..", 10, height - 35, 0);
    loop{
        if let Some(code) = get_key_code() {
            if code == 0x01 {
                break;
            }
        }
        wait(IDLE_MS);
    }
    exit(0);
}

#[cfg(not(feature = "host"))]
unsafe extern "Rust" {
    fn main();
}


// argument は、カーネルが渡す引数（argument() で読む）
// host では呼ばれない（Header が番地を持つだけ）
#[cfg(feature = "host")]
pub extern "C" fn _start(_argument: *const u8, _len: usize) -> ! {
    exit(0)
}

#[cfg(not(feature = "host"))]
#[unsafe(no_mangle)]
pub extern "C" fn _start(argument: *const u8, len: usize) -> ! {
    unsafe {
        if len > 0 {
            ARGUMENT = core::str::from_utf8(core::slice::from_raw_parts(argument, len)).unwrap_or("");
        }
        main()
    };
    exit(0); // main が最後まで来たら、終了コード 0 で終わる
}

// パニックしたら、場所とメッセージをカーネルに渡して、終了コード 101 で終わる。
// メモリが足りなくてパニックすることもあるので、ヒープは使わない
#[cfg(not(feature = "host"))]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    struct Buffer {
        bytes: [u8; 512],
        len: usize,
    }
    impl core::fmt::Write for Buffer {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            for c in s.chars() {
                let mut utf8 = [0; 4];
                let c = c.encode_utf8(&mut utf8).as_bytes();
                if self.len + c.len() > self.bytes.len() {
                    return Err(core::fmt::Error); // 入りきらない分は捨てる（文字の途中では切らない）
                }
                self.bytes[self.len..self.len + c.len()].copy_from_slice(c);
                self.len += c.len();
            }
            Ok(())
        }
    }
    let mut buffer = Buffer { bytes: [0; 512], len: 0 };
    let _ = match info.location() {
        Some(location) => core::fmt::write(&mut buffer, format_args!("{}:{}: {}", location.file(), location.line(), info.message())),
        None => core::fmt::write(&mut buffer, format_args!("{}", info.message())),
    };
    syscall(PANIC, [buffer.bytes.as_ptr() as u64, buffer.len as u64, 0, 0, 0, 0]);
    exit(101) // カーネルが PANIC を知らなかったとき
}

// Linux 向けのターゲットを借りてビルドしている（小数を CPU の命令で計算するため）。
// そのターゲットは、下の関数が OS のライブラリにある前提なので、自前で用意する

#[cfg(all(not(feature = "host"), target_arch = "x86"))]
#[path = "../../../shared/mem32.rs"]
mod mem32;

#[cfg(all(not(feature = "host"), target_arch = "x86_64"))]
use core::ffi::c_void;

// n byte を写す（重なっていないこと）。書く先を 8 の倍数の番地にそろえてから、8 byte ずつ写す
#[cfg(all(not(feature = "host"), target_arch = "x86_64"))]
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    core::arch::naked_asm!(
        "mov rax, rdi",
        "cmp rdx, 16",
        "jb 2f",
        "mov rcx, rdi",
        "neg rcx",
        "and ecx, 7",
        "sub rdx, rcx",
        "rep movsb",
        "mov rcx, rdx",
        "shr rcx, 3",
        "rep movsq",
        "and edx, 7",
        "2:",
        "mov rcx, rdx",
        "rep movsb",
        "ret",
    )
}

// n byte を写す（重なっていてもよい）。後ろへずらすときは、後ろから写す
#[cfg(all(not(feature = "host"), target_arch = "x86_64"))]
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memmove(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    core::arch::naked_asm!(
        "mov rcx, rdi",
        "sub rcx, rsi",
        "cmp rcx, rdx",
        "jae {memcpy}", // 重なっていないか、前へずらす
        "mov rax, rdi",
        "lea rsi, [rsi + rdx - 8]",
        "lea rdi, [rdi + rdx - 8]",
        "std",
        "mov rcx, rdx",
        "shr rcx, 3",
        "rep movsq",
        "add rsi, 7",
        "add rdi, 7",
        "mov rcx, rdx",
        "and ecx, 7",
        "rep movsb",
        "cld",
        "ret",
        memcpy = sym memcpy,
    )
}

// n byte を c で埋める
#[cfg(all(not(feature = "host"), target_arch = "x86_64"))]
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dest: *mut c_void, c: i32, n: usize) -> *mut c_void {
    core::arch::naked_asm!(
        "mov r8, rdi",
        "movzx eax, sil",
        "mov r9, 0x0101010101010101",
        "imul rax, r9",
        "cmp rdx, 16",
        "jb 2f",
        "mov rcx, rdi",
        "neg rcx",
        "and ecx, 7",
        "sub rdx, rcx",
        "rep stosb",
        "mov rcx, rdx",
        "shr rcx, 3",
        "rep stosq",
        "and edx, 7",
        "2:",
        "mov rcx, rdx",
        "rep stosb",
        "mov rax, r8",
        "ret",
    )
}

// n byte を比べる。同じなら 0、最初に違った byte が a の方が小さければ負、大きければ正
#[cfg(all(not(feature = "host"), target_arch = "x86_64"))]
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    core::arch::naked_asm!(
        "mov rcx, rdx",
        "shr rcx, 3",
        "repe cmpsq",
        "jne 2f",
        "mov rcx, rdx",
        "and ecx, 7",
        "repe cmpsb",
        "jne 3f",
        "xor eax, eax",
        "ret",
        "2:", // 違う 8 byte の中から、最初に違う byte を探す
        "sub rdi, 8",
        "sub rsi, 8",
        "mov ecx, 8",
        "repe cmpsb",
        "3:",
        "movzx eax, byte ptr [rdi - 1]",
        "movzx ecx, byte ptr [rsi - 1]",
        "sub eax, ecx",
        "ret",
    )
}

#[cfg(all(not(feature = "host"), target_arch = "x86_64"))]
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    core::arch::naked_asm!("jmp {memcmp}", memcmp = sym memcmp)
}

// パニックしたらその場で終わるので、どちらも呼ばれない（Linux 向けのライブラリが名前だけ探す）
#[cfg(not(feature = "host"))]
#[unsafe(no_mangle)]
pub extern "C" fn _Unwind_Resume() -> ! {
    exit(101)
}

#[cfg(not(feature = "host"))]
#[unsafe(no_mangle)]
pub extern "C" fn rust_eh_personality() {}

// このサービスを終了までドライバ試験用に制限し、起動時の PCI 一覧を受け取る。
pub fn driver_trial(buf: &mut [[u8; 8]; 256]) -> Option<&[[u8; 8]]> {
    let count = ok(syscall(DRIVER_TRIAL, [buf.as_mut_ptr() as u64, core::mem::size_of_val(buf) as u64, 0, 0, 0, 0]))?;
    buf.get(..count as usize)
}

// 起動時にカーネルが直接呼んだドライバホストだけが使える。
pub fn driver_setup(args: [u64; 6]) -> Option<u64> {
    ok(syscall(DRIVER_SETUP, args))
}

// USB の接続時に記録した機器情報と HID レポートディスクリプタ。キー入力などのデータは含まない。
pub fn hid_info(buf:&mut [[u8;268];32])->Option<&[[u8;268]]>{
    let n=ok(syscall(132,[buf.as_mut_ptr() as u64,core::mem::size_of_val(buf) as u64,0,0,0,0]))?;
    buf.get(..n as usize)
}
