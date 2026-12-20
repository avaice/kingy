// システムのデータのファイル（HTML のフォント、かな漢字変換の辞書）。一度だけ読んで、使うアプリに読み取り専用で写す。
// 読んだものは、アプリが終わっても持ったままにする（次に開くアプリがすぐ使える）
use crate::{fat32::Fat32, memory, paging, user};

const MAX: usize = user::SHARED_SLOTS;
const PATH: usize = 48;

#[derive(Clone, Copy)]
struct Loaded {
    path: [u8; PATH],
    path_len: usize,
    addr: usize, // 物理番地（続いたページ）
    len: usize,
}

static mut FILES: [Option<Loaded>; MAX] = [None; MAX];

// path のファイルを space に写して、(アプリの番地, 大きさ) を返す。path は呼ぶ側で確かめたもの
pub fn map(fs: &Fat32, space: usize, path: &[u8]) -> Option<(usize, usize)> {
    if path.len() > PATH {
        return None;
    }
    let files = unsafe { &mut *(&raw mut FILES) };
    let found = files.iter().position(|f| f.is_some_and(|f| f.path[..f.path_len].eq_ignore_ascii_case(path)));
    let index = match found {
        Some(index) => index,
        None => {
            let index = files.iter().position(Option::is_none)?;
            files[index] = Some(load(fs, path)?);
            index
        }
    };
    let file = files[index]?;
    let virt = user::SHARED_BASE + index * user::SHARED_SLOT;
    if !paging::user_buffer_mapped(space, virt, 1) {
        for page in 0..file.len.div_ceil(memory::PAGE_SIZE) {
            paging::map_shared_page(space, virt + page * memory::PAGE_SIZE, file.addr + page * memory::PAGE_SIZE);
        }
    }
    Some((virt, file.len))
}

fn load(fs: &Fat32, path: &[u8]) -> Option<Loaded> {
    let entry = fs.open(path).filter(|e| !e.dir)?;
    let len = entry.size as usize;
    if len == 0 || len > user::SHARED_SLOT {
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
    let mut stored = [0; PATH];
    stored[..path.len()].copy_from_slice(path);
    Some(Loaded { path: stored, path_len: path.len(), addr, len })
}
