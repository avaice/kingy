use crate::cores;

// セグメントの番号（GDTの何バイト目か）
pub const KERNEL_CODE: u16 = 0x08;
pub const KERNEL_DATA: u16 = 0x10;
pub const USER_DATA: u16 = 0x18;
pub const USER_CODE: u16 = 0x20;
const TSS_SELECTOR: u16 = 0x28; // コア0。後ろに 16 バイトずつ、ほかのコアの分が続く
const TSS_ROW: usize = TSS_SELECTOR as usize / 8;

// Ring3 から Ring0 に入るときに使うスタックの場所などを書いておく表
#[repr(C, packed)]
struct Tss {
    reserved0: u32,
    rsp: [u64; 3],  // rsp[0] = Ring0に入るときに使うスタック
    reserved1: u64,
    ist: [u64; 7],  // 非常用スタック
    reserved2: u64,
    reserved3: u16,
    iomap_base: u16,
}

const EMPTY_TSS: Tss = Tss {
    reserved0: 0, rsp: [0; 3], reserved1: 0, ist: [0; 7],
    reserved2: 0, reserved3: 0, iomap_base: 0,
};
static mut TSS: [Tss; cores::MAX] = [EMPTY_TSS; cores::MAX]; // コアごと

// GDT本体。すべてのコアで使う。TSSの行は16バイトなので2行ぶん使う
static mut GDT: [u64; TSS_ROW + 2 * cores::MAX] = {
    let mut table = [0; TSS_ROW + 2 * cores::MAX]; // 0x00: 空（必須）。0x28 から後ろの TSS は load() で埋める
    table[1] = 0x00AF_9A00_0000_FFFF; // 0x08: カーネルのコード（Ring0, 64bit）
    table[2] = 0x00CF_9200_0000_FFFF; // 0x10: カーネルのデータ（Ring0）
    table[3] = 0x00CF_F200_0000_FFFF; // 0x18: アプリのデータ（Ring3）
    table[4] = 0x00AF_FA00_0000_FFFF; // 0x20: アプリのコード（Ring3, 64bit）
    table
};

#[repr(C, packed)]
struct GdtPointer {
    limit: u16,
    base: usize,
}

// TSS の番号から、コアの番号を求める（TSS を読み込む前の起動したコアも 0 になる）
pub fn core_of(selector: u16) -> usize {
    selector.saturating_sub(TSS_SELECTOR) as usize / 16
}

pub fn init() {
    #[cfg(target_arch = "x86")]
    unsafe {
        GDT[1] = 0x00CF_9A00_0000_FFFF;
        GDT[4] = 0x00CF_FA00_0000_FFFF;
    }
    load(0);
}

// core 番のコアで、GDT と自分の TSS を読み込む
pub fn load(core: usize) {
    // TODO: ここのコードはマジでわからなかったので、AIが教えてくれたままです。要確認
    unsafe {
        // 32bit TSS の +4 は ESP0、+8 は SS0。末尾の I/O マップは共通。
        #[cfg(target_arch = "x86")]
        {
            TSS[core].iomap_base = size_of::<Tss>() as u16;
        }
        // TSS の場所と大きさをGDTに指定する
        let base = (&raw const TSS[core]) as u64;
        let limit = (core::mem::size_of::<Tss>() - 1) as u64;
        GDT[TSS_ROW + 2 * core] = (limit & 0xFFFF)
            | ((base & 0xFF_FFFF) << 16)
            | (0x89 << 40)                  // 有効なTSS（64bit）
            | (((limit >> 16) & 0xF) << 48)
            | (((base >> 24) & 0xFF) << 56);
        GDT[TSS_ROW + 2 * core + 1] = base >> 32;

        let pointer = GdtPointer {
            limit: (core::mem::size_of_val(&*(&raw const GDT)) - 1) as u16,
            base: (&raw const GDT) as usize,
        };
        core::arch::asm!("lgdt [{}]", in(reg) &pointer, options(readonly, nostack, preserves_flags));

        // CS（コードの番号）を新しいGDTの 0x08 に入れ直す。CSは mov で直接書けないので、
        // 「戻り先」を積んで retfq（遠くへの return）で入れ替える
        #[cfg(target_arch = "x86_64")] // x86 の CS は stage2 と共通
        core::arch::asm!(
            "push {sel}",
            "lea {tmp}, [rip + 2f]",
            "push {tmp}",
            "retfq",
            "2:",
            sel = in(reg) KERNEL_CODE as u64,
            tmp = lateout(reg) _,
        );

        // データ用の番号も新しいGDTの 0x10 に入れ直す
        core::arch::asm!(
            "mov ds, {0:x}",
            "mov es, {0:x}",
            "mov ss, {0:x}",
            in(reg) KERNEL_DATA,
        );

        // TSS を読み込む
        core::arch::asm!("ltr {0:x}", in(reg) TSS_SELECTOR + 16 * core as u16);
    }
}

// アプリの実行中に割り込みが来たとき、今のコアでカーネルが使うスタックを指定する（割り込みを止めた状態で呼ぶ）
pub fn set_kernel_stack(top: usize) {
    #[cfg(target_arch = "x86_64")]
    unsafe { TSS[cores::index()].rsp[0] = top as u64 };
    #[cfg(target_arch = "x86")]
    unsafe { TSS[cores::index()].rsp[0] = top as u64 | (KERNEL_DATA as u64) << 32 };
}
