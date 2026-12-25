use crate::io::without_interrupts;

const CLEAR_ON_FREE: bool = true; // メモリを解放するときに0でクリアするかどうか（解放したはずの情報が残ってるのはなんか気持ち悪いと思った）
pub const PAGE_SIZE: usize = 4096;

// 貸し出すメモリ
//   1MB〜2MB: 起動直後から使える（stage2 がページングに登録している）。ページングの表はここから借りる
//   2MB〜high_start(): カーネル（kernel.ld）。貸し出さない
//   high_start()〜LIMIT: BIOS の一覧（E820）で「使ってよい」とされた場所。paging::init が登録してから使える
const LOW_START: usize = 0x10_0000;
const LOW_END: usize = 0x20_0000;
const INITIAL_PAGES: usize = (512 << 20) / PAGE_SIZE;
#[cfg(target_arch = "x86")]
const LIMIT: usize = INITIAL_PAGES * PAGE_SIZE;
#[cfg(target_arch = "x86_64")]
const LIMIT: usize = 64 << 30; // 直接マップする物理アドレスの上限

// 通常の貸し出しは DMA と BIOS (saved_cr3) のため 4 GiB 未満に限定する。
const DMA_PAGES: usize = ((1u64 << 32) / PAGE_SIZE as u64) as usize;
static mut PAGE_COUNT: usize = INITIAL_PAGES;
#[cfg(target_arch = "x86_64")]
static mut USER_HINT: usize = DMA_PAGES;

// stage2 が BIOS にもらったメモリの一覧（stage2.asm の e820_count / e820_table と同じ場所）
const E820_COUNT: usize = 0x0FF8;
const E820_TABLE: usize = 0x1000;
const E820_USABLE: u32 = 1;

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct E820Entry {
    base: u64,
    len: u64,
    kind: u32,
    ext: u32,
}

// 帳簿：1ページにつき1bit（1 = 貸し出せる、0 = 使用中か、そもそも貸し出さない場所）
static mut INITIAL: [u8; INITIAL_PAGES / 8] = [0; INITIAL_PAGES / 8];
static mut FREE: *mut u8 = (&raw mut INITIAL).cast();
static mut TOTAL: usize = 0; // 貸し出せるページの数
static mut USED: usize = 0;  // 貸し出し中のページの数
static mut HINT: usize = 0;  // ここより前の HIGH には空きがない（探し始める位置）

// カーネルの終わり
pub fn high_start() -> usize {
    (&raw const crate::__bss_end as usize).next_multiple_of(PAGE_SIZE)
}

fn is_free(index: usize) -> bool {
    unsafe { *FREE.add(index / 8) & (1 << (index % 8)) != 0 }
}

fn set_free(index: usize, free: bool) {
    unsafe {
        if free {
            *FREE.add(index / 8) |= 1 << (index % 8); // そのbitだけ1にする
        } else {
            *FREE.add(index / 8) &= !(1 << (index % 8)); // そのbitだけ0にする
        }
    }
}

fn add_range(start: usize, end: usize) {
    let first = start.div_ceil(PAGE_SIZE);
    let last = end.min(LIMIT) / PAGE_SIZE;
    for index in first..last {
        #[cfg(feature = "lab")]
        if !is_free(index) && crate::lab::reserve(index * PAGE_SIZE) {
            continue;
        }
        if !is_free(index) {
            set_free(index, true);
            unsafe { TOTAL += 1 };
        }
    }
}

// BIOS の一覧で「使ってよい」とされた範囲のうち、high_start()〜LIMIT にかかる部分ごとに f を呼ぶ
pub fn for_each_high(mut f: impl FnMut(usize, usize)) {
    let count = unsafe { core::ptr::read_volatile(E820_COUNT as *const u16) } as usize;
    for i in 0..count.min(64) {
        let entry = unsafe { core::ptr::read_volatile((E820_TABLE + i * 24) as *const E820Entry) };
        if entry.kind != E820_USABLE || entry.ext & 1 == 0 {
            continue; // 使ってはいけない場所（ext の bit0 が 0 の行は無視する決まり）
        }
        let start = entry.base.max(high_start() as u64).min(LIMIT as u64) as usize;
        let end = entry.base.saturating_add(entry.len).min(LIMIT as u64) as usize;
        if start < end {
            f(start, end);
        }
    }
}

// 起動したらすぐ呼ぶ（E820 の一覧は 0x1000 にあり、カーネルのスタックが伸びると上書きされうるため）
pub fn init() {
    add_range(LOW_START, LOW_END);
    for_each_high(|start, end| add_range(start, end.min(INITIAL_PAGES * PAGE_SIZE)));
    unsafe { HINT = high_start() / PAGE_SIZE };
    refill_pool();
}

// 直接マップが有効になってから、実際の E820 の終端に合わせて帳簿を拡大する。
// 初期のページテーブル・予備ページ・新しい帳簿自身の使用状況も引き継ぐ。
#[cfg(target_arch = "x86_64")]
pub fn extend() {
    let mut pages = INITIAL_PAGES;
    for_each_high(|_, end| pages = pages.max(end / PAGE_SIZE));
    if pages == INITIAL_PAGES {
        return;
    }
    let Some(addr) = alloc_contiguous(pages.div_ceil(8 * PAGE_SIZE)) else { return };
    unsafe {
        core::ptr::copy_nonoverlapping(FREE, addr as *mut u8, INITIAL_PAGES / 8);
        FREE = addr as *mut u8;
        PAGE_COUNT = pages;
    }
    for_each_high(|start, end| add_range(start.max(INITIAL_PAGES * PAGE_SIZE), end));
}

// アプリのページには 4 GiB 以上を優先して、機器の使える低い番地を残す。
pub fn alloc_user() -> Option<usize> {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        if USER_HINT < PAGE_COUNT {
            let found = without_interrupts(|| {
                let index = (USER_HINT..PAGE_COUNT).find(|&i| is_free(i));
                USER_HINT = index.map_or(PAGE_COUNT, |index| index + 1);
                index.map(reserve)
            });
            if let Some(addr) = found {
                clear_memory(addr);
                return Some(addr);
            }
        }
    }
    alloc()
}

fn clear_memory(addr: usize) {
    unsafe { core::ptr::write_bytes(addr as *mut u8, 0, PAGE_SIZE) };
}

// 帳簿に「使用中」と書いて番地を返す（割り込みを止めた状態で呼ぶ。別のタスクに同じページを貸さないように）
fn reserve(index: usize) -> usize {
    set_free(index, false);
    unsafe { USED += 1 };
    index * PAGE_SIZE
}

// 割り込み中のページフォルトが、足りないメモリでもシステムコールを終わらせるための予備のページ
const POOL_SIZE: usize = 16;
static mut POOL: [usize; POOL_SIZE] = [0; POOL_SIZE];
static mut POOL_LEN: usize = 0;
static mut URGENT: bool = false; // true の間は、alloc が尽きたら予備から出す

// 予備を満たす（足りなくなったら、アプリが終わった後などに呼ぶ）
pub fn refill_pool() {
    while unsafe { POOL_LEN } < POOL_SIZE {
        let Some(page) = alloc_free() else { return };
        unsafe {
            POOL[POOL_LEN] = page;
            POOL_LEN += 1;
        }
    }
}

// 予備を使ってよい状態にして f を動かす
pub fn urgent<T>(f: impl FnOnce() -> T) -> T {
    unsafe { URGENT = true };
    let result = f();
    unsafe { URGENT = false };
    result
}

pub fn alloc() -> Option<usize> {
    if let Some(page) = alloc_free() {
        return Some(page);
    }
    unsafe {
        if URGENT && POOL_LEN > 0 {
            POOL_LEN -= 1;
            let page = POOL[POOL_LEN];
            clear_memory(page);
            return Some(page);
        }
    }
    None
}

fn alloc_free() -> Option<usize> {
    let addr = without_interrupts(|| {
        // ページングの表などは、先に 1MB〜2MB から借りる（HIGH はページングに登録されるまで触れないため）
        if let Some(index) = (LOW_START / PAGE_SIZE..LOW_END / PAGE_SIZE).find(|&i| is_free(i)) {
            return Some(reserve(index));
        }
        let start = unsafe { HINT };
        let index = (start..unsafe { PAGE_COUNT.min(DMA_PAGES) }).find(|&i| is_free(i))?;
        unsafe { HINT = index + 1 };
        Some(reserve(index))
    })?;
    clear_memory(addr);
    Some(addr)
}

// 番地が続いている count ページを借りる（大きなバッファ用。HIGH からだけ探す）
pub fn alloc_contiguous(count: usize) -> Option<usize> {
    let addr = without_interrupts(|| {
        let mut run = 0;
        for index in high_start() / PAGE_SIZE..unsafe { PAGE_COUNT.min(DMA_PAGES) } {
            run = if is_free(index) { run + 1 } else { 0 };
            if run == count {
                let first = index + 1 - count;
                for i in first..=index {
                    reserve(i);
                }
                return Some(first * PAGE_SIZE);
            }
        }
        None
    })?;
    for i in 0..count {
        clear_memory(addr + i * PAGE_SIZE);
    }
    Some(addr)
}

// 大きな表を、スタックに載せずに借りたメモリへ置く。全部 None で始まる
pub fn alloc_table<T, const N: usize>() -> Option<&'static mut [Option<T>; N]> {
    let table = alloc_contiguous(size_of::<[Option<T>; N]>().div_ceil(PAGE_SIZE))? as *mut Option<T>;
    for i in 0..N {
        unsafe { table.add(i).write(None) };
    }
    Some(unsafe { &mut *table.cast() })
}

pub fn free(addr: usize) -> Option<usize> {
    let index = addr / PAGE_SIZE;
    let low = (LOW_START..LOW_END).contains(&addr);
    let high = addr >= high_start() && index < unsafe { PAGE_COUNT };
    if !(low || high) || addr % PAGE_SIZE != 0 || is_free(index) {
        return None; // 範囲外やページサイズがおかしいアドレス、二重の解放は無視
    }
    if CLEAR_ON_FREE {
        clear_memory(addr);
    }
    without_interrupts(|| unsafe {
        set_free(index, true);
        USED -= 1;
        #[cfg(target_arch = "x86_64")]
        if index >= DMA_PAGES {
            USER_HINT = USER_HINT.min(index);
        }
        if high && index < HINT {
            HINT = index;
        }
    });
    Some(addr)
}

// (貸し出し中のページの数, 貸し出せるページの数)
pub fn usage() -> (usize, usize) {
    unsafe { (USED, TOTAL) }
}
