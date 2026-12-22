// かな漢字変換の辞書を引く。辞書のファイルはカーネルが一度だけ読んで、読み取り専用で写す（DICTIONARY）。
// system/dict.txt は 1行が「よみ<TAB>候補/候補/…」で、よみのバイト列の順に並んでいる。
// ユーザー辞書（system/config/userdict.txt）は、1行が「よみ 語」。こちらの語を先に出す
use crate::ime::protocol::{ALTERNATIVE, RESIZE};
use crate::{DICTIONARY, USER_DICTIONARY, ok, reserve, revision, sentence, syscall};

const USER_MAX: usize = 8192; // ユーザー辞書は 8KB まで

static mut WORDS: Option<&'static [u8]> = None;
static mut SENTENCES: Option<&'static [u8]> = None;
static mut USER: [u8; USER_MAX] = [0; USER_MAX];
static mut USER_LEN: usize = 0;
static mut USER_REVISION: Option<u64> = None; // 読んだときの REVISION
static mut SCRATCH: usize = 0; // 文の変換の作業場所（借りるまでは 0）

// kind 0 は語の辞書、1 は文の変換の辞書。なければ空
fn mapped(kind: u64) -> &'static [u8] {
    let slot = unsafe { if kind == 0 { &mut *(&raw mut WORDS) } else { &mut *(&raw mut SENTENCES) } };
    *slot.get_or_insert_with(|| {
        let mut size = 0u64;
        ok(syscall(DICTIONARY, [kind, (&raw mut size) as u64, 0, 0, 0, 0]))
            .map_or(&[][..], |addr| unsafe { core::slice::from_raw_parts(addr as *const u8, size as usize) })
    })
}

// 設定が変わったら（ユーザー辞書を書き換えたかもしれない）、読み直す
fn user() -> &'static [u8] {
    let now = revision();
    unsafe {
        if USER_REVISION != Some(now) {
            USER_REVISION = Some(now);
            let buf = &mut *(&raw mut USER);
            USER_LEN = ok(syscall(USER_DICTIONARY, [buf.as_mut_ptr() as u64, USER_MAX as u64, 0, 0, 0, 0])).map_or(0, |len| len as usize);
        }
        &(&*(&raw const USER))[..USER_LEN]
    }
}

// reading の index 番目の候補。辞書がなかったり、候補がなかったりしたら None
pub fn lookup(reading: &[u8], index: usize) -> Option<&'static [u8]> {
    let mut index = index;
    for line in user().split(|&c| c == b'\n') {
        let word = line.strip_prefix(reading).and_then(|rest| rest.strip_prefix(b" ")).map(<[u8]>::trim_ascii);
        if let Some(word) = word.filter(|word| !word.is_empty()) {
            if index == 0 {
                return Some(word);
            }
            index -= 1;
        }
    }

    // 行の先頭から先頭までの範囲を、半分ずつに狭める
    let data = mapped(0);
    let (mut low, mut high) = (0, data.len());
    while low < high {
        let middle = (low + high) / 2;
        let start = data[..middle].iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1);
        let end = data[middle..].iter().position(|&c| c == b'\n').map_or(data.len(), |i| middle + i);
        let line = &data[start..end];
        let tab = line.iter().position(|&c| c == b'\t')?;
        match line[..tab].cmp(reading) {
            core::cmp::Ordering::Less => low = end + 1,
            core::cmp::Ordering::Greater => high = start,
            core::cmp::Ordering::Equal => return line[tab + 1..].split(|&c| c == b'/').nth(index),
        }
    }
    None
}

// 文の変換（ime::protocol の形で out に書く）。書いた長さを返す
pub fn convert(reading: &[u8], request: u64, out: &mut [u8]) -> Option<usize> {
    let user = user();
    let dictionary = sentence::Dictionary::open(mapped(1))?;
    match request & (u64::MAX << 48) {
        ALTERNATIVE => return sentence::candidate(&dictionary, user, reading, request, out),
        RESIZE => {}
        0 if request >> 16 == 0 => {}
        _ => return None,
    }
    let scratch = unsafe {
        if SCRATCH == 0 {
            SCRATCH = reserve(core::mem::size_of::<sentence::Scratch>())?; // 0 で埋まっている
        }
        &mut *(SCRATCH as *mut sentence::Scratch)
    };
    sentence::convert(&dictionary, user, reading, request, out, scratch)
}
