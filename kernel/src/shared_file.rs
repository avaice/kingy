// システムのデータのファイル（HTML のフォント、かな漢字変換の辞書）。一度だけ読んで、使うアプリに読み取り専用で写す。
// 読んだものは、アプリが終わっても持ったままにする（次に開くアプリがすぐ使える）
use crate::{disk, fat32::{Entry, Fat32}, launcher, memory, paging, user};

const MAX: usize = user::SHARED_FILES;
const PATH: usize = 48;
const STEP: usize = 16 * 1024; // step が一度に読む大きさ

// 使われる前に、step で少しずつ読んでおくファイル（文の変換の辞書と言語モデル）。
// 大きいので、最初に使うときに読むと、遅い USB では読み終わるまで 20 秒ほどアプリが止まる
pub const AHEAD: [&[u8]; 2] = [b"system/sentdict.bin", b"system/lm.bin"];

#[derive(Clone, Copy)]
struct Loaded {
    path: [u8; PATH],
    path_len: usize,
    addr: usize, // 物理番地（続いたページ）
    virt: usize, // アプリに写す番地
    len: usize,
    entry: Entry,
    read: usize, // 読み終えた長さ（len になるまでは、アプリに写さない）
}

// ディスクを借りている間（disk::locked）だけ読み書きする
static mut FILES: [Option<Loaded>; MAX] = [None; MAX];
static mut NEXT: usize = 0; // AHEAD のうち、step が次に読むもの

fn files() -> &'static mut [Option<Loaded>; MAX] {
    unsafe { &mut *(&raw mut FILES) }
}

// path のファイルを space に写して、(アプリの番地, 大きさ) を返す。path は呼ぶ側で確かめたもの
pub fn map(fs: &Fat32, space: usize, path: &[u8]) -> Option<(usize, usize)> {
    let index = find(path).or_else(|| open(fs, path))?;
    read(fs, index, usize::MAX)?; // step が読んでいる途中なら、残りを読む
    let file = files()[index]?;
    if !paging::user_buffer_mapped(space, file.virt, 1) {
        for page in 0..file.len.div_ceil(memory::PAGE_SIZE) {
            paging::map_shared_page(space, file.virt + page * memory::PAGE_SIZE, file.addr + page * memory::PAGE_SIZE);
        }
    }
    Some((file.virt, file.len))
}

// path は、step がこれから読む（読んでいる途中の）ファイル
pub fn pending(path: &[u8]) -> bool {
    AHEAD.iter().skip(unsafe { NEXT }).any(|ahead| ahead.eq_ignore_ascii_case(path))
}

// 手の空いているときに呼ぶ。AHEAD のファイルを少しずつ読む（割り込みを止めた状態で呼ぶ）
pub fn step() {
    let next = unsafe { NEXT };
    let (Some(path), Some(fs)) = (AHEAD.get(next), launcher::fs()) else { return };
    if disk::busy() {
        return; // ほかのタスクが読み書きしている間は、待たない
    }
    // 読めないファイルは飛ばす（使うときに map がもう一度試す）
    let done = disk::locked(|| {
        let Some(index) = find(path).or_else(|| open(fs, path)) else { return true };
        read(fs, index, STEP).is_none_or(|()| files()[index].is_some_and(|file| file.read == file.len))
    });
    if done {
        unsafe { NEXT = next + 1 };
    }
}

fn find(path: &[u8]) -> Option<usize> {
    files().iter().position(|f| f.is_some_and(|f| f.path[..f.path_len].eq_ignore_ascii_case(path)))
}

// path のファイルを読む場所を借りる（まだ読まない）
fn open(fs: &Fat32, path: &[u8]) -> Option<usize> {
    if path.len() > PATH {
        return None;
    }
    let index = files().iter().position(Option::is_none)?;
    let entry = fs.open(path).filter(|e| !e.dir)?;
    let len = entry.size as usize;
    if len == 0 || len > user::SHARED_LIMIT {
        return None;
    }
    // 前から詰めて写す
    let pages = len.div_ceil(memory::PAGE_SIZE);
    let virt = files().iter().flatten().map(|f| f.virt + f.len.next_multiple_of(memory::PAGE_SIZE)).max().unwrap_or(user::SHARED_BASE);
    if virt + pages * memory::PAGE_SIZE > user::SHARED_END {
        return None;
    }
    let addr = memory::alloc_contiguous(pages)?;
    let mut stored = [0; PATH];
    stored[..path.len()].copy_from_slice(path);
    files()[index] = Some(Loaded { path: stored, path_len: path.len(), addr, virt, len, entry, read: 0 });
    Some(index)
}

// index 番目のファイルの続きを、limit バイトまで読む。読めなければ、借りた場所を返して None
fn read(fs: &Fat32, index: usize, limit: usize) -> Option<()> {
    let file = files()[index].as_mut()?;
    if file.read == file.len {
        return Some(());
    }
    let pages = file.len.div_ceil(memory::PAGE_SIZE);
    let buf = unsafe { core::slice::from_raw_parts_mut(file.addr as *mut u8, pages * memory::PAGE_SIZE) };
    let end = file.len.min(file.read.saturating_add(limit));
    let ok = if file.read == 0 && end == file.len {
        fs.read_file(&file.entry, buf).is_some() // 全部を一度に読むときは、続いているクラスタをまとめて読める
    } else {
        fs.read_at(&file.entry, file.read, &mut buf[file.read..end]) == Some(end - file.read)
    };
    if ok {
        file.read = end;
        return Some(());
    }
    for page in 0..pages {
        memory::free(file.addr + page * memory::PAGE_SIZE);
    }
    files()[index] = None;
    None
}
