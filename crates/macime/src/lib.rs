// Kingy の日本語入力を、macOS の入力メソッドから呼ぶ。C の関数の形は mac/engine.h。
// 変換とキー操作は Kingy のコードをそのまま取り込む。どの関数も、メインスレッドから呼ぶ。
#![allow(dead_code)]

#[path = "../../../apps/kingy/src/dictionary.rs"]
mod dictionary;
#[path = "../../../shared/ime.rs"]
mod ime;
#[path = "../../../shared/keyboard.rs"]
mod keyboard;
#[path = "../../../apps/kingy/src/lm.rs"]
mod lm;
#[path = "../../../apps/kingy/src/rerank.rs"]
mod rerank;
#[path = "../../../shared/romaji.rs"]
mod romaji;
#[path = "../../../apps/kingy/src/sentence.rs"]
mod sentence;
mod session;
mod system;

use session::Session;
use std::path::PathBuf;
use system::{DICTIONARY, USER_DICTIONARY, ok, reserve, revision, syscall, ticks, ticks_per_second};

#[repr(C)]
pub struct Text {
    bytes: *const u8,
    len: usize,
}

impl Text {
    fn new(text: &str) -> Self {
        Self { bytes: text.as_ptr(), len: text.len() }
    }
}

#[repr(C)]
pub struct State {
    committed: Text,
    composition: Text,
    selected_start: usize,
    selected_end: usize,
    candidates: usize,
    current: usize,
}

unsafe fn text<'a>(bytes: *const u8, len: usize) -> &'a str {
    if len == 0 {
        return "";
    }
    str::from_utf8(unsafe { std::slice::from_raw_parts(bytes, len) }).unwrap_or_default()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kingy_ime_open(resources: *const u8, resources_len: usize, user: *const u8, user_len: usize) -> bool {
    let (resources, user) = unsafe { (text(resources, resources_len), text(user, user_len)) };
    system::open(&PathBuf::from(resources), PathBuf::from(user))
}

#[unsafe(no_mangle)]
pub extern "C" fn kingy_ime_new() -> *mut Session {
    Box::into_raw(Box::new(Session::new()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kingy_ime_free(session: *mut Session) {
    drop(unsafe { Box::from_raw(session) });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kingy_ime_set_context(session: *mut Session, bytes: *const u8, len: usize) {
    unsafe { (*session).set_context(text(bytes, len)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kingy_ime_reset(session: *mut Session) {
    unsafe { (*session).reset() }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kingy_ime_key(session: *mut Session, code: u32, numpad: bool) -> bool {
    session::key(code).is_some_and(|key| unsafe { (*session).key(key, numpad) })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kingy_ime_commit(session: *mut Session) {
    unsafe { (*session).commit() }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kingy_ime_idle(session: *mut Session, changed: *mut bool) -> bool {
    let (more, redraw) = unsafe { (*session).idle() };
    unsafe { *changed = redraw };
    more
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kingy_ime_state(session: *const Session) -> State {
    let session = unsafe { &*session };
    let selected = session.selected();
    State {
        committed: Text::new(session.committed()),
        composition: Text::new(session.composition()),
        selected_start: selected.start,
        selected_end: selected.end,
        candidates: session.candidates().count(),
        current: session.candidates().position(|(_, current)| current).unwrap_or(0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn kingy_ime_candidate(session: *const Session, index: usize) -> Text {
    Text::new(unsafe { &*session }.candidates().nth(index).map_or("", |(word, _)| word))
}
