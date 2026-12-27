use crate::{graphics, memory};

const PRESENT: u64 = 1 << 0;  // この行は有効
const WRITABLE: u64 = 1 << 1; // 書き込みOK
const USER: u64 = 1 << 2;     // アプリ（Ring3）も入ってOK
const WRITE_COMBINE: u64 = 1 << 3; // 書き込みをまとめて送る（画面用。PAT の1番を使う行になる）
const NO_CACHE: u64 = 1 << 4; // キャッシュしない（機器のレジスタ用）
const HUGE: u64 = 1 << 7;     // 2MBをまとめて1行で表す
const SHARED: u64 = 1 << 9;   // ほかのアプリと共有している（CPU は使わない bit）。アプリが終わっても解放しない
const NO_EXECUTE: u64 = 1 << 63; // 機械語として動かせない（enable_no_execute が true のときだけ使える）
const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000; // 行の中の「住所」部分

// アプリ用のアドレス空間の始まり
#[cfg(target_arch = "x86")]
pub const USER_BASE: usize = 0x4000_0000;
#[cfg(target_arch = "x86_64")]
pub const USER_BASE: usize = 0x80_0000_0000;

const HUGE_SIZE: usize = 0x20_0000; // 2MB

static mut KERNEL_PML4: usize = 0;
static mut KERNEL_PDPT: usize = 0;
static mut VRAM_FLAGS: u64 = NO_CACHE;
static mut DATA_FLAGS: u64 = 0; // 機械語を置かないページに付ける。実行を禁じられない CPU（Pentium III など）では 0

// アプリのページの使い方
#[derive(Clone, Copy)]
pub enum Access {
    Data, // 読み書きできて、実行できない
    Code, // 読んで実行できて、書けない
    All,  // 読み書きも実行もできる（機械語とデータの境目がわからないアプリ）
}

impl Access {
    fn flags(self) -> u64 {
        match self {
            Access::Data => WRITABLE | unsafe { DATA_FLAGS },
            Access::Code => 0,
            Access::All => WRITABLE,
        }
    }
}

// アドレスを512行の表として扱う
// 1行は住所を入れるために 8バイト必要。4KB ÷ 8バイト = 512行
fn table(addr: usize) -> &'static mut [u64; 512] {
    unsafe { &mut *(addr as *mut [u64; 512]) }
}

// 次の段の表の住所を返す。まだなければページを借りて作る
fn next_table(entry: &mut u64, flags: u64) -> usize {
    if *entry & PRESENT == 0 {
        let page = memory::alloc().unwrap();
        *entry = page as u64 | flags;
    }
    (*entry & ADDR_MASK) as usize
}

// 次の段の表の住所を返す。ページが借りられなければ None
fn try_next_table(entry: &mut u64, flags: u64) -> Option<usize> {
    if *entry & PRESENT == 0 {
        *entry = memory::alloc()? as u64 | flags;
    }
    Some((*entry & ADDR_MASK) as usize)
}

// PD以下をまとめて登録する
fn map_huge(pdpt: usize, virt: usize, phys: usize, flags: u64) {
    let index = (virt >> 30) & 0x1FF;
    let entry = &mut table(pdpt)[index];
    let pd = next_table(entry, if cfg!(target_arch = "x86") { PRESENT } else { PRESENT | WRITABLE });
    table(pd)[(virt >> 21) & 0x1FF] = phys as u64 | flags | HUGE;
}

pub fn init() {
    if enable_no_execute() {
        unsafe { DATA_FLAGS = NO_EXECUTE };
    }
    let pdpt = memory::alloc().unwrap();
    #[cfg(target_arch = "x86_64")]
    let pml4 = {
        let root = memory::alloc().unwrap();
        table(root)[0] = pdpt as u64 | PRESENT | WRITABLE;
        root
    };
    #[cfg(target_arch = "x86")]
    let pml4 = {
        // PAE の PDPT は CR3 書き込み時に読み込まれる。MMIO 用の PD も先に用意する。
        table(pdpt)[3] = memory::alloc().unwrap() as u64 | PRESENT;
        pdpt
    };

    map_range(pdpt, 0, memory::high_start(), PRESENT | WRITABLE); // カーネルまで
    if enable_write_combining() {
        unsafe { VRAM_FLAGS = WRITE_COMBINE };
    }
    map_framebuffer(pdpt);
    // memory.rs が貸し出す、カーネルより上のメモリも、同じ番地のまま見えるようにする
    memory::for_each_high(|start, end| map_range(pdpt, start, end, PRESENT | WRITABLE));

    unsafe {
        KERNEL_PML4 = pml4;
        KERNEL_PDPT = pdpt;
    }
    switch(pml4);
    #[cfg(target_arch = "x86_64")]
    memory::extend();
}

// ページごとに実行を禁じられるようにする（EFER の NXE）。コアごとに、アプリの表を使う前に設定する。できない CPU なら false
pub fn enable_no_execute() -> bool {
    const EFER: u32 = 0xC000_0080;
    const EXTENDED: u32 = 0x8000_0000;
    #[allow(unused_unsafe)]
    let supported = unsafe { crate::cpu::__cpuid(EXTENDED).eax > EXTENDED && crate::cpu::__cpuid(EXTENDED + 1).edx & (1 << 20) != 0 };
    if supported {
        unsafe {
            let (low, high): (u32, u32);
            core::arch::asm!("rdmsr", in("ecx") EFER, out("eax") low, out("edx") high, options(nomem, nostack));
            core::arch::asm!("wrmsr", in("ecx") EFER, in("eax") low | 1 << 11, in("edx") high, options(nomem, nostack));
        }
    }
    supported
}

// PAT（行の PWT・PCD からキャッシュの使い方を決める表）の1番を、Write-Combining にする。
// キャッシュなしだと画素を1つ書くたびに画面へ送るが、こうすると 64byte ずつまとめて送るので速い。
// コアごとに設定する。PAT のない CPU なら false
pub fn enable_write_combining() -> bool {
    const PAT: u32 = 0x277;
    const WRITE_COMBINING: u32 = 1;
    #[allow(unused_unsafe)]
    let features = unsafe { crate::cpu::__cpuid(1) }.edx;
    if features & (1 << 16) == 0 {
        return false;
    }
    unsafe {
        let (low, high): (u32, u32);
        core::arch::asm!("rdmsr", in("ecx") PAT, out("eax") low, out("edx") high, options(nomem, nostack));
        let low = (low & !0xFF00) | (WRITE_COMBINING << 8); // 1番は 8〜15bit。まだどの行も使っていない
        core::arch::asm!("wrmsr", in("ecx") PAT, in("eax") low, in("edx") high, options(nomem, nostack));
    }
    true
}

// 画面のモードを切り替えた後に、新しい VRAM を見えるようにする
pub fn map_vram() {
    map_framebuffer(unsafe { KERNEL_PDPT });
    forget();
}

// 表を書き換えた後に、CPU が覚えている前の登録を忘れさせる
pub fn forget() {
    unsafe { core::arch::asm!("mov {0}, cr3", "mov cr3, {0}", out(reg) _) };
}

// x86 の VRAM は物理番地がアプリの範囲と重なることもある。上位 1 GiB に写す。
#[cfg(target_arch = "x86")]
pub fn framebuffer(phys: usize) -> usize {
    0xC000_0000 + phys % HUGE_SIZE
}

fn map_framebuffer(pdpt: usize) {
    let flags = PRESENT | WRITABLE | unsafe { VRAM_FLAGS };
    let virt = graphics::vram();
    let phys = graphics::vram_phys();
    let offset = phys % HUGE_SIZE;
    let bytes = offset + graphics::vram_size();
    #[cfg(target_arch = "x86")]
    assert!(bytes <= 0x1000_0000);
    for i in (0..bytes).step_by(HUGE_SIZE) {
        map_huge(pdpt, virt - offset + i, phys - offset + i, flags);
    }
}

// 同じ番地のまま写せない機器のレジスタを写す場所（x86 はアプリの範囲と重なることがある。x86_64 は USER_BASE の近くより上の機器）
#[cfg(target_arch = "x86")]
const MMIO_WINDOW: usize = 0xD000_0000;
#[cfg(target_arch = "x86_64")]
const MMIO_WINDOW: usize = USER_BASE - (4 << 30); // カーネルの範囲の上の端の 4GiB

// 機器のレジスタはキャッシュしない。ドライバの初期化時にだけ割り当てる。
pub fn map_mmio(addr: usize, size: usize) -> Option<usize> {
    if addr == 0 || size == 0 {
        return None;
    }
    let pdpt = unsafe { KERNEL_PDPT };
    let flags = PRESENT | WRITABLE | NO_CACHE;
    #[cfg(target_arch = "x86_64")]
    if addr.checked_add(size - 1)? < MMIO_WINDOW {
        map_range(pdpt, addr, addr + size, flags);
        return Some(addr);
    }
    #[cfg(target_arch = "x86")]
    addr.checked_add(size - 1)?;
    static mut NEXT: usize = MMIO_WINDOW;
    let offset = addr % HUGE_SIZE;
    let base = unsafe { NEXT };
    let bytes = offset.checked_add(size)?.checked_next_multiple_of(HUGE_SIZE)?;
    let next = base.checked_add(bytes)?;
    #[cfg(target_arch = "x86_64")]
    if next > USER_BASE {
        return None;
    }
    unsafe { NEXT = next };
    for i in (0..bytes).step_by(HUGE_SIZE) {
        map_huge(pdpt, base + i, addr - offset + i, flags);
    }
    Some(base + offset)
}

// start〜end を同じ番地のまま 2MB ずつ登録する
fn map_range(pdpt: usize, start: usize, end: usize, flags: u64) {
    let mut page = start & !(HUGE_SIZE - 1);
    while page < end {
        map_huge(pdpt, page, page, flags);
        let Some(next) = page.checked_add(HUGE_SIZE) else { break };
        page = next;
    }
}

// アプリ用のアドレス空間を新しく作る
#[cfg(target_arch = "x86")]
pub fn new_address_space() -> usize {
    // 0 と 3 はカーネルと共有。1 と 2 の PD 以下だけがタスク固有。
    let root = memory::alloc().unwrap();
    let kernel = kernel_space();
    for i in [0, 3] {
        table(root)[i] = table(kernel)[i];
    }
    for i in [1, 2] {
        table(root)[i] = memory::alloc().unwrap() as u64 | PRESENT;
    }
    root
}

#[cfg(target_arch = "x86_64")]
pub fn new_address_space() -> usize {
    let pml4 = memory::alloc().unwrap();
    table(pml4)[0] = unsafe { KERNEL_PDPT } as u64 | PRESENT | WRITABLE; // USERなし = 立入禁止
    pml4
}

pub fn user_address(virt: usize) -> bool {
    virt >= USER_BASE && (virt as u64) < USER_END
}

#[cfg(target_arch = "x86")]
pub const USER_END: u64 = 0xC000_0000;
#[cfg(target_arch = "x86_64")]
pub const USER_END: u64 = 0x0000_8000_0000_0000;

// PAE では root 自身が PDPT。下位の PD と PT は共通。
fn map_page(root: usize, virt: usize, phys: usize, leaf: u64) -> Option<()> {
    if !user_address(virt) {
        return None;
    }
    let flags = PRESENT | WRITABLE | USER;
    #[cfg(target_arch = "x86")]
    let pdpt = root;
    #[cfg(target_arch = "x86_64")]
    let pdpt = try_next_table(&mut table(root)[(virt >> 39) & 0x1FF], flags)?;
    let pd = try_next_table(&mut table(pdpt)[(virt >> 30) & 0x1FF], flags)?;
    let pt = try_next_table(&mut table(pd)[(virt >> 21) & 0x1FF], flags)?;
    table(pt)[(virt >> 12) & 0x1FF] = phys as u64 | PRESENT | USER | leaf;
    Some(())
}

pub fn map_user_page(root: usize, virt: usize, phys: usize, access: Access) {
    map_page(root, virt, phys, access.flags()).unwrap();
}

pub fn try_map_user_page(root: usize, virt: usize, phys: usize) -> bool {
    map_page(root, virt, phys, Access::Data.flags()).is_some()
}

// code でなければ、実行も禁じる
pub fn map_shared_page(root: usize, virt: usize, phys: usize, code: bool) {
    let flags = if code { Access::Code } else { Access::Data }.flags();
    map_page(root, virt, phys, flags & !WRITABLE | SHARED).unwrap();
}

// アプリの番地 virt から pages ページの使い方を変える。登録されていないページは飛ばす（変えた後に、そのアプリを動かしているすべてのコアで forget を呼ぶ）
pub fn protect(root: usize, virt: usize, pages: usize, access: Access) {
    for page in 0..pages {
        if let Some(entry) = user_slot(root, virt + page * memory::PAGE_SIZE) {
            *entry = *entry & !(WRITABLE | NO_EXECUTE) | access.flags();
        }
    }
}

// アプリの番地 virt の登録を外して、登録されていたページを返す（ページを返す前に、そのアプリを動かしているすべてのコアで forget を呼ぶ）
pub fn unmap_user_page(pml4: usize, virt: usize) -> Option<usize> {
    let slot = user_slot(pml4, virt)?;
    Some((core::mem::take(slot) & ADDR_MASK) as usize)
}

pub fn is_mapped(pml4: usize, virt: usize) -> bool {
    user_entry(pml4, virt).is_some()
}

fn user_entry(pml4: usize, virt: usize) -> Option<u64> {
    user_slot(pml4, virt).map(|entry| *entry)
}

// アプリの番地 virt の PT の行（登録されていなければ None）
fn user_slot(pml4: usize, virt: usize) -> Option<&'static mut u64> {
    if !user_address(virt) {
        return None;
    }
    #[cfg(target_arch = "x86")]
    let mut entry = pml4 as u64 | PRESENT;
    #[cfg(target_arch = "x86_64")]
    let mut entry = table(pml4)[(virt >> 39) & 0x1FF];
    for shift in [30, 21] {
        if entry & PRESENT == 0 {
            return None;
        }
        entry = table((entry & ADDR_MASK) as usize)[(virt >> shift) & 0x1FF];
    }
    if entry & PRESENT == 0 {
        return None;
    }
    let slot = &mut table((entry & ADDR_MASK) as usize)[(virt >> 12) & 0x1FF];
    (*slot & PRESENT != 0).then_some(slot)
}

// 呼び出し元でアプリの番地範囲を確認済みの、小さなバッファを調べる。write なら、書けるかも調べる
pub fn user_buffer_mapped(pml4: usize, mut virt: usize, mut len: usize, write: bool) -> bool {
    while len > 0 {
        let usable = match user_entry(pml4, virt) {
            Some(entry) => !write || entry & WRITABLE != 0,
            None => crate::process::in_reservation(pml4, virt), // 予約のメモリは、さわったときにページが渡される
        };
        if !usable {
            return false;
        }
        let bytes = len.min(memory::PAGE_SIZE - virt % memory::PAGE_SIZE);
        virt += bytes;
        len -= bytes;
    }
    true
}

// pml4 のアプリの番地 virt に data を写す（別のアドレス空間に切り替えたままでも書ける）。
// ページが登録されていないか、読み取り専用の所にかかったら false
pub fn copy_to_user(pml4: usize, mut virt: usize, mut data: &[u8]) -> bool {
    while !data.is_empty() {
        let entry = match user_entry(pml4, virt) {
            Some(entry) => entry,
            None if crate::process::fill_reserved(pml4, virt) => user_entry(pml4, virt).unwrap(), // まださわっていない予約のメモリ
            None => return false,
        };
        if entry & WRITABLE == 0 {
            return false;
        }
        let page = (entry & ADDR_MASK) as usize;
        let offset = virt % memory::PAGE_SIZE;
        let len = data.len().min(memory::PAGE_SIZE - offset);
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), (page + offset) as *mut u8, len) }; // カーネルからはページの物理番地がそのまま見える
        virt += len;
        data = &data[len..];
    }
    true
}

// アドレス空間を切り替える
pub fn switch(pml4: usize) {
    unsafe { core::arch::asm!("mov cr3, {}", in(reg) pml4) };
}

// カーネルのアドレス空間を解放する
pub fn kernel_space() -> usize {
    unsafe { KERNEL_PML4 }
}

// アプリのアドレス空間と、そこに登録したページを全部解放する
pub fn free_address_space(pml4: usize) {
    #[cfg(target_arch = "x86")]
    for i in [1, 2] {
        free_table((table(pml4)[i] & ADDR_MASK) as usize, 2);
    }
    #[cfg(target_arch = "x86_64")]
    for i in 1..512 { // 0行目はカーネルと共有しているので触らない
        let entry = table(pml4)[i];
        if entry & PRESENT != 0 {
            free_table((entry & ADDR_MASK) as usize, 3);
        }
    }
    memory::free(pml4);
}

// 表と、その下にあるものを全部解放する（level: PDPT = 3, PD = 2, PT = 1）
fn free_table(addr: usize, level: u32) {
    for i in 0..512 {
        let entry = table(addr)[i];
        if entry & PRESENT != 0 {
            let next = (entry & ADDR_MASK) as usize;
            if level == 1 {
                if entry & SHARED == 0 {
                    memory::free(next); // PT の行の先は、アプリのページそのもの
                }
            } else {
                free_table(next, level - 1); // 1段下の表へ
            }
        }
    }
    memory::free(addr); // 中身を全部解放してから、表そのものを解放する
}