// ほかのコアを起こして、割り込みを送る（ローカル APIC）
use super::MAX;
use crate::{acpi, cpu::{__cpuid, __cpuid_count}, entropy::rdtsc, gdt, idt, log, paging, process, timer};
use core::ptr::{copy_nonoverlapping, read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

const APIC_BASE: u32 = 0x1B;
const ID: usize = 0x20;
const PRIORITY: usize = 0x80;
const EOI: usize = 0xB0;
const SPURIOUS: usize = 0xF0;
const COMMAND: usize = 0x300;
const TARGET: usize = 0x310;
const LINT0: usize = 0x350;
const ENABLED: u32 = 0x100;

const FIXED: u32 = 0x4000;
const NMI: u32 = 0x4400;
const INIT: u32 = 0x4500;
const STARTUP: u32 = 0x4600;
const SENDING: u32 = 1 << 12;

static mut APIC: usize = 0; // レジスタを写した場所（0 = ほかのコアを使わない）
static mut IDS: [u8; MAX] = [0; MAX]; // コアごとの、ローカル APIC の番号
static COUNT: AtomicUsize = AtomicUsize::new(1);
static READY: AtomicUsize = AtomicUsize::new(0); // 最後に動き出したコア
static STOPPING: AtomicBool = AtomicBool::new(false);

// 動いているコアの数
pub fn count() -> usize {
    COUNT.load(Ordering::Relaxed)
}

fn read(reg: usize) -> u32 {
    unsafe { read_volatile((APIC + reg) as *const u32) }
}

fn write(reg: usize, value: u32) {
    unsafe { write_volatile((APIC + reg) as *mut u32, value) }
}

// 割り込みを止めた状態で呼ぶ
fn send(id: u8, command: u32) {
    let wait = || (0..1_000_000).any(|_| {
        core::hint::spin_loop();
        read(COMMAND) & SENDING == 0
    });
    wait();
    write(TARGET, (id as u32) << 24);
    write(COMMAND, command);
    wait();
}

// core 番のコアに、timer::core_entry の割り込みを送る（割り込みを止めた状態で呼ぶ）
pub fn interrupt(core: usize) {
    send(unsafe { IDS[core] }, FIXED | timer::CORE_VECTOR as u32);
}

static FORGET: [AtomicBool; MAX] = [const { AtomicBool::new(false) }; MAX];

// core 番のコアが覚えているページの登録を忘れさせて、終わるまで待つ（ロックを持って呼ぶ）
pub fn forget_pages(core: usize) {
    FORGET[core].store(true, Ordering::SeqCst);
    interrupt(core);
    while FORGET[core].load(Ordering::Acquire) {
        ::core::hint::spin_loop();
    }
}

// 頼まれていたら忘れる。割り込みと、割り込みを止めてロックを待っている間に呼ぶ
pub fn answer_forget(core: usize) {
    if FORGET[core].load(Ordering::Acquire) {
        paging::forget();
        FORGET[core].store(false, Ordering::Release);
    }
}

pub fn end_of_interrupt() {
    write(EOI, 0);
}

// ほかのコアを、割り込みを止めているものも含めて止める。もう動かさないとき（電源を切る、パニック）に呼ぶ
pub fn stop_others() {
    if count() == 1 || STOPPING.swap(true, Ordering::SeqCst) {
        return;
    }
    let me = super::index();
    for core in (0..count()).filter(|&core| core != me) {
        send(unsafe { IDS[core] }, NMI);
    }
}

#[unsafe(naked)]
pub extern "C" fn nmi_entry() {
    core::arch::naked_asm!(
        "cmp byte ptr [rip + {stopping}], 0",
        "je {error}",
        "2:", "cli", "hlt", "jmp 2b",
        stopping = sym STOPPING, error = sym crate::exception::nmi,
    )
}

// 1MB より下に写して、リアルモードから 64bit にする。使うのは、起動に使ったスタックのページ（main.rs の run に移った後は空いている）
const PAGE: usize = 0x6000;
const DATA: usize = PAGE + 0xF00;

#[repr(C)]
struct Data {
    space: u64,
    stack: u64,
    core: u64,
    entry: u64,
}

core::arch::global_asm!(
    ".pushsection .rodata",
    ".code16",
    "kingy_core_start:",
    "cli",
    "xor ax, ax",
    "mov ds, ax",
    ".byte 0x66, 0x0F, 0x01, 0x16", ".word kingy_core_gdtr - kingy_core_start + {page}", // lgdt
    "mov eax, cr0",
    "and eax, 0x9FFFFFFF", // INIT で止まったキャッシュを使う
    "or eax, 1",
    "mov cr0, eax",
    ".byte 0x66, 0xEA", ".long kingy_core_32 - kingy_core_start + {page}", ".word 0x08",
    ".code32",
    "kingy_core_32:",
    "mov ax, 0x10",
    "mov ds, ax",
    "mov es, ax",
    "mov ss, ax",
    "mov eax, dword ptr [{data}]",
    "mov cr3, eax",
    "mov eax, 0x620", // PAE と、SSE の命令
    "mov cr4, eax",
    "mov ecx, 0xC0000080",
    "rdmsr",
    "or eax, 0x100",
    "wrmsr",
    "mov eax, cr0",
    "and eax, 0xFFFFFFFB",
    "or eax, 0x80000002",
    "mov cr0, eax",
    ".byte 0xEA", ".long kingy_core_64 - kingy_core_start + {page}", ".word 0x18",
    ".code64",
    "kingy_core_64:",
    "mov rsp, qword ptr [{data} + 8]",
    "mov rdi, qword ptr [{data} + 16]",
    "mov rax, qword ptr [{data} + 24]",
    "fninit",
    "call rax",
    ".balign 8",
    "kingy_core_gdt:",
    ".quad 0, 0x00CF9A000000FFFF, 0x00CF92000000FFFF, 0x00AF9A000000FFFF",
    "kingy_core_gdtr:",
    ".word 31",
    ".long kingy_core_gdt - kingy_core_start + {page}",
    "kingy_core_end:",
    ".popsection",
    page = const PAGE,
    data = const DATA,
);

// ローカル APIC を使えるようにする。使えないか、x2APIC なら None
fn open() -> Option<()> {
    if __cpuid(1).edx & (1 << 5 | 1 << 9) != 1 << 5 | 1 << 9 {
        return None;
    }
    let (base, high): (u32, u32);
    unsafe { core::arch::asm!("rdmsr", in("ecx") APIC_BASE, out("eax") base, out("edx") high, options(nostack)) };
    if high != 0 || base & 0xC00 != 0x800 {
        return None;
    }
    unsafe { APIC = paging::map_mmio((base & 0xFFFF_F000) as usize, 4096)? };
    let spurious = read(SPURIOUS);
    if spurious & ENABLED == 0 {
        write(SPURIOUS, spurious | 0x1FF);
        write(LINT0, 7 << 8); // PIC の割り込みを、これまでどおり通す
    }
    Some(())
}

// ローカル APIC の番号のうち、同じ物理コアのスレッドを見分ける桁の数
fn thread_bits() -> u32 {
    let max = __cpuid(0).eax;
    if max >= 0xB {
        let level = __cpuid_count(0xB, 0);
        if level.ebx != 0 && level.ecx >> 8 & 0xFF == 1 {
            return (level.eax & 0x1F).min(7);
        }
    }
    let threads = if __cpuid(0x8000_0000).eax >= 0x8000_001E && __cpuid(0x8000_0001).ecx & 1 << 22 != 0 {
        (__cpuid(0x8000_001E).ebx >> 8 & 0xFF) + 1 // AMD
    } else if __cpuid(0x8000_0000).eax >= 0x8000_0001 && __cpuid(0x8000_0001).ecx & 1 << 1 != 0 {
        1 // スレッドのない AMD
    } else if max >= 4 && __cpuid(1).edx & 1 << 28 != 0 {
        let cores = (__cpuid_count(4, 0).eax >> 26) + 1;
        (__cpuid(1).ebx >> 16 & 0xFF) / cores
    } else {
        1
    };
    threads.clamp(1, 128).next_power_of_two().trailing_zeros()
}

// ほかの物理コアを起こす。ドライバとフォントを読み終わってから、割り込みを受け付けている状態で呼ぶ
pub fn start() {
    if open().is_none() {
        return;
    }
    let bits = thread_bits();
    unsafe { IDS[0] = (read(ID) >> 24) as u8 };
    acpi::processors(|id| {
        let core = count();
        let known = (0..core).any(|core| unsafe { IDS[core] } >> bits == id >> bits);
        if core < MAX && !known && wake(core, id) {
            unsafe { IDS[core] = id };
            COUNT.store(core + 1, Ordering::Relaxed);
        }
    });
    log::line(&[log::Part::Text(b"cores: "), log::Part::Number(count() as u64)]);
}

fn wake(core: usize, id: u8) -> bool {
    unsafe extern "C" {
        static kingy_core_start: u8;
        static kingy_core_end: u8;
    }
    let Some(stack) = process::prepare_core(core) else { return false };
    let start = &raw const kingy_core_start;
    unsafe {
        copy_nonoverlapping(start, PAGE as *mut u8, &raw const kingy_core_end as usize - start as usize);
        write_volatile(DATA as *mut Data, Data { space: paging::kernel_space() as u64, stack: stack as u64, core: core as u64, entry: run as *const () as u64 });
    }
    READY.store(0, Ordering::Relaxed); // 時計が合わずに止めたコアが、同じ番号を書いていることがある
    let command = |command| crate::lock::with(|| send(id, command));
    command(INIT);
    timer::delay_us(10_000);
    for _ in 0..2 {
        command(STARTUP | (PAGE >> 12) as u32);
        timer::delay_us(200);
    }
    let ready = (0..1000).any(|_| {
        timer::delay_us(100);
        READY.load(Ordering::Acquire) == core
    });
    if !ready || !same_clock() {
        command(INIT); // SIPI を待つ状態に戻す
        return false;
    }
    true
}

// 新しいコアの TSC を、自分の TSC で挟んで比べる。アプリはコアを移るので、時刻が戻ってはいけない
const ROUNDS: u64 = 1000;
static ASKED: AtomicU64 = AtomicU64::new(0); // 何回目を聞いているか
static ANSWER: AtomicU64 = AtomicU64::new(0);

fn same_clock() -> bool {
    let mut same = true;
    for round in 1..=ROUNDS {
        ANSWER.store(0, Ordering::SeqCst);
        let before = clock();
        ASKED.store(round, Ordering::SeqCst);
        let answer = loop {
            match ANSWER.load(Ordering::SeqCst) {
                0 => core::hint::spin_loop(),
                answer => break answer,
            }
        };
        same &= (before..=clock()).contains(&answer);
    }
    ASKED.store(0, Ordering::SeqCst);
    same
}

fn answer_clock() {
    for round in 1..=ROUNDS {
        while ASKED.load(Ordering::SeqCst) != round {
            core::hint::spin_loop();
        }
        ANSWER.store(clock(), Ordering::SeqCst);
    }
}

// 前後の命令と入れ替わらないように読む
fn clock() -> u64 {
    unsafe {
        core::arch::asm!("lfence", options(nostack, preserves_flags));
        let now = rdtsc();
        core::arch::asm!("lfence", options(nostack, preserves_flags));
        now
    }
}

// 新しいコアが、割り込みを止めた状態で最初に来る場所
extern "C" fn run(core: usize) -> ! {
    gdt::load(core);
    idt::load();
    paging::enable_write_combining();
    paging::enable_no_execute();
    write(PRIORITY, 0);
    write(SPURIOUS, 0x1FF);
    READY.store(core, Ordering::Release);
    answer_clock();
    // 時計が合わなければ、起こしたコアがここで止める
    while count() <= core {
        ::core::hint::spin_loop();
    }
    process::run_core()
}
