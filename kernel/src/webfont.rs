// HTML の字のフォント（system/fonts/*.ttf）。一度だけ読んで、使うアプリに読み取り専用で写す。
// 読んだものは、アプリが終わっても持ったままにする（次に開くアプリがすぐ使える）
use crate::{fat32::Fat32, memory, paging, user};

const MAX: usize = 8;
const NAME: usize = 32;
const DIR: &[u8] = b"system/fonts/";

#[derive(Clone, Copy)]
struct Loaded {
    name: [u8; NAME],
    name_len: usize,
    addr: usize, // 物理番地（続いたページ）
    len: usize,
}

static mut FONTS: [Option<Loaded>; MAX] = [None; MAX];

// 名前は system/fonts/ の直下の .ttf だけ
fn valid(name: &[u8]) -> bool {
    (5..=NAME).contains(&name.len())
        && !name.contains(&b'/')
        && name[0] != b'.'
        && name[name.len() - 4..].eq_ignore_ascii_case(b".ttf")
}

// name のフォントを space に写して、(アプリの番地, 大きさ) を返す
pub fn map(fs: &Fat32, space: usize, name: &[u8]) -> Option<(usize, usize)> {
    if !valid(name) {
        return None;
    }
    let fonts = unsafe { &mut *(&raw mut FONTS) };
    let found = fonts.iter().position(|f| f.is_some_and(|f| f.name[..f.name_len].eq_ignore_ascii_case(name)));
    let index = match found {
        Some(index) => index,
        None => {
            let index = fonts.iter().position(Option::is_none)?;
            fonts[index] = Some(load(fs, name)?);
            index
        }
    };
    let font = fonts[index]?;
    let virt = user::FONT_BASE + index * user::FONT_SLOT;
    if !paging::user_buffer_mapped(space, virt, 1) {
        for page in 0..font.len.div_ceil(memory::PAGE_SIZE) {
            paging::map_shared_page(space, virt + page * memory::PAGE_SIZE, font.addr + page * memory::PAGE_SIZE);
        }
    }
    Some((virt, font.len))
}

fn load(fs: &Fat32, name: &[u8]) -> Option<Loaded> {
    let mut path = [0; DIR.len() + NAME];
    path[..DIR.len()].copy_from_slice(DIR);
    path[DIR.len()..DIR.len() + name.len()].copy_from_slice(name);
    let entry = fs.open(&path[..DIR.len() + name.len()]).filter(|e| !e.dir)?;
    let len = entry.size as usize;
    if len == 0 || len > user::FONT_SLOT {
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
    let mut stored = [0; NAME];
    stored[..name.len()].copy_from_slice(name);
    Some(Loaded { name: stored, name_len: name.len(), addr, len })
}
