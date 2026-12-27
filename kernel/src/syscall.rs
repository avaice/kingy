use crate::{audio, disk, display, drives, entropy, fat32::Fat32, font, graphics, kbmp, keyboard, language, launcher, lock, log, memory, net, paging, process, profile, rtc, system_ui, timer, timezone, user};

// アプリからの「int 0x80」の入口
#[cfg(target_arch = "x86")]
#[unsafe(naked)]
pub extern "C" fn syscall_entry() {
    core::arch::naked_asm!(
        "push ds", "push es", "push ebp", "mov ebp, esp", "cld",
        "mov dx, 0x10", "mov ds, dx", "mov es, dx",
        "and esp, -16", "sub esp, 4", "push ecx", "push ecx", "push eax",
        "call {handler}", "mov ecx, [esp+8]", "mov esp, ebp",
        "pop ebp", "pop es", "pop ds", "iretd", handler = sym syscall32,
    )
}

#[cfg(target_arch = "x86")]
extern "C" fn syscall32(number: u32, ptr: u32) -> u64 {
    lock::enter();
    // 先に検証してカーネルスタックへコピーする。処理中にユーザー側のページが消えることもある。
    let args = user_slice(ptr as u64, 48).map(|bytes| unsafe { bytes.as_ptr().cast::<[u64; 6]>().read_unaligned() });
    // EAX の番号は符号拡張する。EXIT は -2。
    let result = args.map_or(ERROR, |args| handle(number as i32 as u64, args));
    lock::release();
    result
}

#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub extern "C" fn syscall_entry() {
    core::arch::naked_asm!(
        "push rax", "push rcx", "push rdx", "push rsi", "push rdi",
        "push r8", "push r9", "push r10", "push r11",
        "cld",
        "mov rdi, rsp",
        "call {handler}",
        "mov [rsp + 64], rax", // 戻り値を、退避してある rax の場所に上書きする
        "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rax",
        "iretq",
        handler = sym syscall_handler,
    )
}

#[cfg(target_arch = "x86_64")]
#[repr(C)]
struct Frame {
    r11: u64,
    r10: u64,
    r9: u64,
    r8: u64,
    rdi: u64,
    rsi: u64,
    rdx: u64,
    rcx: u64,
    rax: u64,
}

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
// 43 は使わない（前の OPEN。関連付けはアプリの側で引く）
const VOLUME: u64 = 44;
const SET_VOLUME: u64 = 45;
const DISK_USAGE: u64 = 46;
const DICTIONARY: u64 = 47;
const SET_IME: u64 = 48;
const PANIC: u64 = 49;
const CONNECTORS: u64 = 50;
const READ_SYSTEM_LOG: u64 = 51;
const READ_SYSCALL_LOG: u64 = 52;
const APPLY_UPDATE: u64 = 53;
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
// シェル（デスクトップのアプリ）だけが使う
const WINDOWS: u64 = 93;
const WINDOW: u64 = 94;
const APPS: u64 = 95;
const RESERVE_AREA: u64 = 96;
const NET_LIGHTS: u64 = 97;
const BATTERY: u64 = 98;
const USER_DICTIONARY: u64 = 99;
const FRAME: u64 = 100;
const FRAME_STYLE: u64 = 101;
const APPEARANCE: u64 = 105;
const APPEND_FILE: u64 = 106;
const RUN_FOLDER: u64 = 107;
const DROP_PERMISSIONS: u64 = 108;
const LOG: u64 = 109;
const SCREENSHOT: u64 = 110;
const OPENERS: u64 = 111;
const FORMAT_DRIVE: u64 = 112;
const RENAME_FILE: u64 = 113;
const LOG_TEXT: u64 = 200; // LOG の1行の長さの上限（バイト）
const INSTALL_APP: u64 = 102;
const REMOVE_APP: u64 = 103;
const RESTART_SHELL: u64 = 104;
const FULLSCREEN_STATE: u64 = 2; // FULLSCREEN に渡すと、今の状態を返す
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
const WIFI_STATUS: u64 = 83;
const WIFI_SCAN: u64 = 84;
const SET_WIFI: u64 = 85;
const RESTART_INSTALLER: u64 = 114;
const TOUCHPAD: u64 = 115;
const SET_TOUCHPAD: u64 = 116;
const WAIT: u64 = 117;
const SET_TIME: u64 = 118;
const KEYBOARD: u64 = 119;
const SET_KEYBOARD: u64 = 120;
const NETWORK_TIME: u64 = 121;
const CONNECTIONS: u64 = 122; // シェルだけが使う
const SPAWN_THREAD: u64 = 123;
const EXIT_THREAD: u64 = 124;
const WAIT_ADDRESS: u64 = 125;
const WAKE_ADDRESS: u64 = 126;
const CORES: u64 = 127;
const WAKE: u64 = 128;
const FIND_SERVICES: u64 = 129;
const DRIVER_TRIAL: u64 = 130;
const DRIVER_SETUP: u64 = 131;
const HID_INFO: u64 = 132;
const EXIT: u64 = u64::MAX - 1;
const ERROR: u64 = u64::MAX;

const APP_DISPLAY_AREA_START_X: usize = 0;
const APP_DISPLAY_AREA_START_Y: usize = graphics::TOP_ROWS;

pub const TEXT_TOP: usize = 10;
const MAX_TEXT: u64 = 256; // 1回で描ける文字数（2560 幅の画面の1行が入る）
const MAX_PATH: u64 = 1024;
const IMAGE_MAX: u64 = 8 << 20; // シェルが渡す枠の絵の大きさの上限（バイト）

// システムコールを呼ぶのに要る権限（user::READ など）。要らないものは 0
fn needs(number: u64) -> u8 {
    match number {
        READ_FILE | READ_FILE_AT | READ_DIR | DISK_USAGE | READ_SYSTEM_LOG | READ_SYSCALL_LOG | DRIVES | WIFI_STATUS | WIFI_SCAN => user::READ,
        WRITE_FILE | APPEND_FILE | DELETE_FILE | RENAME_FILE | CREATE_DIR | INSTALL_APP | REMOVE_APP | FORMAT_DRIVE | SET_DISPLAY | SET_LANGUAGE | SET_IME | SET_VOLUME | SET_TOUCHPAD | SET_KEYBOARD | APPLY_WALLPAPER | SET_TIME | SET_TIMEZONE | SET_WIFI | RESTART_SHELL => user::WRITE,
        DNS_RESOLVE | TCP_CONNECT | TCP_SEND | TCP_RECV | TCP_CLOSE | NETWORK_TIME | FIND_SERVICES => user::EXTERNAL,
        APPLY_UPDATE | RESTART_INSTALLER => user::UPDATE,
        PROFILE_STOP => user::WRITE,
        LAUNCH | RUN_FOLDER | AUDIO_WRITE | AUDIO_STOP | KILL | CLIPBOARD_WRITE | CLIPBOARD_READ => user::INTERACTIVE,
        POWER => user::SYSTEM,
        _ => 0,
    }
}

// アプリの2つ目からのスレッドも呼べる。ほかは、画面やファイルなどを途中まで扱ったまま重ならないように、最初のスレッドだけ
fn any_thread(number: u64) -> bool {
    matches!(number, TIME | TICKS_PER_SECOND | ENTROPY | MEMORY | GROW | RESERVE | RELEASE | DISCARD | RESIDENT | LANGUAGE | LOG | WAIT | SPAWN_THREAD | EXIT_THREAD | WAIT_ADDRESS | WAKE_ADDRESS | CORES | WAKE | PANIC | EXIT)
}

// システムコールの名前（ログに出す）
pub fn name(number: u64) -> &'static [u8] {
    match number {
        WRITE => b"WRITE", PRINT => b"PRINT", RECT => b"RECT", CLEAR => b"CLEAR", DRAW_KBMP => b"DRAW_KBMP",
        GET_KEY_CODE => b"GET_KEY_CODE", PRINT_SMALL => b"PRINT_SMALL", DNS_RESOLVE => b"DNS_RESOLVE",
        TCP_CONNECT => b"TCP_CONNECT", TCP_SEND => b"TCP_SEND", TCP_RECV => b"TCP_RECV", TCP_CLOSE => b"TCP_CLOSE",
        SCREEN_SIZE => b"SCREEN_SIZE", TIME => b"TIME", ENTROPY => b"ENTROPY", GROW => b"GROW", FIT_TEXT => b"FIT_TEXT",
        BEGIN_FRAME => b"BEGIN_FRAME", PRESENT_FRAME => b"PRESENT_FRAME", READ_FILE => b"READ_FILE", READ_FILE_AT => b"READ_FILE_AT",
        WRITE_FILE => b"WRITE_FILE", APPEND_FILE => b"APPEND_FILE", DELETE_FILE => b"DELETE_FILE", READ_DIR => b"READ_DIR", CREATE_DIR => b"CREATE_DIR",
        CALL => b"CALL", REPLY => b"REPLY", DISPLAY => b"DISPLAY", RESOLUTIONS => b"RESOLUTIONS",
        SET_DISPLAY => b"SET_DISPLAY", PROCESSES => b"PROCESSES", MEMORY => b"MEMORY", LANGUAGE => b"LANGUAGE",
        SET_LANGUAGE => b"SET_LANGUAGE", TICKS_PER_SECOND => b"TICKS_PER_SECOND", PROFILE_START => b"PROFILE_START",
        PROFILE_STOP => b"PROFILE_STOP", SURFACE => b"SURFACE", PRESENT => b"PRESENT", AUDIO_WRITE => b"AUDIO_WRITE",
        AUDIO_QUEUED => b"AUDIO_QUEUED", AUDIO_STOP => b"AUDIO_STOP", VOLUME => b"VOLUME",
        SET_VOLUME => b"SET_VOLUME", DISK_USAGE => b"DISK_USAGE", DICTIONARY => b"DICTIONARY", SET_IME => b"SET_IME",
        TOUCHPAD => b"TOUCHPAD", SET_TOUCHPAD => b"SET_TOUCHPAD", KEYBOARD => b"KEYBOARD", SET_KEYBOARD => b"SET_KEYBOARD", WAIT => b"WAIT",
        SET_TIME => b"SET_TIME", NETWORK_TIME => b"NETWORK_TIME", FIND_SERVICES => b"FIND_SERVICES",
        PANIC => b"PANIC", CONNECTORS => b"CONNECTORS", READ_SYSTEM_LOG => b"READ_SYSTEM_LOG",
        READ_SYSCALL_LOG => b"READ_SYSCALL_LOG", APPLY_UPDATE => b"APPLY_UPDATE",
        POLL_CLOSE_REQUEST => b"POLL_CLOSE_REQUEST", POLL_CLICK => b"POLL_CLICK",
        POLL_POINTER => b"POLL_POINTER", APP_NAME => b"APP_NAME", READ_SELF => b"READ_SELF", POWER => b"POWER",
        PERMISSIONS => b"PERMISSIONS", FONT => b"FONT",
        WINDOWS => b"WINDOWS", WINDOW => b"WINDOW", APPS => b"APPS", RESERVE_AREA => b"RESERVE_AREA", NET_LIGHTS => b"NET_LIGHTS", CONNECTIONS => b"CONNECTIONS", BATTERY => b"BATTERY", USER_DICTIONARY => b"USER_DICTIONARY", FRAME => b"FRAME", FRAME_STYLE => b"FRAME_STYLE", SCREENSHOT => b"SCREENSHOT", APPEARANCE => b"APPEARANCE",
        FULLSCREEN => b"FULLSCREEN", WINDOW_SIZE => b"WINDOW_SIZE", RESIZE_WINDOW => b"RESIZE_WINDOW", KILL => b"KILL", SYSTEM_INFO => b"SYSTEM_INFO", DRIVER_TRIAL => b"DRIVER_TRIAL", DRIVER_SETUP => b"DRIVER_SETUP", HID_INFO => b"HID_INFO",
        CLIPBOARD_WRITE => b"CLIPBOARD_WRITE", CLIPBOARD_READ => b"CLIPBOARD_READ", DRIVES => b"DRIVES", APPLY_WALLPAPER => b"APPLY_WALLPAPER", REVISION => b"REVISION", LAUNCH => b"LAUNCH", OVERLAY => b"OVERLAY", FOCUSED => b"FOCUSED",
        LOCK_POINTER => b"LOCK_POINTER", POLL_MOTION => b"POLL_MOTION",
        RESERVE => b"RESERVE", RELEASE => b"RELEASE", DISCARD => b"DISCARD", RESIDENT => b"RESIDENT",
        SPAWN_CHILD => b"SPAWN_CHILD", PLACE_CHILD => b"PLACE_CHILD", SEND => b"SEND", RECEIVE => b"RECEIVE",
        CHILD_FOCUS => b"CHILD_FOCUS", PARENT => b"PARENT", TIMEZONE => b"TIMEZONE", SET_TIMEZONE => b"SET_TIMEZONE",
        WIFI_STATUS => b"WIFI_STATUS", WIFI_SCAN => b"WIFI_SCAN", SET_WIFI => b"SET_WIFI", RESTART_INSTALLER => b"RESTART_INSTALLER",
        INSTALL_APP => b"INSTALL_APP", REMOVE_APP => b"REMOVE_APP", RESTART_SHELL => b"RESTART_SHELL", RUN_FOLDER => b"RUN_FOLDER", DROP_PERMISSIONS => b"DROP_PERMISSIONS", LOG => b"LOG", OPENERS => b"OPENERS", FORMAT_DRIVE => b"FORMAT_DRIVE", RENAME_FILE => b"RENAME_FILE",
        SPAWN_THREAD => b"SPAWN_THREAD", EXIT_THREAD => b"EXIT_THREAD", WAIT_ADDRESS => b"WAIT_ADDRESS", WAKE_ADDRESS => b"WAKE_ADDRESS", CORES => b"CORES", WAKE => b"WAKE",
        EXIT => b"EXIT",
        _ => b"?",
    }
}

// ログに残した番号（u8）の名前
pub fn logged_name(number: u8) -> &'static [u8] {
    name(if number == 255 { EXIT } else { number as u64 })
}

// 描画・入力・時刻取得のように繰り返し呼ばれるものは、ログでは続けて届いた分をまとめる
fn noisy(number: u64) -> bool {
    matches!(number, WRITE | PRINT | RECT | CLEAR | DRAW_KBMP | PRINT_SMALL | FIT_TEXT | BEGIN_FRAME | PRESENT_FRAME | SURFACE | PRESENT | SCREEN_SIZE | DISPLAY | LANGUAGE | REVISION | FOCUSED | GET_KEY_CODE | TIME | POLL_CLOSE_REQUEST | POLL_CLICK | POLL_POINTER | POLL_MOTION | SEND | RECEIVE | PLACE_CHILD | WIFI_STATUS | WINDOWS | NET_LIGHTS | CONNECTIONS | SCREENSHOT | WAIT | WAIT_ADDRESS | WAKE_ADDRESS | WAKE | NETWORK_TIME | FIND_SERVICES)
}

// ログに残す。戻り値が ERROR なら（GET_KEY_CODE は、キーがないときの普通の返事）、イベントのログにも書く
fn record(number: u64, args: &[u64; 6], ret: u64, denied: bool) {
    let error = denied || (ret == ERROR && !matches!(number, GET_KEY_CODE | RECEIVE | PARENT | POLL_MOTION));
    let task = process::current();
    let app = process::current_app();
    let now = timer::ticks() as u32;
    let new = log::call(log::Call {
        ret,
        args: [args[0], args[1], args[2]],
        first: now,
        last: now,
        count: 1,
        number: number.min(255) as u8, // EXIT（u64::MAX - 1）は 255
        task: task as u16,
        app: app as u8,
        error,
        noisy: noisy(number),
    });
    if error && new {
        let reason: &[u8] = if denied { b" denied " } else { b" failed " };
        log::line(&[log::Part::Text(b"syscall "), log::Part::Text(name(number)), log::Part::Text(reason), log::Part::Text(launcher::name(app))]);
    }
}

// rax=番号, rdi, rsi, rdx, r10, r8, r9 = 引数1〜6
#[cfg(target_arch = "x86_64")]
extern "C" fn syscall_handler(frame: &Frame) -> u64 {
    let args = [frame.rdi, frame.rsi, frame.rdx, frame.r10, frame.r8, frame.r9];
    lock::enter();
    let result = handle(frame.rax, args);
    lock::release();
    result
}

// ファイルや背景、音量が変わるたびに増える。デスクトップが読み直すかを調べる
static mut CHANGES: u64 = 0;

// 時計やタイムゾーンを変えるたびに増える
static mut CLOCK_CHANGES: u64 = 0;

pub fn changed() {
    unsafe { CHANGES += 1 };
    process::wake_all(); // アプリは REVISION を見て読み直す
}

fn handle(number: u64, args: [u64; 6]) -> u64 {
    if process::trial_start(process::current()).is_some() {
        process::finish_close_request();
        if number == DRIVER_SETUP {
            return process::driver_operation(args).unwrap_or(ERROR);
        }
        if !matches!(number, GROW | RESERVE | RELEASE | DISCARD | RESIDENT | REPLY | EXIT | PANIC | TIME | TICKS_PER_SECOND) {
            return ERROR;
        }
    }
    if !process::is_first_thread() {
        process::finish_close_request(); // 最初のスレッドが、終わるのを待っている
        if !any_thread(number) {
            record(number, &args, ERROR, false);
            return ERROR;
        }
    }
    if matches!(number, WRITE_FILE | APPEND_FILE | DELETE_FILE | RENAME_FILE | CREATE_DIR | INSTALL_APP | REMOVE_APP | FORMAT_DRIVE | APPLY_WALLPAPER) {
        changed();
    }
    let needed = needs(number);
    if process::permissions() & needed != needed {
        record(number, &args, ERROR, true);
        process::deny(); // コネクタに書いていない権限を使おうとした
    }
    if number == EXIT || number == PANIC {
        record(number, &args, args[0], false); // 返ってこないので、先に残す
    }
    let result = dispatch(number, &args);
    record(number, &args, result, false);
    process::finish_close_request();
    process::exit_if_doomed();
    result
}

fn dispatch(number: u64, args: &[u64; 6]) -> u64 {
    match number {
        WRITE => on_canvas(|| write(args[0], args[1])),
        PRINT => on_canvas(|| print(args[0], args[1], args[2], args[3], args[4])),
        RECT => on_canvas(|| rect(args[0], args[1], args[2], args[3], args[4])),
        CLEAR => on_canvas(clear),
        DRAW_KBMP => on_canvas(|| draw_kbmp(args[0], args[1], args[2], args[3], args[4], args[5])),
        GET_KEY_CODE => get_key_code(),
        WAIT => {
            process::sleep(args[0]);
            0
        }
        PRINT_SMALL => on_canvas(|| print_small(args[0], args[1], args[2], args[3], args[4])),
        DNS_RESOLVE => dns_resolve(args[0], args[1], args[2], args[3] == 1, args[4] != 0),
        TCP_CONNECT => tcp_connect(args[0], args[1], args[2] != 0),
        TCP_SEND => tcp_send(args[0], args[1], args[2], args[3] != 0),
        TCP_RECV => tcp_recv(args[0], args[1], args[2], args[3] != 0),
        TCP_CLOSE => tcp_close(args[0]),
        SCREEN_SIZE => {
            let (width, height) = crate::desktop::client_size(process::current());
            ((width as u64) << 32) | height as u64
        }
        TIME if args[0] != 0 => unsafe { CLOCK_CHANGES },
        TIME => rtc::now(),
        SET_TIME => {
            if !rtc::set(args[0]) {
                return ERROR;
            }
            unsafe { CLOCK_CHANGES += 1 };
            0
        }
        NETWORK_TIME => match user_text(args[0], args[1]).map(|server| net::socket::network_time(&server)) {
            Some(None) => NET_NOT_YET,
            Some(Some(Ok(time))) => time,
            _ => ERROR,
        },
        FIND_SERVICES => match user_text(args[0], args[1]).zip(user_slice_mut(args[2], args[3])).map(|(questions, buf)| net::socket::find(&questions, buf)) {
            Some(None) => NET_NOT_YET,
            Some(Some(Ok(size))) => size as u64,
            _ => ERROR,
        },
        ENTROPY => read_entropy(args[0], args[1]),
        GROW => grow(args[0]),
        RESERVE => crate::reserve::reserve(process::current(), args[0] as usize, args[1] == 1).map_or(ERROR, |addr| addr as u64),
        RELEASE => if !process::doomed() && crate::reserve::release(args[0] as usize, args[1] as usize) { 0 } else { ERROR },
        DISCARD => if !process::doomed() && crate::reserve::discard(args[0] as usize, args[1] as usize) { 0 } else { ERROR },
        RESIDENT => process::resident_pages() as u64,
        FIT_TEXT => fit_text(args[0], args[1], args[2], args[3] != 0),
        BEGIN_FRAME => if process::begin_frame() { 0 } else { ERROR },
        PRESENT_FRAME => if process::present_frame() { 0 } else { ERROR },
        READ_FILE => read_file(args[0], args[1], args[2], args[3]),
        READ_FILE_AT => read_file_at(args[0], args[1], args[2], args[3], args[4]),
        WRITE_FILE => write_file(args[0], args[1], args[2], args[3]),
        APPEND_FILE => append_file(args[0], args[1], args[2], args[3]),
        DELETE_FILE => with_path(args[0], args[1], |fs, path| {
            writable(fs, path)?;
            launcher::written(fs, path);
            fs.delete(path).map(|()| 0)
        }),
        RENAME_FILE => rename_file(args[0], args[1], args[2], args[3]),
        READ_DIR => read_dir(args[0], args[1], args[2], args[3]),
        CREATE_DIR => with_path(args[0], args[1], |fs, path| {
            writable(fs, path)?;
            fs.create_dir(path).map(|()| 0)
        }),
        CALL => call(args[0], args[1], args[2], args[3], args[4], args[5]),
        REPLY => reply(args[0], args[1]),
        DISPLAY => ((graphics::scale() as u64) << 32) | ((graphics::pixel_width() as u64) << 16) | graphics::pixel_height() as u64,
        RESOLUTIONS => resolutions(args[0], args[1]),
        SET_DISPLAY => display::set(args[0] as usize, args[1] as usize, args[2] as usize, args[3] != 0).map_or(ERROR, |()| 0),
        PROCESSES => processes(args[0], args[1]),
        KILL => if process::kill(args[0] as usize) { 0 } else { ERROR },
        HID_INFO => user_slice_mut(args[0],args[1]).map_or(ERROR,crate::hid::inventory),
        DRIVER_TRIAL => {
            let Some(buf) = user_slice_mut(args[0], args[1]) else { return ERROR };
            if !process::begin_trial() { return ERROR; }
            crate::pci::inventory(buf)
        }
        SYSTEM_INFO => system_info(args[0], args[1]),
        CLIPBOARD_WRITE => clipboard_write(args[0], args[1], args[2], args[3] != 0),
        CLIPBOARD_READ => clipboard_read(args[0], args[1], args[2]),
        DRIVES => drives(args[0], args[1], args[2] != 0),
        FORMAT_DRIVE => format_drive(args[0], args[1], args[2], args[3]),
        APPLY_WALLPAPER => 0, // 背景はデスクトップのアプリが描く。REVISION で知る
        REVISION => unsafe { CHANGES },
        LAUNCH => launch_app(args[0], args[1], args[2], args[3]),
        RUN_FOLDER => run_folder(args[0], args[1], args[2]),
        OVERLAY => overlay(args[0], args[1], args[2]),
        WINDOWS if process::is_desktop(process::current()) => windows(args[0], args[1]),
        WINDOW if process::is_desktop(process::current()) => window(args[0] as usize, args[1]),
        FRAME if process::is_desktop(process::current()) => user_slice(args[1], args[2])
            .filter(|_| args[2] <= IMAGE_MAX)
            .is_some_and(|rgba| crate::desktop::set_frame(args[0] as usize, rgba, args[3] as usize, args[4] as usize, args[5]))
            .then_some(0)
            .unwrap_or(ERROR),
        APPEARANCE => crate::desktop::appearance() as u64,
        FRAME_STYLE if process::is_desktop(process::current()) => {
            let byte = |i: u32| (args[0] >> (8 * i) & 0xFF) as usize;
            let layout = crate::desktop::Layout {
                title: byte(0),
                edge: byte(1),
                button: (byte(2), byte(3)),
                gap: byte(4),
                right: byte(5),
                top: byte(6),
                close: byte(7),
                effects: args[4] as u8,
                radius: (args[5] as usize).min(16),
            };
            user_slice(args[1], args[2])
                .filter(|_| args[2] <= IMAGE_MAX)
                .is_some_and(|rgba| crate::desktop::set_style(layout, rgba, args[3] as usize))
                .then_some(0)
                .unwrap_or(ERROR)
        }
        SCREENSHOT if process::is_desktop(process::current()) => user_slice_mut(args[0], args[1]).map_or(ERROR, |buf| crate::screenshot::read(buf) as u64),
        APPS => apps(args[0], args[1], launcher::visible),
        OPENERS => openers(args[0], args[1], args[2], args[3]),
        RESERVE_AREA if process::is_desktop(process::current()) => {
            crate::desktop::reserve(args[0] as usize);
            0
        }
        NET_LIGHTS => net::tcp::lights().iter().enumerate().fold(0, |bits, (i, light)| {
            bits | (match light {
                net::tcp::Light::Free => 0,
                net::tcp::Light::Open => 1,
                net::tcp::Light::Busy => 2,
            }) << (2 * i)
        }),
        CONNECTIONS if process::is_desktop(process::current()) => connections(args[0], args[1]),
        BATTERY => crate::acpi::power().map_or(0, |power| {
            (power.minutes.unwrap_or(0) as u64) << 16 | (power.percent.is_some() as u64) << 9 | (power.ac as u64) << 8 | power.percent.unwrap_or(0) as u64
        }),
        FOCUSED => {
            let (task, foreground) = (process::current(), process::foreground());
            (task == foreground || task == crate::embed::key_reader(foreground)) as u64
        }
        MEMORY => {
            let (used, total) = memory::usage();
            ((used as u64) << 32) | total as u64
        }
        LANGUAGE => language::current() as u64,
        SET_LANGUAGE => language::set(args[0]).map_or(ERROR, |()| 0),
        TIMEZONE => timezone_name(args[0], args[1]),
        SET_TIMEZONE => user_text(args[0], args[1]).map_or(ERROR, |name| {
            timezone::set(&name);
            unsafe { CLOCK_CHANGES += 1 };
            0
        }),
        WIFI_STATUS => wifi_status(args[0], args[1]),
        WIFI_SCAN => if net::wifi::scan() { 0 } else { ERROR },
        SET_WIFI => match (user_text(args[0], args[1]), user_text(args[2], args[3])) {
            (Some(ssid), Some(password)) if net::wifi::connect(&ssid, &password) => 0,
            _ => ERROR,
        },
        TICKS_PER_SECOND => timer::tsc_hz(),
        PROFILE_START => if profile::start(process::current()) { 0 } else { ERROR },
        PROFILE_STOP => profile_stop(args[0], args[1]),
        SURFACE => surface(args[0]),
        PRESENT => if process::present(args[0] as usize, args[1] as usize, args[2] as usize, args[3] as usize) { 0 } else { ERROR },
        AUDIO_WRITE => user_slice(args[0], args[1]).and_then(audio::write).map_or(ERROR, |bytes| bytes as u64),
        AUDIO_QUEUED => audio::queued().map_or(ERROR, |bytes| bytes as u64),
        AUDIO_STOP => audio::stop().map_or(ERROR, |bytes| bytes as u64),
        // 本体が音量を持つ機種なら本体の音量で、bit 16 を立てる。bit 17 は消音
        VOLUME => {
            let (volume, hardware) = audio::hardware_volume().map_or((audio::volume(), false), |volume| (volume, true));
            (volume.muted as u64) << 17 | (hardware as u64) << 16 | (volume.max as u64) << 8 | volume.level as u64
        }
        SET_VOLUME => {
            audio::set_volume(args[0] as usize);
            0
        }
        // トラックパッドの設定。bit 17 はあること、bit 16 はタップでクリック
        TOUCHPAD => crate::touchpad::settings().map_or(0, |settings| {
            1 << 17 | (settings.tap as u64) << 16 | (::touchpad::MAX_SPEED as u64) << 8 | settings.speed as u64
        }),
        SET_TOUCHPAD => {
            crate::touchpad::set(args[0], args[1] != 0);
            changed();
            0
        }
        // キーボードの設定。bit 0 は JIS 配列、bit 1 は Ctrl と Super の入れ替え
        KEYBOARD => {
            let settings = keyboard::settings();
            (settings.swap as u64) << 1 | settings.jis as u64
        }
        SET_KEYBOARD => {
            keyboard::set(keyboard::Settings { jis: args[0] != 0, swap: args[1] != 0 });
            0
        }
        DISK_USAGE => launcher::fs().and_then(|fs| disk::locked(|| fs.usage())).map_or(ERROR, |(used, total)| (used << 32) | total),
        DICTIONARY => dictionary(args[0], args[1], args[2]),
        USER_DICTIONARY => user_dictionary(args[0], args[1]),
        SET_IME => {
            keyboard::set_toggle(args[0]);
            changed(); // ユーザー辞書が書き換えられたかもしれない。アプリは REVISION を見て読み直す
            0
        }
        CONNECTORS => connectors(args[0], args[1]),
        APP_NAME => app_name(args[0], args[1]),
        READ_SELF => read_self(args[0], args[1]),
        READ_SYSTEM_LOG | READ_SYSCALL_LOG => read_log(number, args[0], args[1]),
        APPLY_UPDATE => apply_update(args[0], args[1]),
        RESTART_INSTALLER => crate::update::restart_installer(),
        INSTALL_APP => install_app(args[0], args[1], args[2], args[3]),
        REMOVE_APP => remove_app(args[0], args[1]),
        RESTART_SHELL => process::restart_shell(),
        POLL_CLOSE_REQUEST => process::poll_close_request() as u64,
        LOCK_POINTER => lock_pointer(args[0] != 0),
        POLL_MOTION => poll_motion(),
        POLL_POINTER if process::parent_of(process::current()).is_some() => {
            let parent = process::parent_of(process::current());
            if parent != Some(process::foreground()) || process::at_home() || process::confirming() {
                0
            } else {
                crate::embed::pop_event(process::current()).unwrap_or(0)
            }
        }
        POLL_POINTER if process::is_desktop(process::current()) && !process::confirming() => {
            // 重ねた表示（バーやメニュー）の上の知らせは、前面でなくても受け取る
            match crate::desktop::pop_shell_event() {
                Some(event) => event,
                None if process::current() == process::foreground() => crate::desktop::pop_event().unwrap_or(0),
                None => 0,
            }
        }
        POLL_CLICK | POLL_POINTER => {
            if process::current() != process::foreground() || process::at_home() || process::confirming() {
                0
            } else if number == POLL_CLICK {
                crate::desktop::pop_click().map_or(0, |click| click + 1)
            } else {
                crate::desktop::pop_event().unwrap_or(0)
            }
        }
        PANIC => {
            let text = user_slice(args[0], args[1].min(system_ui::PANIC_TEXT as u64)).unwrap_or(&[]);
            log::line(&[log::Part::Text(b"panic "), log::Part::Text(launcher::name(process::current_app())), log::Part::Text(b": "), log::Part::Text(text)]);
            system_ui::set_panic(text);
            process::exit(user::PANIC, None)
        }
        POWER => power(args[0]),
        PERMISSIONS => process::permissions() as u64,
        LOG => {
            let Some(text) = user_text(args[0], args[1].min(LOG_TEXT)) else { return ERROR };
            let text = &text[..text.iter().position(|&b| b == b'\n').unwrap_or(text.len())];
            log::line(&[log::Part::Text(launcher::name(process::current_app())), log::Part::Text(b": "), log::Part::Text(text)]);
            0
        }
        DROP_PERMISSIONS => {
            process::drop_permissions(args[0] as u8);
            process::permissions() as u64
        }
        FONT => font(args[0], args[1], args[2]),
        FULLSCREEN => fullscreen(args[0]),
        WINDOW_SIZE => crate::desktop::outer_size(process::current()).map_or(ERROR, pack_size),
        RESIZE_WINDOW => {
            let (width, height) = (args[0].min(u32::MAX as u64) as usize, args[1].min(u32::MAX as u64) as usize);
            crate::desktop::resize(process::current(), width, height).map_or(ERROR, pack_size)
        }
        SPAWN_CHILD => user_text(args[0], args[1].min(MAX_PATH)).and_then(|argument| process::spawn_child(&argument)).map_or(ERROR, |task| task as u64),
        PLACE_CHILD => place_child(args[0], args[1], args[2]),
        SEND => user_slice(args[1], args[2])
            .filter(|data| crate::embed::send(process::current(), args[0] as usize, data))
            .map_or(ERROR, |_| 0),
        RECEIVE => receive(args[0], args[1], args[2]),
        CHILD_FOCUS => if crate::embed::focus(process::current(), args[0] as usize) { 0 } else { ERROR },
        PARENT => process::parent_of(process::current()).map_or(ERROR, |parent| parent as u64),
        SPAWN_THREAD => spawn_thread(args[0], args[1], args[2]).map_or(ERROR, |()| 0),
        EXIT_THREAD => exit_thread(args[0]),
        WAIT_ADDRESS => match word(args[0]) {
            Some(word) if *word == args[1] as u32 => !process::sleep_on(args[0] as usize, args[2]) as u64,
            Some(_) => 0,
            None => ERROR,
        },
        WAKE_ADDRESS => process::wake_address(args[0] as usize, args[1] as usize) as u64,
        CORES => crate::cores::count() as u64,
        WAKE => {
            process::wake(process::current());
            0
        }
        EXIT => process::exit(args[0], None),
        _ => ERROR, // 知らない番号
    }
}

fn pack_size((width, height): (usize, usize)) -> u64 {
    ((width as u64) << 32) | height as u64
}

// アプリは自分のバッファに描く。完成した内容をウィンドウに反映する。
fn on_canvas(draw: impl FnOnce() -> u64) -> u64 {
    if !process::has_screen() {
        return ERROR;
    }
    graphics::set_canvas(process::canvas());
    let result = draw();
    graphics::set_canvas(None);
    if result != ERROR {
        process::canvas_changed();
    }
    result
}

fn user_slice(addr: u64, len: u64) -> Option<&'static [u8]> {
    if len == 0 {
        return Some(&[]); // 空のスライスの番地は、でたらめなことがある
    }
    let end = addr.checked_add(len)?;
    if len > isize::MAX as u64 || addr < paging::USER_BASE as u64 || end > paging::USER_END {
        return None;
    }
    // ページのない番地にさわると、カーネルの中のページフォルトになって OS ごと止まる
    if !paging::user_buffer_mapped(process::space(), addr as usize, len as usize) {
        return None;
    }
    Some(unsafe { core::slice::from_raw_parts(addr as *const u8, len as usize) })
}

// カーネルが書いてよい、アプリの場所。共有のフォントやアプリの読み取り専用の部分にかかるものは書かせない
fn user_slice_mut(addr: u64, len: u64) -> Option<&'static mut [u8]> {
    if len == 0 {
        return Some(&mut []); // 番地が 0 だと、Some のつもりでも None になる
    }
    user_slice(addr, len)?;
    if addr < user::SHARED_END as u64 && addr + len > user::SHARED_BASE as u64 {
        return None;
    }
    if addr < (paging::USER_BASE + process::shared()) as u64 {
        return None; // ほかのタスクと共有している、アプリの読み取り専用の部分
    }
    Some(unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, len as usize) })
}

// アプリの短い文字列（パスや名前）の写し
//   確かめてから使うまでの間に、ほかのスレッドに書き換えられないように、カーネルに写してから使う
struct Text {
    bytes: [u8; MAX_PATH as usize],
    len: usize,
}

impl core::ops::Deref for Text {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

fn user_text(addr: u64, len: u64) -> Option<Text> {
    let from = user_slice(addr, len).filter(|_| len <= MAX_PATH)?;
    let mut text = Text { bytes: [0; MAX_PATH as usize], len: from.len() };
    text.bytes[..from.len()].copy_from_slice(from);
    Some(text)
}

fn spawn_thread(entry: u64, stack: u64, argument: u64) -> Option<()> {
    const FIRST: u64 = 32; // 最初に積むもの（user::enter）
    let app = paging::USER_BASE as u64..(paging::USER_BASE + user::APP_SIZE) as u64;
    if !app.contains(&entry) {
        return None;
    }
    user_slice_mut(stack.checked_sub(FIRST)?, FIRST)?;
    process::spawn_thread(entry as usize, stack as usize, argument as usize)
}

// addr に 1 を書き、そこで待っているスレッドを起こして、動いているスレッドを終わらせる
fn exit_thread(addr: u64) -> u64 {
    let Some(word) = word(addr) else { return ERROR };
    if process::is_first_thread() {
        return ERROR;
    }
    *word = 1;
    process::wake_address(addr as usize, usize::MAX);
    process::exit_thread();
    ERROR
}

// アプリの番地 addr にある u32
fn word(addr: u64) -> Option<&'static mut u32> {
    let bytes = user_slice_mut(addr, 4).filter(|_| addr % 4 == 0)?;
    Some(unsafe { &mut *bytes.as_mut_ptr().cast() })
}

// アプリが描ける範囲の大きさ（ウィンドウの中）
fn app_width() -> usize {
    crate::desktop::client(process::current()).0
}

fn app_height() -> usize {
    crate::desktop::client(process::current()).1
}

fn screen_pos(x: u64, y: u64) -> Option<(usize, usize)> {
    if x >= app_width() as u64 || y >= app_height() as u64 {
        return None;
    }
    Some((x as usize + APP_DISPLAY_AREA_START_X, y as usize + APP_DISPLAY_AREA_START_Y))
}

fn write(addr: u64, len: u64) -> u64 {
    let y = process::text_y();
    let result = print(addr, len, 10, *y as u64, graphics::color::WHITE as u64);
    if result != ERROR {
        *y += font::LINE;
    }
    result
}

fn print(addr: u64, len: u64, x: u64, y: u64, color: u64) -> u64 {
    if len > MAX_TEXT {
        return ERROR;
    }
    let Some(text) = user_text(addr, len) else {
        return ERROR;
    };
    let Some((x, y)) = screen_pos(x, y) else {
        return ERROR;
    };
    font::draw_text(x, y, &text, color as u8);
    0
}

fn print_small(addr: u64, len: u64, x: u64, y: u64, color: u64) -> u64 {
    if len > MAX_TEXT {
        return ERROR;
    }
    let Some(text) = user_text(addr, len) else {
        return ERROR;
    };
    let Some((x, y)) = screen_pos(x, y) else {
        return ERROR;
    };
    font::draw_small_text(x, y, &text, color as u8);
    0
}

fn fit_text(addr: u64, len: u64, width: u64, small: bool) -> u64 {
    if len > MAX_TEXT + 3 {
        return ERROR;
    }
    let Some(text) = user_text(addr, len) else {
        return ERROR;
    };
    let (bytes, pixels) = font::fit(&text, MAX_TEXT as usize, width as usize, small);
    ((bytes as u64) << 32) | pixels as u64
}

fn rect(x: u64, y: u64, width: u64, height: u64, color: u64) -> u64 {
    let Some((x, y)) = screen_pos(x, y) else {
        return ERROR;
    };
    graphics::rect(x, y, width as usize, height as usize, color as u8);
    0
}


const KBMP_HEADER: u64 = 8;
const KBMP_MAX_SCALE: u64 = 16;



fn draw_kbmp(addr: u64, len: u64, x: u64, y: u64, scale: u64, transparent: u64) -> u64 {
    let Some(bytes) = user_slice(addr, len) else {
        return ERROR;
    };
    if len < KBMP_HEADER || scale == 0 || scale > KBMP_MAX_SCALE {
        return ERROR;
    }
    let Some((x, y)) = screen_pos(x, y) else {
        return ERROR;
    };
    let kbmp = kbmp::read_kbmp(bytes);
    // ヘッダに書かれた大きさの分だけ画素が揃っているか
    let stride = (kbmp.width as usize + 1) / 2;
    if kbmp.pixels.len() < stride * kbmp.height as usize {
        return ERROR;
    }
    kbmp::draw_kbmp(kbmp, x, y, scale as usize, transparent != 0);
    0
}

fn get_key_code() -> u64 {
    if let Some(code) = process::pop_key() {
        let layout = if keyboard::settings().jis { keyboard::JIS } else { 0 };
        return (layout | code as u16) as u64;
    }
    process::schedule(); // キーが無ければ、他のタスクに順番を譲る
    ERROR
}

// アプリの画面を消して、文字を書く位置を一番上に戻す
fn clear() -> u64 {
    graphics::rect(APP_DISPLAY_AREA_START_X, APP_DISPLAY_AREA_START_Y, app_width(), app_height(), graphics::color::BLACK);
    *process::text_y() = TEXT_TOP;
    0
}

// ネットワーク。IPアドレスは 4byte を1つの数にして受け渡す（1.2.3.4 → 0x01020304）
// TCP の接続は、tcp_connect が返す番号（handle）で指す

const NET_NOT_YET: u64 = u64::MAX - 1; // 待たない呼び出しで、まだ分からない・つながっていない・届いていない

// no_wait なら、分かるまで同じ名前で呼び直す
fn dns_resolve(addr: u64, len: u64, detail: u64, frame_diagnostics: bool, no_wait: bool) -> u64 {
    let Some(name) = user_text(addr, len) else {
        return ERROR;
    };
    match net::socket::resolve(&name, !no_wait) {
        None => NET_NOT_YET,
        Some(Ok(ip)) => u32::from_be_bytes(ip) as u64,
        Some(Err(error)) => error.code(detail, frame_diagnostics),
    }
}

// no_wait なら、つながるのを待たずに戻る
fn tcp_connect(ip: u64, port: u64, no_wait: bool) -> u64 {
    if ip > u32::MAX as u64 || port > u16::MAX as u64 {
        return ERROR;
    }
    match net::socket::connect(process::current(), (ip as u32).to_be_bytes(), port as u16, !no_wait) {
        Some(id) => id as u64,
        None => ERROR,
    }
}

// no_wait なら、送信バッファに入る分だけ受け付けてすぐ戻る。len が 0 なら、つながったかを返す
fn tcp_send(handle: u64, addr: u64, len: u64, no_wait: bool) -> u64 {
    let Some(data) = user_slice(addr, len) else {
        return ERROR;
    };
    if no_wait && data.is_empty() {
        return match net::socket::connected(process::current(), handle as usize) {
            None => NET_NOT_YET,
            Some(true) => 0,
            Some(false) => ERROR,
        };
    }
    net::socket::send(process::current(), handle as usize, data, !no_wait).map_or(ERROR, |n| n as u64)
}

// 0 が返ったら、相手が送り終わった。no_wait なら、届いている分だけ受け取ってすぐ戻る
fn tcp_recv(handle: u64, addr: u64, len: u64, no_wait: bool) -> u64 {
    let Some(buf) = user_slice_mut(addr, len) else {
        return ERROR;
    };
    match net::socket::recv(process::current(), handle as usize, buf, !no_wait) {
        net::socket::Recv::Data(n) => {
            process::wake(process::current()); // 読み残しがあるかもしれない
            n as u64
        }
        net::socket::Recv::Finished => 0,
        net::socket::Recv::Empty if no_wait => NET_NOT_YET,
        _ => ERROR, // 切れたか、待っても届かなかった
    }
}

fn tcp_close(handle: u64) -> u64 {
    net::socket::close(process::current(), handle as usize);
    0
}

// 乱数の種になる値を buf に写す（最大 256byte）
fn read_entropy(addr: u64, len: u64) -> u64 {
    let Some(buf) = user_slice_mut(addr, len).filter(|_| len <= 256) else {
        return ERROR;
    };
    entropy::read(buf);
    0
}

// 0: 電源を切る、1: 再起動、2: スリープ
fn power(kind: u64) -> u64 {
    if kind > 2 {
        return ERROR;
    }
    if kind == 2 {
        crate::power::request_sleep();
        return 0;
    }
    process::move_to_first_core(); // ディスクを片付けた後に、ほかのタスクに替わらないように
    if kind == 0 {
        disk::locked(disk::shutdown);
        crate::power::shutdown()
    }
    disk::locked(disk::sync);
    crate::power::restart()
}

fn apply_update(addr: u64, len: u64) -> u64 {
    use crate::remote_update::{PACKAGE_LIMIT, PREFIX_SIZE};
    if len > (PACKAGE_LIMIT + PREFIX_SIZE) as u64 {
        return ERROR;
    }
    let Some(package) = user_slice(addr, len) else {
        return ERROR;
    };
    crate::update::apply(package)
}

fn read_log(number: u64, addr: u64, len: u64) -> u64 {
    if len == 0 {
        return 0;
    }
    if addr < paging::USER_BASE as u64 || addr.checked_add(len).is_none_or(|end| end > paging::USER_END) {
        return ERROR;
    }
    let question = if number == READ_SYSCALL_LOG {
        language::text(b"Allow access to the syscall log?", "システムコールログの読み取りを許可しますか？".as_bytes())
    } else {
        language::text(b"Allow access to the system log?", "システムログの読み取りを許可しますか？".as_bytes())
    };
    if !process::confirm(question) {
        return ERROR;
    }

    if number == READ_SYSCALL_LOG {
        read_syscall_log(addr as usize, len as usize)
    } else {
        read_system_log(addr as usize, len as usize)
    }
}

fn read_system_log(addr: usize, len: usize) -> u64 {
    let mut chunk = [0; 512];
    let (mut cursor, mut copied) = (0, 0);
    while copied < len {
        let limit = chunk.len().min(len - copied);
        let (next, count) = log::read(cursor, &mut chunk[..limit]);
        if count == 0 {
            break;
        }
        if !paging::copy_to_user(process::space(), addr + copied, &chunk[..count]) {
            return ERROR;
        }
        cursor = next;
        copied += count;
    }
    copied as u64
}

// システムコールログの1行（READ_SYSCALL_LOG で返す）
struct CallText {
    buf: [u8; 256],
    len: usize,
}

impl CallText {
    fn new() -> Self {
        Self { buf: [0; 256], len: 0 }
    }

    fn text(&mut self, text: &[u8]) -> &mut Self {
        let len = text.len().min(self.buf.len() - self.len);
        self.buf[self.len..self.len + len].copy_from_slice(&text[..len]);
        self.len += len;
        self
    }

    fn number(&mut self, mut n: u64) -> &mut Self {
        let mut digits = [0u8; 20];
        let mut at = digits.len();
        loop {
            at -= 1;
            digits[at] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        self.text(&digits[at..])
    }

    // 小さい数は10進数、大きい数（番地など）は16進数
    fn value(&mut self, n: u64) -> &mut Self {
        if n < 65536 {
            return self.number(n);
        }
        self.text(b"0x");
        for shift in (0..16).rev().map(|i| i * 4).skip_while(|&shift| shift > 0 && n >> shift == 0) {
            self.text(&[b"0123456789ABCDEF"[(n >> shift & 0xF) as usize]]);
        }
        self
    }

    // 秒.ミリ秒
    fn time(&mut self, ms: u32) -> &mut Self {
        self.number(ms as u64 / 1000).text(b".");
        let milli = ms % 1000;
        self.text(&[b'0' + (milli / 100) as u8, b'0' + (milli / 10 % 10) as u8, b'0' + (milli % 10) as u8])
    }

    // 桁をそろえる（空白で width まで埋める）
    fn pad(&mut self, width: usize) -> &mut Self {
        while self.len < width && self.len < self.buf.len() {
            self.buf[self.len] = b' ';
            self.len += 1;
        }
        self
    }

    fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

fn call_text(call: log::Call) -> CallText {
    let mut text = CallText::new();
    text.text(b"[").time(call.first).text(b"] ").text(launcher::name(call.app as usize)).pad(24);
    text.text(logged_name(call.number)).pad(48);
    if !call.noisy {
        text.value(call.args[0]).text(b" ").value(call.args[1]).text(b" ").value(call.args[2]);
        text.text(b" -> ").value(call.ret);
    }
    if call.count > 1 {
        text.text(b"  x").number(call.count as u64);
    }
    text
}

// バッファに入る分だけ、新しい記録を残す。各行は古い方から順に返す。
fn read_syscall_log(addr: usize, len: usize) -> u64 {
    let count = log::call_count();
    let (mut start, mut size) = (count, 0);
    while let Some(call) = start.checked_sub(1).and_then(log::call_at) {
        let line = call_text(call);
        let line_size = line.as_bytes().len() + 1;
        if line_size > len - size {
            break;
        }
        start -= 1;
        size += line_size;
    }

    let space = process::space();
    let mut written = 0;
    for call in (start..count).filter_map(log::call_at) {
        let line = call_text(call);
        let bytes = line.as_bytes();
        if !paging::copy_to_user(space, addr + written, bytes)
            || !paging::copy_to_user(space, addr + written + bytes.len(), b"\n")
        {
            return ERROR;
        }
        written += bytes.len() + 1;
    }
    written as u64
}

// ヒープを bytes だけ伸ばす。伸ばす前の終わり（= 新しく使える場所の先頭）を返す
fn grow(bytes: u64) -> u64 {
    if bytes > process::resident_limit(process::current()).saturating_sub(process::resident_pages() * crate::memory::PAGE_SIZE) as u64 {
        return ERROR;
    }
    let end = process::heap_end();
    let old = *end;
    let reserved = crate::reserve::resident(process::current());
    if user::grow_heap(process::space(), end, bytes as usize, reserved) { old as u64 } else { ERROR }
}

// ファイル。道すじはルートから（"memo/a.txt"）

// ディスクを借りて、FAT32 の path に f をする。"usb1:" で始まれば外部の USB メモリ（drives.rs）
fn with_path(addr: u64, len: u64, f: impl FnOnce(&Fat32, &[u8]) -> Option<u64>) -> u64 {
    let Some(path) = user_text(addr, len) else {
        return ERROR;
    };
    disk::locked(|| {
        let (fs, path) = drives::resolve(&path)?;
        f(fs, path)
    })
    .unwrap_or(ERROR)
}

// 外部の USB メモリを探し直して、つながっているものを「usb1:<タブ>ラベル」の行で buf に入るだけ書く。全体の長さを返す
// all なら、FAT32 でないものも含めて「usb1:<タブ>ラベル<タブ>製品名<タブ>大きさ（バイト）」
fn drives(addr: u64, len: u64, all: bool) -> u64 {
    let Some(buf) = user_slice_mut(addr, len) else {
        return ERROR;
    };
    let mut total = 0;
    let mut push = |bytes: &[u8]| {
        for &byte in bytes {
            if let Some(slot) = buf.get_mut(total) {
                *slot = byte;
            }
            total += 1;
        }
    };
    disk::locked(|| {
        if all {
            for (dev, info) in drives::all() {
                push(&[b'u', b's', b'b', b'0' + dev as u8, b':', b'\t']);
                push(info.label());
                push(b"\t");
                push(info.model());
                push(b"\t");
                push(decimal(info.sectors * crate::usb_storage::SECTOR as u64, &mut [0; 20]));
                push(b"\n");
            }
        } else {
            for (dev, fs) in drives::scan() {
                let mut label = [0u8; 11];
                let label_len = fs.label(&mut label);
                push(&[b'u', b's', b'b', b'0' + dev as u8, b':', b'\t']);
                push(&label[..label_len]);
                push(b"\n");
            }
        }
    });
    total as u64
}

// path（"usb1:"）の USB メモリを、ユーザーが許したら初期化する
fn format_drive(path: u64, path_len: u64, label: u64, label_len: u64) -> u64 {
    let (Some(path), Some(label)) = (user_text(path, path_len), user_text(label, label_len)) else {
        return ERROR;
    };
    match drives::split(&path) {
        Some((dev, b"")) if (1..=disk::EXTERNALS).contains(&dev) => crate::format::format(dev, &label).unwrap_or(ERROR),
        _ => ERROR,
    }
}

// buf に入るだけ読んで、ファイルの大きさを返す
fn read_file(path: u64, path_len: u64, addr: u64, len: u64) -> u64 {
    let Some(buf) = user_slice_mut(addr, len) else {
        return ERROR;
    };
    with_path(path, path_len, |fs, path| {
        let entry = fs.open(path).filter(|entry| !entry.dir)?;
        fs.read_into(&entry, buf).map(|size| size as u64)
    })
}

// ファイルの offset から、buf に入るだけ読んで、読んだ長さを返す
fn read_file_at(path: u64, path_len: u64, addr: u64, len: u64, offset: u64) -> u64 {
    let Some(buf) = user_slice_mut(addr, len) else {
        return ERROR;
    };
    with_path(path, path_len, |fs, path| {
        let entry = fs.open(path).filter(|entry| !entry.dir)?;
        fs.read_at(&entry, usize::try_from(offset).ok()?, buf).map(|size| size as u64)
    })
}

fn write_file(path: u64, path_len: u64, addr: u64, len: u64) -> u64 {
    let Some(data) = user_slice(addr, len) else {
        return ERROR;
    };
    with_path(path, path_len, |fs, path| {
        writable(fs, path)?;
        launcher::written(fs, path);
        fs.write_file(path, data).map(|()| 0)
    })
}

// ファイルの後ろに書き足す。ファイルはあること
fn append_file(path: u64, path_len: u64, addr: u64, len: u64) -> u64 {
    let Some(data) = user_slice(addr, len) else {
        return ERROR;
    };
    with_path(path, path_len, |fs, path| {
        writable(fs, path)?;
        launcher::written(fs, path);
        fs.append_file(path, data).map(|()| 0)
    })
}

// from のファイルを to に移す。to にファイルがあれば置き換える。同じ USB メモリの中だけ
fn rename_file(from: u64, from_len: u64, to: u64, to_len: u64) -> u64 {
    let Some(to) = user_text(to, to_len) else {
        return ERROR;
    };
    with_path(from, from_len, |fs, from| {
        let (other, to) = drives::resolve(&to)?;
        if other.dev() != fs.dev() {
            return None;
        }
        writable(fs, from)?;
        writable(fs, to)?;
        fs.rename(from, to).map(|()| 0)
    })
}

// アプリが書いてよい場所か。apps/ は INSTALL_APP と REMOVE_APP だけが書く
fn writable(fs: &Fat32, path: &[u8]) -> Option<()> {
    fs.allow_user_write(path)?;
    (!launcher::in_apps(fs, path)).then_some(())
}

const APP_NAME_MAX: usize = 32;
const APPS_DIR: &[u8] = b"apps/";

// アプリが置き換えたり消したりしてよいアプリの名前。ランタイムと更新アプリは、更新だけが書く
fn app_file(addr: u64, len: u64) -> Option<Text> {
    let name = user_text(addr, len).filter(|name| {
        !name.is_empty() && name.len() <= APP_NAME_MAX && name.iter().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })?;
    (!name.eq_ignore_ascii_case(user::WEB_RUNTIME) && !name.eq_ignore_ascii_case(b"driverhost") && !name.eq_ignore_ascii_case(crate::remote_update::UPDATER)).then_some(name)
}

// apps/<name> を f に渡す
fn with_app(name: &[u8], f: impl FnOnce(&Fat32, &[u8]) -> Option<u64>) -> Option<u64> {
    let mut path = [0u8; APPS_DIR.len() + APP_NAME_MAX];
    path[..APPS_DIR.len()].copy_from_slice(APPS_DIR);
    path[APPS_DIR.len()..APPS_DIR.len() + name.len()].copy_from_slice(name);
    let fs = launcher::fs()?;
    disk::locked(|| f(fs, &path[..APPS_DIR.len() + name.len()]))
}

// 「before name after」をユーザーに聞く
fn confirm_app(before: &[u8], name: &[u8], after: &[u8]) -> bool {
    let mut question = [0u8; 128];
    let mut used = 0;
    for part in [before, name, after] {
        question[used..used + part.len()].copy_from_slice(part);
        used += part.len();
    }
    process::confirm(&question[..used])
}

// data を apps/<name> に置く。ユーザーが許したときだけ
fn install_app(name: u64, name_len: u64, addr: u64, len: u64) -> u64 {
    let Some(name) = app_file(name, name_len) else {
        return ERROR;
    };
    let Some(data) = user_slice(addr, len).filter(|data| data.len() <= user::APP_SIZE && user::has_header(data)) else {
        return ERROR;
    };
    let Some(exists) = with_app(&name, |fs, path| Some(fs.open(path).is_some() as u64)) else {
        return ERROR;
    };
    let (before, after) = if exists == 1 {
        (language::text(b"Replace the app \"", "アプリ「".as_bytes()), language::text(b"\"?", "」を置き換えますか？".as_bytes()))
    } else {
        (language::text(b"Install the app \"", "アプリ「".as_bytes()), language::text(b"\"?", "」をインストールしますか？".as_bytes()))
    };
    if !confirm_app(before, &name, after) {
        return ERROR;
    }
    with_app(&name, |fs, path| {
        launcher::written(fs, path);
        fs.write_file(path, data).map(|()| 0)
    })
    .unwrap_or(ERROR)
}

// apps/<name> を消す。ユーザーが許したときだけ
fn remove_app(name: u64, name_len: u64) -> u64 {
    let Some(name) = app_file(name, name_len) else {
        return ERROR;
    };
    if with_app(&name, |fs, path| fs.open(path).filter(|entry| !entry.dir).map(|_| 0)).is_none() {
        return ERROR;
    }
    let before = language::text(b"Delete the app \"", "アプリ「".as_bytes());
    let after = language::text(b"\"?", "」を削除しますか？".as_bytes());
    if !confirm_app(before, &name, after) {
        return ERROR;
    }
    with_app(&name, |fs, path| {
        launcher::written(fs, path);
        fs.delete(path).map(|()| 0)
    })
    .unwrap_or(ERROR)
}

// 名前を改行で区切って buf に書く（ディレクトリは名前の後に "/"）。書いた長さを返す
fn read_dir(path: u64, path_len: u64, addr: u64, len: u64) -> u64 {
    let Some(buf) = user_slice_mut(addr, len) else {
        return ERROR;
    };
    with_path(path, path_len, |fs, path| {
        let dir = fs.open(path).filter(|entry| entry.dir)?;
        let mut used = 0;
        fs.read_dir(&dir, |name, entry| {
            if name == b"." || name == b".." {
                return true;
            }
            let end = used + name.len() + entry.dir as usize + 1;
            if end > buf.len() {
                return false;
            }
            buf[used..used + name.len()].copy_from_slice(name);
            if entry.dir {
                buf[end - 2] = b'/';
            }
            buf[end - 1] = b'\n';
            used = end;
            true
        })?;
        Some(used as u64)
    })
}

// コネクタ。「アプリ.コネクタ」（"https.get"）で呼ぶ

// apps/ のアプリをサービスとして起動して request を渡し、返事を buf に入るだけ受け取る。返事の大きさを返す。
// アプリのヘッダの表にないコネクタは呼べない
fn call(name: u64, name_len: u64, request: u64, request_len: u64, buf: u64, buf_len: u64) -> u64 {
    let (Some(name), Some(request), Some(_)) = (
        user_text(name, name_len),
        user_slice(request, request_len).filter(|_| request_len <= user::REQUEST_MAX as u64),
        user_slice_mut(buf, buf_len),
    ) else {
        return ERROR;
    };
    let Some(dot) = name.iter().position(|&c| c == b'.') else {
        return ERROR;
    };
    // 保存・検査用のコネクタも、起動時に署名を確かめたホストを使う。
    let driver = &name[..dot] == b"driverhost";
    let image = if driver { crate::js_driver::image() } else { launcher::read(&name[..dot]) };
    let Some(binary) = image else {
        return ERROR;
    };
    let connector = &name[dot + 1..];
    // HTML アプリは、中身を動かすアプリの WEB_CONNECTOR に「コネクタの名前\n」を前に付けて渡す。権限はパッケージの表のもの
    let (binary, entry, permissions, prefix): (&[u8], usize, u8, &[u8]) = if user::is_web(binary) {
        let Some(permissions) = user::web_connector(binary, connector) else {
            return ERROR;
        };
        let Some(runtime) = launcher::runtime() else {
            return ERROR;
        };
        let Some((entry, _)) = user::connector(runtime, user::WEB_CONNECTOR) else {
            return ERROR;
        };
        (runtime, entry, permissions, connector)
    } else {
        let Some((entry, permissions)) = user::connector(binary, connector) else {
            return ERROR;
        };
        (binary, entry, permissions, b"")
    };
    if permissions & !process::permissions() != 0 {
        process::deny(); // 持っていない権限が要るコネクタを、サービスから呼んで抜けようとした
    }
    let app = launcher::index(&name[..dot]).unwrap_or(usize::MAX);
    if driver && permissions & user::WRITE != 0 && process::writing_service(app) {
        return ERROR;
    }
    let parts: [&[u8]; 3] = if prefix.is_empty() { [request, b"", b""] } else { [prefix, b"\n", request] };
    process::call(app, binary, entry, permissions, &parts, buf as usize, buf_len as usize).unwrap_or(ERROR)
}

// 動いているアプリの apps/ の名前（HTML アプリなら、パッケージの名前）を buf に書く。名前の長さを返す
// CPU の名前・USB のコントローラ・音源の名前・LAN の機器の名前・IP アドレス・ビルド番号・バージョンを 1 行ずつ buf に書く（わからないものは空の行）。全体の長さを返す
fn system_info(addr: u64, len: u64) -> u64 {
    let Some(buf) = user_slice_mut(addr, len) else {
        return ERROR;
    };
    let cpu = cpu_name();
    let mut ip = [0u8; 15];
    let ip_len = ip_text(net::config().ip, &mut ip);
    let lines: [&[u8]; 7] = [
        cpu.trim_ascii(),
        disk::controller().unwrap_or(b""),
        audio::name().unwrap_or(b""),
        net::name().unwrap_or(b""),
        &ip[..ip_len],
        option_env!("KINGY_BUILD").unwrap_or("").as_bytes(), // dev.sh --release がビルドした時刻（YYMMDDHHMM）
        option_env!("KINGY_VERSION").unwrap_or("").as_bytes(), // リリースのバージョン（1.0 など）。リリース以外は空
    ];
    let mut total = 0;
    for (i, line) in lines.iter().enumerate() {
        for &byte in line.iter().chain(if i + 1 < lines.len() { &b"\n"[..] } else { &b""[..] }) {
            if total < buf.len() {
                buf[total] = byte;
            }
            total += 1;
        }
    }
    total as u64
}

// 10.0.2.15 のような文字にして、長さを返す。まだ決まっていなければ（0.0.0.0）0
fn ip_text(ip: net::Ip, out: &mut [u8; 15]) -> usize {
    if ip == [0; 4] {
        return 0;
    }
    let mut len = 0;
    for (i, part) in ip.iter().enumerate() {
        if i > 0 {
            out[len] = b'.';
            len += 1;
        }
        let digits = [part / 100, part / 10 % 10, part % 10];
        let skip = if *part >= 100 { 0 } else if *part >= 10 { 1 } else { 2 };
        for &d in &digits[skip..] {
            out[len] = b'0' + d;
            len += 1;
        }
    }
    len
}

// CPUID が返す CPU の名前（48 文字。前後に空白が入ることがある）。名前を返せない CPU（Pentium III など）なら空白だけ
fn cpu_name() -> [u8; 48] {
    use crate::cpu::__cpuid;
    let mut name = [b' '; 48];
    if __cpuid(0x8000_0000).eax < 0x8000_0004 {
        return name;
    }
    for (i, leaf) in (0x8000_0002..=0x8000_0004).enumerate() {
        let r = __cpuid(leaf);
        for (j, reg) in [r.eax, r.ebx, r.ecx, r.edx].iter().enumerate() {
            name[i * 16 + j * 4..][..4].copy_from_slice(&reg.to_le_bytes());
        }
    }
    name.map(|b| if b == 0 { b' ' } else { b })
}

fn app_name(addr: u64, len: u64) -> u64 {
    let Some(buf) = user_slice_mut(addr, len) else {
        return ERROR;
    };
    let name = launcher::name(process::current_app());
    let n = name.len().min(buf.len());
    buf[..n].copy_from_slice(&name[..n]);
    name.len() as u64
}

fn timezone_name(addr: u64, len: u64) -> u64 {
    let Some(buf) = user_slice_mut(addr, len) else {
        return ERROR;
    };
    let name = timezone::name();
    let n = name.len().min(buf.len());
    buf[..n].copy_from_slice(&name[..n]);
    name.len() as u64
}

// 無線LANの様子（net::wifi::status）を buf に書く。全体の長さを返す
fn wifi_status(addr: u64, len: u64) -> u64 {
    let Some(buf) = user_slice_mut(addr, len) else {
        return ERROR;
    };
    let mut total = 0;
    net::wifi::status(|part| {
        for &byte in part {
            if total < buf.len() {
                buf[total] = byte;
            }
            total += 1;
        }
    });
    total as u64
}

// クリップボード。アプリの間で共有する中身を、形式ごとに持つ
#[derive(Clone, Copy)]
struct Clip {
    addr: usize,
    pages: usize,
    len: usize,
}

const CLIP_LIMITS: [u64; 2] = [256 << 10, 64 << 20]; // 形式（0 文字（UTF-8）、1 PNG）ごとの大きさの上限
static mut CLIPS: [Option<Clip>; CLIP_LIMITS.len()] = [None; CLIP_LIMITS.len()];

// クリップボードを、format の data だけにする。keep なら、ほかの形式の中身を残す。大きすぎれば ERROR
fn clipboard_write(addr: u64, len: u64, format: u64, keep: bool) -> u64 {
    let format = format as usize;
    let Some(data) = user_slice(addr, len).filter(|_| CLIP_LIMITS.get(format).is_some_and(|&limit| len <= limit)) else {
        return ERROR;
    };
    let clip = if data.is_empty() {
        None
    } else {
        let pages = data.len().div_ceil(memory::PAGE_SIZE);
        let Some(addr) = memory::alloc_contiguous(pages) else { return ERROR };
        unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, data.len()) }.copy_from_slice(data);
        Some(Clip { addr, pages, len: data.len() })
    };
    for (i, slot) in unsafe { &mut *(&raw mut CLIPS) }.iter_mut().enumerate() {
        if i == format || !keep {
            let old = core::mem::replace(slot, if i == format { clip } else { None });
            if let Some(old) = old {
                process::free_pages(old.addr, old.pages);
            }
        }
    }
    0
}

// クリップボードの format の中身を buf に入るだけ写す。全体の長さを返す（なければ 0）
fn clipboard_read(addr: u64, len: u64, format: u64) -> u64 {
    let Some(buf) = user_slice_mut(addr, len).filter(|_| format < CLIP_LIMITS.len() as u64) else {
        return ERROR;
    };
    let Some(clip) = (unsafe { CLIPS[format as usize] }) else { return 0 };
    let data = unsafe { core::slice::from_raw_parts(clip.addr as *const u8, clip.len) };
    let n = data.len().min(buf.len());
    buf[..n].copy_from_slice(&data[..n]);
    data.len() as u64
}

// 動いているアプリの apps/ のファイルを buf に入るだけ読む。権限は要らない（HTML アプリが自分のパッケージを読む）。大きさを返す
fn read_self(addr: u64, len: u64) -> u64 {
    let Some(buf) = user_slice_mut(addr, len) else {
        return ERROR;
    };
    let Some(binary) = launcher::read(launcher::name(process::current_app())) else {
        return ERROR;
    };
    let n = binary.len().min(buf.len());
    buf[..n].copy_from_slice(&binary[..n]);
    binary.len() as u64
}

// system/fonts/ の name（.ttf）を、読み取り専用でアプリに写す。番地を返し、大きさを size に書く
fn font(name: u64, name_len: u64, size: u64) -> u64 {
    let Some(name) = user_text(name, name_len) else {
        return ERROR;
    };
    let Some(out) = user_slice_mut(size, 8) else {
        return ERROR;
    };
    // 名前は system/fonts/ の直下の .ttf だけ
    const DIR: &[u8] = b"system/fonts/";
    if !(5..=32).contains(&name.len()) || name.contains(&b'/') || name[0] == b'.' || !name[name.len() - 4..].eq_ignore_ascii_case(b".ttf") {
        return ERROR;
    }
    let mut path = [0; DIR.len() + 32];
    path[..DIR.len()].copy_from_slice(DIR);
    path[DIR.len()..DIR.len() + name.len()].copy_from_slice(&name);
    share(&path[..DIR.len() + name.len()], out, true)
}

// path を読み取り専用でアプリに写す。番地を返し、大きさを size に書く。
// wait でなければ、カーネルが読んでいる途中のファイル（shared_file::AHEAD）は、待たずに 0 を返す
fn share(path: &[u8], size: &mut [u8], wait: bool) -> u64 {
    let Some(fs) = launcher::fs() else { return ERROR };
    if !wait && crate::shared_file::pending(path) {
        return 0;
    }
    let space = process::space();
    let Some((addr, len)) = disk::locked(|| crate::shared_file::map(fs, space, path)) else {
        return ERROR;
    };
    size.copy_from_slice(&(len as u64).to_le_bytes());
    addr as u64
}

// かな漢字変換の辞書を、読み取り専用でアプリに写す。kind は 0 が語の辞書、1 が文の変換の辞書、2 が言語モデル。
// nowait が 1 なら、カーネルが読んでいる途中のときは、待たずに 0 を返す
fn dictionary(kind: u64, size: u64, nowait: u64) -> u64 {
    let Some(size) = user_slice_mut(size, 8) else { return ERROR };
    let wait = nowait != 1;
    match kind {
        0 => share(b"system/dict.txt", size, wait),
        1 => share(crate::shared_file::AHEAD[0], size, wait),
        2 => share(crate::shared_file::AHEAD[1], size, wait),
        _ => ERROR,
    }
}

// ユーザー辞書（system/config/userdict.txt。1行が「よみ 語」）を buf に写して、長さを返す。READ の権限は要らない
fn user_dictionary(buf: u64, len: u64) -> u64 {
    let (Some(buf), Some(fs)) = (user_slice_mut(buf, len), launcher::fs()) else { return ERROR };
    disk::locked(|| crate::config::read(fs, b"system/config/userdict.txt", buf)).map_or(0, |text| text.len() as u64)
}

// 説明のあるコネクタ（AI のツールにできるもの）を、1つ user::TOOL_SIZE byte で buf に入るだけ書く。書いた個数を返す
fn connectors(addr: u64, len: u64) -> u64 {
    let Some(buf) = user_slice_mut(addr, len) else {
        return ERROR;
    };
    let tools = launcher::tools();
    let count = tools.len().min(buf.len() / user::TOOL_SIZE);
    for (slot, tool) in buf.chunks_exact_mut(user::TOOL_SIZE).zip(tools) {
        slot.copy_from_slice(tool);
    }
    count as u64
}

// デスクトップの画面の矩形（x, y, 幅, 高さ の u32 × count。画素）を、最前面に表示する。glass のビット i が立った矩形は透かす
fn overlay(addr: u64, count: u64, glass: u64) -> u64 {
    if !process::is_desktop(process::current()) || count > crate::desktop::OVERLAYS as u64 {
        return ERROR;
    }
    let Some(bytes) = user_slice(addr, count * 16) else {
        return ERROR;
    };
    let mut areas = [crate::graphics::Rect::new(0, 0, 0, 0); crate::desktop::OVERLAYS];
    for (area, bytes) in areas.iter_mut().zip(bytes.chunks_exact(16)) {
        let value = |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]) as usize;
        *area = crate::graphics::Rect::new(value(0), value(4), value(8), value(12));
    }
    crate::desktop::set_overlays(process::current(), &areas, glass as u8);
    0
}

// apps/ の name を、引数を渡して起動する。返事は open と同じ
fn launch_app(addr: u64, len: u64, argument: u64, argument_len: u64) -> u64 {
    let name = user_text(addr, len);
    let argument = user_text(argument, argument_len);
    match (name, argument) {
        (Some(name), Some(argument)) => start_app(&name, &argument),
        _ => ERROR,
    }
}

// app を起動して前に出す。呼んだタスクの持たない権限を持つアプリなら DENIED
fn start_app(app: &[u8], argument: &[u8]) -> u64 {
    const DENIED: u64 = 2;
    if app.eq_ignore_ascii_case(launcher::DESKTOP) {
        return ERROR;
    }
    let Some((binary, permissions)) = launcher::load(app) else {
        return ERROR;
    };
    if permissions & !user::UPDATE & !process::permissions() != 0 {
        return DENIED;
    }
    let Some(entry) = user::entry(binary) else {
        return ERROR;
    };
    launcher::refresh(); // 入れたばかりのアプリも一覧に入れる
    let app = launcher::index(app).unwrap_or(usize::MAX);
    if process::spawn(app, binary, entry, permissions, argument) { 0 } else { ERROR }
}

// フォルダーのままの HTML アプリ（path はその index.html）を、ランタイムで動かす（作っている途中の確認）。
// 権限は app.json のもの。自分のファイルを読むので、読む権限は必ず付く。
// 初めての組み合わせなら、ユーザーが許したときだけ動かし、許した組み合わせは電源を切るまで覚えておく
fn run_folder(addr: u64, len: u64, permissions: u64) -> u64 {
    const KEEP: usize = 16;
    static mut ALLOWED: [(u64, u8); KEEP] = [(0, 0); KEEP];
    let Some(path) = user_text(addr, len).filter(|path| path.ends_with(b".html") && !path.starts_with(b"apps/")) else {
        return ERROR;
    };
    let permissions = permissions as u8 & user::DECLARED | user::READ;
    // 道すじの FNV-1a と権限の組で覚える
    let key = path.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    let allowed = unsafe { &mut *(&raw mut ALLOWED) };
    if !allowed.contains(&(key, permissions)) {
        let folder = path[..path.iter().rposition(|&b| b == b'/').unwrap_or(0)].rsplit(|&b| b == b'/').next().unwrap_or(b"");
        let mut question = [0u8; 256];
        let mut used = 0;
        let mut put = |part: &[u8]| {
            let n = part.len().min(question.len() - used);
            question[used..used + n].copy_from_slice(&part[..n]);
            used += n;
        };
        // 1 行目に「demo」を実行しますか？、2 行目に権限: 読み取り・書き込み・通信
        let before = language::text(b"Run \"", "「".as_bytes());
        let after = language::text(b"\"?", "」を実行しますか？".as_bytes());
        let width = system_ui::question_width().saturating_sub(font::text_width(before) + font::text_width(after));
        put(before);
        if font::text_width(folder) <= width {
            put(folder);
        } else {
            // 長い名前は途中を省く
            const DOTS: &[u8] = b"...";
            let width = width.saturating_sub(font::text_width(DOTS));
            let (head, used) = font::fit(folder, folder.len(), width * 2 / 3, false);
            let mut tail = head;
            while font::text_width(&folder[tail..]) > width - used {
                tail += 1;
                while folder.get(tail).is_some_and(|&b| b & 0xC0 == 0x80) {
                    tail += 1;
                }
            }
            put(&folder[..head]);
            put(DOTS);
            put(&folder[tail..]);
        }
        put(after);
        put(language::text(b"\nPermissions: ", "\n権限: ".as_bytes()));
        let names: [(u8, &[u8]); 3] = [
            (user::READ, language::text(b"read", "読み取り".as_bytes())),
            (user::WRITE, language::text(b"write", "書き込み".as_bytes())),
            (user::EXTERNAL, language::text(b"network", "通信".as_bytes())),
        ];
        for (i, (_, name)) in names.iter().filter(|(bit, _)| permissions & bit != 0).enumerate() {
            if i > 0 {
                put(language::text(b", ", "・".as_bytes()));
            }
            put(name);
        }
        if !process::confirm(&question[..used]) {
            return ERROR;
        }
        allowed.rotate_right(1);
        allowed[0] = (key, permissions);
    }
    let Some(runtime) = launcher::runtime() else {
        return ERROR;
    };
    let Some(entry) = user::entry(runtime) else {
        return ERROR;
    };
    let app = launcher::index(user::WEB_RUNTIME).unwrap_or(usize::MAX);
    if process::spawn(app, runtime, entry, permissions | user::INTERACTIVE, &path) { 0 } else { ERROR }
}

// コネクタの返事をして終わる
// 子のタスクの場所を決める。rects は x・y・幅・高さ（u32、アプリの画面の画素）の並びで、最初が場所、後ろは手前に出すもの
fn place_child(task: u64, addr: u64, count: u64) -> u64 {
    let Some(bytes) = user_slice(addr, count.min(1 + crate::embed::COVERS as u64) * 16) else {
        return ERROR;
    };
    let mut rects = [graphics::Rect::new(0, 0, 0, 0); 1 + crate::embed::COVERS];
    let n = bytes.len() / 16;
    for (rect, chunk) in rects.iter_mut().zip(bytes.chunks_exact(16)) {
        let v = |i: usize| u32::from_le_bytes([chunk[i], chunk[i + 1], chunk[i + 2], chunk[i + 3]]) as usize;
        *rect = graphics::Rect::new(v(0), v(4), v(8), v(12));
    }
    if crate::embed::place(process::current(), task as usize, &rects[..n]) { 0 } else { ERROR }
}

const NOT_YET: u64 = u64::MAX - 1; // まだ何も届いていない
const GONE: u64 = u64::MAX - 2;    // 子が終わった

fn receive(from: u64, addr: u64, len: u64) -> u64 {
    let Some(buf) = user_slice_mut(addr, len) else {
        return ERROR;
    };
    match crate::embed::receive(process::current(), from as usize, buf) {
        Some(crate::embed::Received::Message(size)) => size as u64,
        Some(crate::embed::Received::Empty) => NOT_YET,
        Some(crate::embed::Received::Gone) => GONE,
        None => ERROR,
    }
}

fn reply(addr: u64, len: u64) -> u64 {
    if let Some(data) = user_slice(addr, len) {
        process::reply(data);
    }
    ERROR
}

// 選べる解像度を、幅(2byte)・高さ(2byte) の並びで buf に入るだけ書く。書いた個数を返す
fn resolutions(addr: u64, len: u64) -> u64 {
    let Some(buf) = user_slice_mut(addr, len) else {
        return ERROR;
    };
    let mut count = 0;
    for ((width, height), slot) in display::resolutions().zip(buf.chunks_exact_mut(4)) {
        slot[..2].copy_from_slice(&width.to_le_bytes());
        slot[2..].copy_from_slice(&height.to_le_bytes());
        count += 1;
    }
    count
}

// 動いているアプリとサービスを、1つ 40byte で buf に入るだけ書く。書いた個数を返す
//   0: タスクの番号   1: 種類（0 = アプリ, 1 = サービス）   2: 状態（0 = 裏, 1 = 前, 2 = 返事待ち）
//   3: 呼び出し元のタスク（なければ上の 1byte と合わせて 0xFFFF）   4: ヒープの大きさ（KB, 4byte）   8〜: 名前（24byte まで、残りは 0）
//   32: 権限（user::READ などを足したもの）   33, 34: タスクの番号と呼び出し元の、上の 1byte
fn processes(addr: u64, len: u64) -> u64 {
    let Some(buf) = user_slice_mut(addr, len) else {
        return ERROR;
    };
    let mut count = 0;
    for (info, slot) in process::list().zip(buf.chunks_exact_mut(40)) {
        slot.fill(0);
        [slot[0], slot[33]] = (info.task as u16).to_le_bytes();
        slot[1] = info.service as u8;
        slot[2] = if info.waiting { 2 } else { info.foreground as u8 };
        [slot[3], slot[34]] = info.caller.map_or(0xFFFF, |caller| caller as u16).to_le_bytes();
        slot[4..8].copy_from_slice(&((info.heap / 1024) as u32).to_le_bytes());
        let name = launcher::name(info.app);
        let name = &name[..name.len().min(24)];
        slot[8..8 + name.len()].copy_from_slice(name);
        slot[32] = info.permissions;
        count += 1;
    }
    count
}

// 窓を開いているアプリ（シェルを除く）を、1 行に「タスクの番号 TAB apps/ の名前 TAB 印」で書く。
// 印は f（前面）・m（最小化）・t（いちばん手前に見えている）を並べたもの。書いた長さを返す
// n を 10 進の字にする
pub fn decimal(mut n: u64, buf: &mut [u8; 20]) -> &[u8] {
    let mut at = buf.len();
    loop {
        at -= 1;
        buf[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            return &buf[at..];
        }
    }
}

fn windows(addr: u64, len: u64) -> u64 {
    let Some(buf) = user_slice_mut(addr, len) else {
        return ERROR;
    };
    let front = crate::desktop::front();
    let mut used = 0;
    for (task, app, foreground) in process::apps() {
        let (width, fixed, maximized) = crate::desktop::frame_info(task).unwrap_or((0, false, false));
        let flags = [(foreground, b'f'), (crate::desktop::minimized(task), b'm'), (front == Some(task), b't'), (fixed, b'x'), (maximized, b'M')];
        let mut line = [0u8; 64];
        let mut n = 0;
        let mut put = |bytes: &[u8]| {
            let take = bytes.len().min(line.len() - n);
            line[n..n + take].copy_from_slice(&bytes[..take]);
            n += take;
        };
        put(decimal(task as u64, &mut [0u8; 20]));
        put(b"\t");
        put(launcher::name(app));
        put(b"\t");
        for (on, c) in flags {
            if on {
                put(&[c]);
            }
        }
        put(b"\t");
        let mut digits = [0u8; 20];
        put(decimal(width as u64, &mut digits));
        put(b"\n");
        if used + n > buf.len() {
            break;
        }
        buf[used..used + n].copy_from_slice(&line[..n]);
        used += n;
    }
    used as u64
}

// TCP の接続を、1 行に「apps/ の名前 TAB こちら側のポート TAB 相手のアドレス TAB 相手のポート」で書く。書いた長さを返す
fn connections(addr: u64, len: u64) -> u64 {
    let Some(buf) = user_slice_mut(addr, len) else {
        return ERROR;
    };
    let mut used = 0;
    for (app, local, ip, port) in net::socket::connections() {
        let mut line = [0u8; 64];
        let mut n = 0;
        let mut put = |bytes: &[u8]| {
            let take = bytes.len().min(line.len() - n);
            line[n..n + take].copy_from_slice(&bytes[..take]);
            n += take;
        };
        put(launcher::name(app));
        let [a, b, c, d] = ip;
        for (mark, number) in [(b"\t", local), (b"\t", a.into()), (b".", b.into()), (b".", c.into()), (b".", d.into()), (b"\t", port)] {
            put(mark);
            put(decimal(number as u64, &mut [0u8; 20]));
        }
        put(b"\n");
        if used + n > buf.len() {
            break;
        }
        buf[used..used + n].copy_from_slice(&line[..n]);
        used += n;
    }
    used as u64
}

// シェルが窓を操作する。op は 0 前に出す（最小化を戻す）・1 最小化・2 閉じるように頼む。task が 0 ならシェル自身
fn window(task: usize, op: u64) -> u64 {
    let task = if task == 0 { process::current() } else { task };
    if !process::is_app(task) {
        return ERROR;
    }
    match op {
        0 => process::focus(task),
        1 if !process::is_desktop(task) => process::minimize(task),
        2 if !process::is_desktop(task) => process::request_close(task),
        _ => return ERROR,
    }
    0
}

// 拡張子（小文字）のファイルを開けるアプリを、apps と同じ形で書く
fn openers(extension: u64, extension_len: u64, addr: u64, len: u64) -> u64 {
    match user_text(extension, extension_len) {
        Some(extension) => apps(addr, len, |app| launcher::opens(app, &extension)),
        None => ERROR,
    }
}

// listed のアプリを、1 行に「apps/ の名前 TAB 今の言語の名前」で書く。書いた長さを返す
fn apps(addr: u64, len: u64, listed: impl Fn(usize) -> bool) -> u64 {
    let Some(buf) = user_slice_mut(addr, len) else {
        return ERROR;
    };
    launcher::refresh();
    let mut used = 0;
    for app in (0..launcher::len()).filter(|&app| listed(app)) {
        let (name, title) = (launcher::name(app), launcher::title(app));
        let n = name.len() + title.len() + 2;
        if used + n > buf.len() {
            break;
        }
        buf[used..used + name.len()].copy_from_slice(name);
        buf[used + name.len()] = b'\t';
        buf[used + name.len() + 1..used + n - 1].copy_from_slice(title);
        buf[used + n - 1] = b'\n';
        used += n;
    }
    used as u64
}

// 記録を止めて、記録した番地を path のファイルに書く。記録した数を返す
fn profile_stop(path: u64, len: u64) -> u64 {
    let Some(samples) = profile::stop(process::current()) else {
        return ERROR;
    };
    let result = with_path(path, len, |fs, path| {
        writable(fs, path)?;
        launcher::written(fs, path);
        fs.write_file(path, samples).map(|()| (samples.len() / 8) as u64)
    });
    profile::free();
    result
}

// 画面のバッファをアプリに写して、info に [番地, 幅, 高さ, 倍率（%）, 1行の画素数]（8byte ずつ）を書く。
// 番地はアプリが描ける範囲の左上の画素で、幅と高さはウィンドウの中の画素数。1行は幅より長い
fn lock_pointer(on: bool) -> u64 {
    let task = process::current();
    if !on {
        if crate::mouse::locked(task) {
            crate::mouse::unlock();
        }
        return 0;
    }
    if !process::is_app(task) || task != process::foreground() || process::at_home() || process::confirming() {
        return ERROR;
    }
    if !crate::mouse::locked(task) {
        crate::mouse::lock(task);
    }
    0
}

fn fullscreen(mode: u64) -> u64 {
    let task = process::current();
    if mode == FULLSCREEN_STATE {
        return (task == process::foreground() && crate::desktop::fullscreen()) as u64;
    }
    if !process::is_app(task) || process::is_desktop(task) || task != process::foreground() || process::confirming() {
        return ERROR;
    }
    crate::desktop::set_fullscreen(mode != 0);
    0
}

fn poll_motion() -> u64 {
    if !crate::mouse::locked(process::current()) {
        return ERROR;
    }
    let ((dx, dy), buttons, pressed, wheel) = crate::mouse::take_motion();
    let part = |v: i32| v.clamp(i16::MIN as i32, i16::MAX as i32) as u16 as u64;
    let wheel = wheel.clamp(i8::MIN as i32, i8::MAX as i32) as u8 as u64;
    wheel << 48 | (pressed as u64) << 40 | (buttons as u64) << 32 | part(dx) << 16 | part(dy)
}

fn surface(info: u64) -> u64 {
    let Some(info) = user_slice_mut(info, 40) else {
        return ERROR;
    };
    if !process::surface() {
        return ERROR;
    }
    let top = graphics::px(APP_DISPLAY_AREA_START_Y);
    let (width, height) = crate::desktop::client_size(process::current());
    let values = [
        user::SURFACE_BASE + top * graphics::pixel_width() * graphics::BYTES_PER_PIXEL,
        graphics::px(width),
        graphics::px(height),
        graphics::scale(),
        graphics::pixel_width(),
    ];
    for (slot, value) in info.chunks_exact_mut(8).zip(values) {
        slot.copy_from_slice(&(value as u64).to_le_bytes());
    }
    0
}
