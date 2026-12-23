// apps/kingy/src/dictionary.rs が Kingy の OS に頼む処理の、macOS での代わり。
use std::alloc::{Layout, alloc_zeroed};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Instant, UNIX_EPOCH};

pub const DICTIONARY: u64 = 47;
pub const USER_DICTIONARY: u64 = 99;
const ERROR: u64 = u64::MAX;

struct Files {
    sentence: Vec<u8>,
    model: Vec<u8>,
    user: PathBuf,
}

static FILES: OnceLock<Files> = OnceLock::new();
static TICKS: AtomicU64 = AtomicU64::new(0); // ticks が呼ばれた回数

pub fn open(resources: &Path, user: PathBuf) -> bool {
    let read = |name| std::fs::read(resources.join(name)).ok();
    let (Some(sentence), Some(model)) = (read("sentdict.bin"), read("lm.bin")) else { return false };
    if crate::sentence::Dictionary::open(&sentence).is_none() {
        return false;
    }
    FILES.set(Files { sentence, model, user }).is_ok()
}

pub fn ok(value: u64) -> Option<u64> {
    (value != ERROR).then_some(value)
}

pub fn syscall(number: u64, args: [u64; 6]) -> u64 {
    let Some(files) = FILES.get() else { return ERROR };
    match number {
        // 語の辞書（kind 0）は入れていない。文の変換ができない読みは、かなの候補だけになる
        DICTIONARY => {
            let data = match args[0] {
                1 => &files.sentence,
                2 => &files.model,
                _ => return ERROR,
            };
            unsafe { *(args[1] as *mut u64) = data.len() as u64 };
            data.as_ptr() as u64
        }
        USER_DICTIONARY => {
            let Ok(data) = std::fs::read(&files.user) else { return ERROR };
            let len = data.len().min(args[1] as usize);
            unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), args[0] as *mut u8, len) };
            len as u64
        }
        _ => ERROR,
    }
}

// ユーザー辞書を書き換えると変わる値
pub fn revision() -> u64 {
    let modified = FILES.get().and_then(|files| std::fs::metadata(&files.user).ok()?.modified().ok());
    modified.and_then(|time| time.duration_since(UNIX_EPOCH).ok()).map_or(0, |time| time.as_nanos() as u64)
}

// 0 で埋まった場所。返さない
pub fn reserve(bytes: usize) -> Option<usize> {
    let address = unsafe { alloc_zeroed(Layout::from_size_align(bytes.max(1), 4096).ok()?) };
    (!address.is_null()).then_some(address as usize)
}

pub fn ticks() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    TICKS.fetch_add(1, Relaxed);
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

pub fn ticks_per_second() -> u64 {
    1_000_000_000
}

// 先読みを少し進める。計算が残っていれば true（計算を始めた先読みだけが時計を見る）
pub fn idle() -> bool {
    let before = TICKS.load(Relaxed);
    crate::dictionary::idle();
    TICKS.load(Relaxed) != before
}
