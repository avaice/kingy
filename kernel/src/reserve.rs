// アプリが RESERVE で予約したメモリ。番地だけ先に取り、ページはさわった時（ページフォルト）に渡す
//   予約は mmap（匿名・読み書き・0 で埋まっている）、RELEASE は munmap、DISCARD は madvise(DONTNEED) と同じ
//   予約の番地は番号（ページ単位）で持つ。予約中の範囲は番地順に並べ、解放された範囲は穴として覚えて、次の予約で使い回す
use crate::table::Table;
use crate::{memory, paging, process};

#[cfg(target_arch = "x86")]
pub const BASE: usize = 0x8000_0000;
#[cfg(target_arch = "x86_64")]
pub const BASE: usize = paging::USER_BASE + 0x40_0000_0000; // アプリの先頭から 256GB 先（ヒープ・リクエスト・画面・スタックと重ならない）
#[cfg(target_arch = "x86")]
const SPAN_PAGES: usize = 0x4000_0000 / memory::PAGE_SIZE;
#[cfg(target_arch = "x86_64")]
const SPAN_PAGES: usize = 0x10_0000_0000 / memory::PAGE_SIZE; // 64GB まで
#[cfg(target_arch = "x86")]
const VIRTUAL_MAX_PAGES: usize = SPAN_PAGES;
#[cfg(target_arch = "x86_64")]
const VIRTUAL_MAX_PAGES: usize = 0x1_0000_0000 / memory::PAGE_SIZE; // 予約できる合計は 4GB まで（仮想なので安い）
const LIVE_MAX: usize = 512; // 同時に持てる予約の数
const HOLE_MAX: usize = 128; // 覚えておく穴の数（溢れた穴は忘れる。失うのは番地だけ）

#[derive(Clone, Copy)]
struct Range {
    start: u32, // BASE からのページ番号
    end: u32,
    guard: bool, // 先頭の1ページは、さわると止まる
}

const NONE: Range = Range { start: 0, end: 0, guard: false };

struct Space {
    next: usize,         // これより先はまだ予約したことがない
    reserved: usize,     // 予約中のページの合計
    resident: usize,     // その中でページを持っているもの
    live: [Range; LIVE_MAX],
    live_len: usize,
    holes: [Range; HOLE_MAX],
    hole_len: usize,
}

const EMPTY: Space = Space { next: 0, reserved: 0, resident: 0, live: [NONE; LIVE_MAX], live_len: 0, holes: [NONE; HOLE_MAX], hole_len: 0 };

// タスクごとの表。カーネルの静的な場所には置かず、初めて予約したときに物理ページから借りる（以後は使い回す）
static mut SPACES: Table<usize> = Table::new(&0);
const SPACE_PAGES: usize = core::mem::size_of::<Space>().div_ceil(memory::PAGE_SIZE);

fn spaces() -> &'static mut Table<usize> {
    unsafe { &mut *(&raw mut SPACES) }
}

// task 番目まで使えるようにする（process::slot）。メモリが足りなければ false
pub fn reach(task: usize) -> bool {
    spaces().reach(task)
}

fn space(task: usize) -> Option<&'static mut Space> {
    let addr = spaces()[task];
    (addr != 0).then(|| unsafe { &mut *(addr as *mut Space) }) // カーネルからは物理番地がそのまま見える
}

fn space_or_new(task: usize) -> Option<&'static mut Space> {
    if spaces()[task] == 0 {
        let addr = memory::alloc_contiguous(SPACE_PAGES)?;
        unsafe { (addr as *mut Space).write(EMPTY) };
        spaces()[task] = addr;
    }
    space(task)
}

// task が新しく始まるときに、予約を空にする（ページはアドレス空間と一緒に返される）
pub fn reset(task: usize) {
    let Some(s) = space(task) else { return };
    s.next = 0;
    s.reserved = 0;
    s.resident = 0;
    s.live_len = 0;
    s.hole_len = 0;
}

// ページを持っている予約のページ数
pub fn resident(task: usize) -> usize {
    space(task).map_or(0, |s| s.resident)
}

// 番地 addr がある、予約の番号
fn find(s: &Space, addr: usize) -> Option<usize> {
    let page = addr.checked_sub(BASE)? / memory::PAGE_SIZE;
    let live = &s.live[..s.live_len];
    let i = live.partition_point(|r| (r.end as usize) <= page); // end が page より後の、最初の予約
    live.get(i).filter(|r| r.start as usize <= page).map(|_| i)
}

// 番地 addr が、さわってよい予約の中にある
pub fn contains(task: usize, addr: usize) -> bool {
    let Some(s) = space(task) else { return false };
    find(s, addr).is_some_and(|i| !s.live[i].guard || (addr - BASE) / memory::PAGE_SIZE > s.live[i].start as usize)
}

fn insert(list: &mut [Range], len: &mut usize, at: usize, range: Range) {
    list.copy_within(at..*len, at + 1);
    list[at] = range;
    *len += 1;
}

fn remove(list: &mut [Range], len: &mut usize, at: usize) {
    list.copy_within(at + 1..*len, at);
    *len -= 1;
}

// len byte を予約して、先頭の番地を返す。guard なら、先頭の1ページはさわれない
pub fn reserve(task: usize, len: usize, guard: bool) -> Option<usize> {
    let s = space_or_new(task)?;
    let pages = len.div_ceil(memory::PAGE_SIZE);
    if pages == 0 || pages > VIRTUAL_MAX_PAGES - s.reserved || s.live_len == LIVE_MAX {
        return None;
    }
    let start = match s.holes[..s.hole_len].iter().position(|h| (h.end - h.start) as usize >= pages) {
        Some(i) => {
            let hole = &mut s.holes[i];
            let start = hole.start as usize;
            hole.start += pages as u32;
            if hole.start == hole.end {
                remove(&mut s.holes, &mut s.hole_len, i);
            }
            start
        }
        None => {
            if pages > SPAN_PAGES - s.next {
                return None;
            }
            s.next += pages;
            s.next - pages
        }
    };
    let at = s.live[..s.live_len].partition_point(|r| (r.start as usize) < start);
    insert(&mut s.live, &mut s.live_len, at, Range { start: start as u32, end: (start + pages) as u32, guard });
    s.reserved += pages;
    Some(BASE + start * memory::PAGE_SIZE)
}

// [addr, addr + len) を含む、予約の番号とページ番号の範囲。addr は page 境界、範囲は 1 つの予約に収まっていること
fn locate(s: &Space, addr: usize, len: usize) -> Option<(usize, usize, usize)> {
    if len == 0 || addr % memory::PAGE_SIZE != 0 {
        return None;
    }
    let first = addr.checked_sub(BASE)? / memory::PAGE_SIZE;
    let last = first.checked_add(len.div_ceil(memory::PAGE_SIZE))?;
    let i = find(s, addr)?;
    (last <= s.live[i].end as usize).then_some((i, first, last))
}

// [first, last) のページを外して返す。外したページ数を返す
fn free_pages(first: usize, last: usize) -> usize {
    process::unmap(BASE + first * memory::PAGE_SIZE, last - first)
}

// 動いているアプリの予約を手放して、ページを返す。予約の一部だけでもよい。範囲が予約の外にかかっていたら false
pub fn release(addr: usize, len: usize) -> bool {
    let Some(s) = space(process::current()) else { return false };
    let Some((i, first, last)) = locate(s, addr, len) else { return false };
    let r = s.live[i];
    let (before, after) = (first > r.start as usize, last < r.end as usize);
    if before && after && s.live_len == LIVE_MAX {
        return false; // 真ん中を抜くと予約が 1 つ増えるが、置き場所がない
    }
    match (before, after) {
        (false, false) => remove(&mut s.live, &mut s.live_len, i),
        (true, false) => s.live[i].end = first as u32,
        (false, true) => (s.live[i].start, s.live[i].guard) = (last as u32, false),
        (true, true) => {
            s.live[i].end = first as u32;
            insert(&mut s.live, &mut s.live_len, i + 1, Range { start: last as u32, end: r.end, guard: false });
        }
    }
    s.reserved -= last - first;
    s.resident -= free_pages(first, last);
    add_hole(s, Range { start: first as u32, end: last as u32, guard: false });
    true
}

// 穴に足す。隣の穴とはつなげ、いちばん後ろの穴は「まだ予約したことがない所」に戻す
fn add_hole(s: &mut Space, mut hole: Range) {
    let list = &mut s.holes;
    let mut at = list[..s.hole_len].partition_point(|h| h.start < hole.start);
    if at < s.hole_len && list[at].start == hole.end {
        hole.end = list[at].end;
        remove(list, &mut s.hole_len, at);
    }
    if at > 0 && list[at - 1].end == hole.start {
        hole.start = list[at - 1].start;
        remove(list, &mut s.hole_len, at - 1);
        at -= 1;
    }
    if hole.end as usize == s.next {
        s.next = hole.start as usize;
    } else if s.hole_len < HOLE_MAX {
        insert(list, &mut s.hole_len, at, hole);
    }
}

// ページだけ返して、予約は残す（次にさわると、0 で埋まった新しいページが来る）
pub fn discard(addr: usize, len: usize) -> bool {
    let Some(s) = space(process::current()) else { return false };
    let Some((_, first, last)) = locate(s, addr, len) else { return false };
    s.resident -= free_pages(first, last);
    true
}

// ページの使い方を、実行（code）か読み書きに切り替える。両方はできない。実行に切り替えるなら、先に全部のページにさわっておく
pub fn protect(addr: usize, len: usize, code: bool) -> bool {
    let Some(s) = space(process::current()) else { return false };
    let Some((_, first, last)) = locate(s, addr, len) else { return false };
    process::protect(BASE + first * memory::PAGE_SIZE, last - first, code)
}

pub enum Fill {
    Mapped,
    OutOfMemory,
}

// 予約の中の addr にページを渡す。used はアプリが持っているほかのページ数（ヒープ）。limit は合わせてのページ数の上限
pub fn fill(task: usize, addr: usize, used: usize, limit: usize) -> Fill {
    let Some(s) = space(task) else { return Fill::OutOfMemory };
    if used + s.resident >= limit {
        return Fill::OutOfMemory;
    }
    let Some(page) = memory::alloc_user() else { return Fill::OutOfMemory }; // 0 で埋めて渡される
    if !paging::try_map_user_page(process::space_of(task), addr & !(memory::PAGE_SIZE - 1), page) {
        memory::free(page);
        return Fill::OutOfMemory;
    }
    s.resident += 1;
    Fill::Mapped
}

// カーネルがアプリの番地に書くとき、ページを渡せなかったら、使い捨ての 1 ページ（scratch）をそこに写す（書いた内容は残らない）
pub fn fill_scratch(task: usize, addr: usize, scratch: usize) -> bool {
    if !paging::try_map_user_page(process::space_of(task), addr & !(memory::PAGE_SIZE - 1), scratch) {
        return false;
    }
    let Some(s) = space(task) else { return false };
    s.resident += 1; // 解放のとき、外したページの数だけ引かれる
    true
}
