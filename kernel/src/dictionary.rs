// かな漢字変換の辞書。FAT32 の system/dict.txt（tools/bake_dict.py で作る）を、初めて引くときにメモリへ読み込む。
// 1行が「よみ<TAB>候補/候補/…」で、よみのバイト列の順に並んでいる。
// ユーザー辞書（system/config/userdict.txt）は、1行が「よみ 語」。こちらの語を先に出す
use crate::{config, disk, fat32::Fat32, memory, remote_update, sentence};
use crate::ime::protocol::{ALTERNATIVE, RESIZE};

const FILE: &[u8] = b"system/dict.txt";
const SENTENCE_FILE: &[u8] = b"system/sentdict.bin";
const USER_FILE: &[u8] = b"system/config/userdict.txt";
const USER_PAGES: usize = 2; // ユーザー辞書は 8KB まで

static mut DATA: &[u8] = &[]; // 読み込むまでは空
static mut SENTENCE_DATA: &[u8] = &[];
static mut WORKSPACE: usize = 0;
static mut USER: &[u8] = &[];
static mut USER_BUFFER: usize = 0; // ユーザー辞書を置く場所（借りるまでは 0）
static mut USER_LOADED: bool = false;

// 次に引くときに、ユーザー辞書を読み直す
pub fn reload() {
    unsafe { USER_LOADED = false };
}

fn load_user(fs: &Fat32) -> &'static [u8] {
    unsafe {
        if USER_BUFFER == 0 {
            USER_BUFFER = memory::alloc_contiguous(USER_PAGES).unwrap_or(0);
        }
        if USER_BUFFER == 0 {
            return &[];
        }
        let buf = core::slice::from_raw_parts_mut(USER_BUFFER as *mut u8, USER_PAGES * memory::PAGE_SIZE);
        config::read(fs, USER_FILE, buf).unwrap_or(&[])
    }
}

fn load(fs: &Fat32, path: &[u8], limit: usize) -> Option<&'static [u8]> {
    let entry = fs.open(path).filter(|e| !e.dir && e.size > 0)?;
    let len = entry.size as usize;
    if len > limit {
        return None;
    }
    let pages = len.div_ceil(memory::PAGE_SIZE);
    let addr = memory::alloc_contiguous(pages)?;
    let buf = unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, pages * memory::PAGE_SIZE) };
    if fs.read_file(&entry, buf).is_none() {
        for page in 0..pages {
            memory::free(addr + page * memory::PAGE_SIZE);
        }
        return None;
    }
    Some(&buf[..len])
}

unsafe fn load_standard(fs: &Fat32, sentences: bool) {
    use remote_update::DICTIONARY_LIMIT;
    unsafe {
        if sentences {
            SENTENCE_DATA = load(fs, SENTENCE_FILE, DICTIONARY_LIMIT).unwrap_or(&[]);
        } else {
            DATA = load(fs, FILE, DICTIONARY_LIMIT).unwrap_or(&[]);
        }
    }
}

// reading の index 番目の候補。辞書がなかったり、候補がなかったりしたら None（割り込みを止めた状態で呼ぶ）
pub fn lookup(fs: &Fat32, reading: &[u8], index: usize) -> Option<&'static [u8]> {
    let (user, data) = disk::locked(|| unsafe {
        let user = user(fs);
        let loaded = DATA;
        if loaded.is_empty() {
            load_standard(fs, false);
        }
        (user, DATA)
    });

    let mut index = index;
    for line in user.split(|&c| c == b'\n') {
        let word = line.strip_prefix(reading).and_then(|rest| rest.strip_prefix(b" ")).map(<[u8]>::trim_ascii);
        if let Some(word) = word.filter(|word| !word.is_empty()) {
            if index == 0 {
                return Some(word);
            }
            index -= 1;
        }
    }

    // 行の先頭から先頭までの範囲を、半分ずつに狭める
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

// ディスクロックの中で、割り込みを止めてから呼ぶ。
unsafe fn user(fs: &Fat32) -> &'static [u8] {
    unsafe {
        if !USER_LOADED {
            USER = load_user(fs);
            USER_LOADED = true;
        }
        USER
    }
}

pub fn convert(fs: &Fat32, reading: &[u8], request: u64, out: &mut [u8]) -> Option<usize> {
    let (data, user) = unsafe {
        let loaded = SENTENCE_DATA;
        if USER_LOADED && !loaded.is_empty() {
            (loaded, USER)
        } else {
            disk::locked(|| {
                let loaded = SENTENCE_DATA;
                if loaded.is_empty() {
                    load_standard(fs, true);
                }
                (SENTENCE_DATA, user(fs))
            })
        }
    };
    let dictionary = sentence::Dictionary::open(data)?;
    match request & (u64::MAX << 48) {
        ALTERNATIVE => return sentence::candidate(&dictionary, user, reading, request, out),
        RESIZE => {}
        0 if request == 0 => {}
        _ => return None,
    }

    // 呼び出し元（ランチャーとシステムコール）は割り込みを止めている。
    let scratch = unsafe {
        if WORKSPACE == 0 {
            let size = core::mem::size_of::<sentence::Scratch>();
            WORKSPACE = memory::alloc_contiguous(size.div_ceil(memory::PAGE_SIZE))?;
            core::ptr::write_bytes(WORKSPACE as *mut u8, 0, size);
        }
        &mut *(WORKSPACE as *mut sentence::Scratch)
    };
    sentence::convert(&dictionary, user, reading, request, out, scratch)
}
