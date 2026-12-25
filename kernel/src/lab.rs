// 実機テスト用の USB（lab/）から1回だけ起動するときの処理。feature lab でビルドしたときだけ入る
//   起動 ID のセクタの続き（ローダーが BOOT_ID_ADDR に置く）に印があれば、決めた秒数だけ動かして再起動する
//   ログは、USB の lab/log.txt と、再起動しても消えにくいメモリの決まった場所（Linux が読む）の両方に残す
use crate::io::{inb, inw, outb, outw, inl, outl};
use crate::log::{self, Part};
use crate::remote_update::BOOT_ID_ADDR;
use crate::{disk, entropy, font, graphics, launcher, memory, paging, pci::Pci, power, qemu, system_ui, timer};

// 印: "KNGYLAB1"・秒数（u16）・自動で開くアプリの長さ（u16）・「アプリ 引数」。tools は lab/lab.py
const REQUEST: usize = BOOT_ID_ADDR + 24;
const MAGIC: &[u8; 8] = b"KNGYLAB1";
const AUTORUN_MAX: usize = 256;

// lab/grub.cfg の memmap= と同じ場所。RAM_AT から印（8）・これまでに書いた量（4）・空き（4）・ログ。
// ログは輪にして使い、いっぱいになったら古いものから消す
pub const RAM: usize = 0x600_0000;
const RAM_SIZE: usize = 0x1_0000;
const RAM_AT: usize = 0x100; // 再起動のとき、ページの先頭の数バイトを書き換えるファームウェアがある（MacBook Pro 2014）
const RAM_MAGIC: &[u8; 8] = b"KNGYLOG1";
const RAM_HEAD: usize = 16;
const RAM_LOG: usize = RAM_SIZE - RAM_AT - RAM_HEAD;

const LOG_FILE: &[u8] = b"lab/log.txt";
const FLUSH_MS: u64 = 2000;
const STUCK_S: u64 = 15; // タイマー割り込みがこれだけ止まったら、固まったとみなす
const GRACE_MS: u64 = 15_000; // 時間になってもホームの処理が再起動しないとき、割り込みから再起動するまで

static mut RESERVED: usize = 0; // 取り分けたページの数（全部そろっていなければ、メモリには残さない）
static mut LEN: usize = 0;
static mut DEADLINE: u64 = 0; // 0 = 印がない
static mut CURSOR: usize = 0;
static mut CREATED: bool = false;
static mut FLUSHED: u64 = 0;
static mut WATCHDOG: Option<Watchdog> = None;
static mut DYING: bool = false;
static mut SAVE_LINES: bool = false;
static mut NMI: Option<Nmi> = None;
static mut NMIS: u64 = 0; // 届いた NMI の数
static mut SEEN: (u64, u64) = (0, 0); // 最後にタイマーが進んだのを見たときの ticks と TSC

// 貸し出さないページなら true（memory::init が、使えるページを数えるときに聞く）
pub fn reserve(addr: usize) -> bool {
    let inside = (RAM..RAM + RAM_SIZE).contains(&addr);
    if inside {
        unsafe { RESERVED += 1 };
    }
    inside
}

fn ram() -> Option<*mut u8> {
    (unsafe { RESERVED } == RAM_SIZE / memory::PAGE_SIZE).then_some((RAM + RAM_AT) as *mut u8)
}

// log::init のすぐあとに呼ぶ
pub fn init() {
    let request = unsafe { &*(REQUEST as *const [u8; 12 + AUTORUN_MAX]) };
    if !request.starts_with(MAGIC) {
        return;
    }
    let half = |at: usize| u16::from_le_bytes([request[at], request[at + 1]]) as usize;
    unsafe { DEADLINE = timer::ticks() + half(8) as u64 * 1000 };
    if let Some(ram) = ram() {
        unsafe {
            core::ptr::copy_nonoverlapping(RAM_MAGIC.as_ptr(), ram, 8);
            ram.add(8).cast::<u64>().write_volatile(0);
        }
    }
    qemu::set_autorun(&request[12..12 + half(10).min(AUTORUN_MAX)]);
    unsafe { WATCHDOG = Watchdog::start() };
    log::text(if unsafe { (*(&raw const WATCHDOG)).is_some() } { b"lab: watchdog on" } else { b"lab: no watchdog" });
}

// ログの1行を、メモリにも残す（log::line が割り込みを止めた状態で呼ぶ）
pub fn mirror(byte: u8) {
    let Some(ram) = ram().filter(|_| unsafe { DEADLINE } != 0) else { return };
    unsafe {
        ram.add(RAM_HEAD + LEN % RAM_LOG).write_volatile(byte);
        LEN += 1;
        ram.add(8).cast::<u32>().write_volatile(LEN as u32);
        // 別のコアがリセットするときは、このコアのキャッシュを書き戻せないので、先に追い出しておく
        #[cfg(target_arch = "x86_64")]
        if byte == b'\n' {
            // 新しいほうから 512 バイトと、輪の端と、書いた量
            let recent = (1..=LEN.min(512)).step_by(64).map(|back| RAM_HEAD + (LEN - back) % RAM_LOG);
            for at in recent.chain([0, RAM_HEAD + RAM_LOG - 1]) {
                core::arch::asm!("clflush [{}]", in(reg) ram.add(at), options(nostack, preserves_flags));
            }
            core::arch::asm!("mfence", options(nostack, preserves_flags));
        }
    }
}

// 起動中は、ログを画面にも出す（再起動もできずに固まったとき、写真で分かるように）
pub fn show() {
    static mut SHOWN: u64 = 0;
    let now = timer::ticks();
    // 描くのは遅いので、続けて届くときは間引く
    if unsafe { DEADLINE } != 0 && system_ui::booting() && now >= unsafe { SHOWN } + 20 {
        unsafe { SHOWN = now };
        graphics::on_screen(launcher::draw_log);
    }
}

// 起動中は、タイマーの ms と NMI の数を画面の下に出す
fn show_counts(ticks: u64) {
    if !system_ui::booting() {
        return;
    }
    graphics::on_screen(|| {
        let y = graphics::height() - 2 * font::LINE;
        graphics::rect(16, y, 400, font::LINE, graphics::color::BLACK);
        font::draw_number(16, y, ticks, graphics::color::WHITE);
        font::draw_number(216, y, unsafe { NMIS }, graphics::color::YELLOW);
    });
}

// タイマー割り込みから、1ms ごとに呼ぶ
pub fn tick(ticks: u64) {
    let deadline = unsafe { DEADLINE };
    if deadline == 0 {
        return;
    }
    if ticks >= deadline + GRACE_MS {
        log::text(b"lab: result hang");
        restart();
    }
    unsafe { ((SENTRY + SENTRY_TICKS) as *mut u32).write_volatile(ticks as u32) };
    if ticks % 250 == 0 {
        show_counts(ticks);
    }
    if ticks % 1000 == 0 {
        if let Some(watchdog) = unsafe { (*(&raw const WATCHDOG)).as_ref() } {
            watchdog.reload();
        }
    }
}

// ホームの処理から、割り込みを止めた状態で呼ぶ
pub fn poll() {
    let (deadline, now) = (unsafe { DEADLINE }, timer::ticks());
    if deadline == 0 {
        return;
    }
    if now >= deadline {
        log::text(b"lab: result ok");
        flush();
        restart();
    }
    if now >= unsafe { FLUSHED } + FLUSH_MS {
        flush();
        unsafe { FLUSHED = timer::ticks() };
    }
}

// ドライバを初期化している間は、1 行ごとに USB に書いてから先に進む。
// 機器のせいで機械ごと止まると、電源を切るしかなく、メモリのログは消える
pub fn save_lines(on: bool) {
    unsafe { SAVE_LINES = on && DEADLINE != 0 };
    save_line();
}

pub fn save_line() {
    if !unsafe { SAVE_LINES } || disk::busy() {
        return;
    }
    unsafe { SAVE_LINES = false }; // 書いている途中のログや割り込みから、重ねて呼ばない
    let flags = crate::io::save_and_disable_interrupts();
    flush();
    if flags & (1 << 9) != 0 {
        unsafe { core::arch::asm!("sti") };
    }
    unsafe { SAVE_LINES = true };
}

// まだ書いていないログを USB に書く
fn flush() {
    if unsafe { CURSOR } == log::written() {
        return;
    }
    disk::locked(|| {
        let fs = launcher::fs()?;
        let mut chunk = [0u8; 4096];
        loop {
            let (next, len) = log::read(unsafe { CURSOR }, &mut chunk);
            if len == 0 {
                break;
            }
            if unsafe { CREATED } {
                fs.append_file(LOG_FILE, &chunk[..len])?;
            } else {
                fs.write_file(LOG_FILE, &chunk[..len])?;
                unsafe { CREATED = true };
            }
            unsafe { CURSOR = next };
        }
        disk::sync()
    });
}

// パニックや CPU の例外で止まるときに呼ぶ。印がなければ、何もせずに戻る
pub fn died(parts: &[Part]) {
    if unsafe { DEADLINE } == 0 {
        return;
    }
    if unsafe { DYING } {
        restart();
    }
    unsafe { DYING = true };
    log::line(parts);
    log::text(b"lab: result died");
    restart();
}

fn restart() -> ! {
    log::text(b"lab: restarting");
    unsafe { core::arch::asm!("wbinvd") }; // メモリに残したログを、キャッシュから書き戻す
    power::restart()
}

// チップセットの TCO タイマー（Intel ICH2〜9 シリーズ）。止まったままになると、再起動させる
struct Watchdog {
    base: u16,
    new: bool, // ICH6 から
}

impl Watchdog {
    fn start() -> Option<Watchdog> {
        let lpc = Pci::new(0, 0x1F, 0);
        if lpc.vendor() != 0x8086 || lpc.class() >> 8 != 0x0601 {
            return None;
        }
        let acpi = (lpc.read(0x40) & 0xFF80) as u16;
        if acpi == 0 {
            return None;
        }
        let rcba = lpc.read(0xF0);
        let new = rcba & 1 != 0;
        // 時間切れで再起動しない設定（NO_REBOOT）を外す
        if new {
            let gcs = paging::map_mmio((rcba & !0x3FFF) as usize + 0x3410, 4)? as *mut u32;
            unsafe {
                gcs.write_volatile(gcs.read_volatile() & !(1 << 5));
                if gcs.read_volatile() & (1 << 5) != 0 {
                    return None;
                }
            }
        } else {
            // ICH・ICH0 と、ICH6 以降で RCBA のないもの（100 シリーズから）は、しくみが違う
            if !matches!(lpc.device_id(), 0x2440 | 0x244C | 0x2450 | 0x2480 | 0x248C | 0x24C0 | 0x24CC | 0x24D0) {
                return None;
            }
            lpc.write(0xD4, lpc.read(0xD4) & !2);
            if lpc.read(0xD4) & 2 != 0 {
                return None;
            }
        }
        let watchdog = Watchdog { base: acpi + 0x60, new };
        unsafe {
            outl(acpi + 0x30, inl(acpi + 0x30) & !(1 << 13)); // 時間切れを SMI で処理させない
            // 0.6 秒の単位。2 回時間切れになると再起動する（合わせて約 36 秒）
            if new {
                outw(watchdog.base + 0x12, inw(watchdog.base + 0x12) & !0x3FF | 30);
            } else {
                outb(watchdog.base + 1, inb(watchdog.base + 1) & !0x3F | 30);
            }
            outw(watchdog.base + 4, 0x0008); // 前の時間切れの記録を消す
            outw(watchdog.base + 6, 0x0002);
            outw(watchdog.base + 6, 0x0004);
            watchdog.reload();
            outw(watchdog.base + 8, inw(watchdog.base + 8) & !0x0800); // 動かす
            if inw(watchdog.base + 8) & 0x0800 != 0 {
                return None;
            }
        }
        Some(watchdog)
    }

    fn reload(&self) {
        unsafe {
            if self.new {
                outw(self.base, 1);
            } else {
                outb(self.base, 1);
            }
        }
    }
}

// CPU の性能カウンタ（Intel の arch perfmon）が一周するたびに NMI を起こし、割り込みを止めたまま固まったときも気づけるようにする。
// ファームウェアが TCO タイマーを使えなくしている機械（MacBook Pro 2014）がある
struct Nmi {
    apic: usize,
    global: bool, // カウンタ全体の開始と記録のレジスタがある（バージョン 2 から）
}

const LVT_PERF: usize = 0x340;
const DELIVER_NMI: u32 = 4 << 8;

fn rdmsr(msr: u32) -> u64 {
    let (low, high): (u32, u32);
    unsafe { core::arch::asm!("rdmsr", in("ecx") msr, out("eax") low, out("edx") high, options(nomem, nostack)) };
    (high as u64) << 32 | low as u64
}

fn wrmsr(msr: u32, value: u64) {
    unsafe { core::arch::asm!("wrmsr", in("ecx") msr, in("eax") value as u32, in("edx") (value >> 32) as u32, options(nostack)) };
}

impl Nmi {
    fn start() -> Option<Nmi> {
        #[cfg(target_arch = "x86")]
        use core::arch::x86::__cpuid;
        #[cfg(target_arch = "x86_64")]
        use core::arch::x86_64::__cpuid;
        if __cpuid(0).eax < 0xA {
            return None;
        }
        let perf = __cpuid(0xA);
        let base = rdmsr(0x1B);
        log::line(&[Part::Text(b"lab: perf "), Part::Hex(perf.eax as u64), Part::Text(b" "), Part::Hex(perf.ebx as u64), Part::Text(b" apic "), Part::Hex(base)]);
        // カウンタがない・クロックを数えられない・ローカル APIC が無効か x2APIC
        if perf.eax & 0xFF == 0 || perf.eax >> 8 & 0xFF == 0 || perf.ebx & 1 != 0 || base & 0xC00 != 0x800 {
            return None;
        }
        let nmi = Nmi { apic: paging::map_mmio(base as usize & 0xFFFF_F000, 0x1000)?, global: perf.eax & 0xFF >= 2 };
        let spurious = nmi.apic_read(0xF0);
        if spurious & 0x100 == 0 {
            nmi.apic_write(0xF0, spurious | 0x1FF);
            nmi.apic_write(0x350, 7 << 8); // PIC の割り込みを、これまでどおり通す
        }
        wrmsr(0x186, 0);
        nmi.rearm();
        wrmsr(0x186, 1 << 22 | 1 << 20 | 3 << 16 | 0x3C); // CPU のクロックを数え、一周したら割り込む
        if nmi.global {
            wrmsr(0x38F, rdmsr(0x38F) | 1);
        }
        Some(nmi)
    }

    fn apic_read(&self, at: usize) -> u32 {
        unsafe { ((self.apic + at) as *const u32).read_volatile() }
    }

    fn apic_write(&self, at: usize, value: u32) {
        unsafe { ((self.apic + at) as *mut u32).write_volatile(value) }
    }

    fn rearm(&self) {
        wrmsr(0xC1, -(1i64 << 31) as u64); // 2^31 クロックで一周する（1 秒前後）
        if self.global {
            wrmsr(0x390, 1);
        }
        self.apic_write(LVT_PERF, DELIVER_NMI); // NMI が届くと、CPU が止めるので外す
    }
}

// 割り込みの表とタイマーの準備ができてから呼ぶ
pub fn watch() {
    if unsafe { DEADLINE } == 0 {
        return;
    }
    unsafe {
        SEEN = (timer::ticks(), entropy::rdtsc());
        NMI = Nmi::start();
    }
    log::text(if start_sentry() { b"lab: sentry on" } else { b"lab: no sentry" });
    log::text(if unsafe { (*(&raw const NMI)).is_some() } { b"lab: nmi on" } else { b"lab: no nmi" });
}

// 2 つ目のコアの見張り。機器が応答せず、1 つ目のコアが NMI も受け取れないまま止まったときに、チップセットをリセットする。
// 1MB より下のページに置いた 16bit の命令だけで動き、カーネルのメモリや表は使わない
const SENTRY: usize = 0x2_0000;
const SENTRY_TICKS: usize = 0xF00; // タイマーの ms（tick が書く）
const SENTRY_LIMIT: usize = 0xF14; // 止まったとみなすまでの、TSC の上位 32bit の差
const SENTRY_READY: usize = 0xF18;
const SENTRY_S: u64 = STUCK_S + 10; // NMI で記録できるなら、そちらに任せる

core::arch::global_asm!(
    ".pushsection .rodata",
    ".code16",
    "kingy_sentry_start:",
    "cli",
    "mov ax, cs",
    "mov ds, ax",
    "mov al, 1",
    "xchg al, byte ptr ds:[0xF18]",
    "test al, al",
    "jnz 5f", // 見張るのは 1 つのコアだけ
    "2:",
    "mov ebx, dword ptr ds:[0xF00]",
    "mov dword ptr ds:[0xF04], ebx",
    "rdtsc",
    "mov dword ptr ds:[0xF08], eax",
    "mov dword ptr ds:[0xF0C], edx",
    "3:",
    "pause",
    "mov ebx, dword ptr ds:[0xF00]",
    "cmp ebx, dword ptr ds:[0xF04]",
    "jne 2b",
    "rdtsc",
    "sub eax, dword ptr ds:[0xF08]",
    "sbb edx, dword ptr ds:[0xF0C]",
    "cmp edx, dword ptr ds:[0xF14]",
    "jb 3b",
    "mov dx, 0xCF9",
    "mov al, 2",
    "out dx, al",
    "mov al, 6",
    "out dx, al",
    "5:",
    "hlt",
    "jmp 5b",
    "kingy_sentry_end:",
    #[cfg(target_arch = "x86_64")]
    ".code64",
    #[cfg(target_arch = "x86")]
    ".code32",
    ".popsection",
);

fn start_sentry() -> bool {
    unsafe extern "C" {
        static kingy_sentry_start: u8;
        static kingy_sentry_end: u8;
    }
    #[cfg(target_arch = "x86")]
    use core::arch::x86::__cpuid;
    #[cfg(target_arch = "x86_64")]
    use core::arch::x86_64::__cpuid;
    let features = __cpuid(1).edx;
    // ローカル APIC と MSR と TSC があり、APIC が有効で x2APIC でない
    if features & 0x230 != 0x230 || rdmsr(0x1B) & 0xC00 != 0x800 {
        return false;
    }
    let Some(apic) = paging::map_mmio(rdmsr(0x1B) as usize & 0xFFFF_F000, 0x1000) else { return false };
    let command = |value: u32| unsafe { ((apic + 0x300) as *mut u32).write_volatile(value) };
    let start = &raw const kingy_sentry_start;
    unsafe {
        core::ptr::write_bytes(SENTRY as *mut u8, 0, memory::PAGE_SIZE);
        core::ptr::copy_nonoverlapping(start, SENTRY as *mut u8, &raw const kingy_sentry_end as usize - start as usize);
        ((SENTRY + SENTRY_LIMIT) as *mut u32).write_volatile((timer::tsc_hz() * SENTRY_S >> 32) as u32 + 1);
    }
    command(0xC_4500); // ほかの全部のコアに INIT
    timer::delay_us(10_000);
    for _ in 0..2 {
        command(0xC_4600 | (SENTRY >> 12) as u32); // SENTRY から始めさせる
        timer::delay_us(1000);
    }
    unsafe { ((SENTRY + SENTRY_READY) as *const u8).read_volatile() == 1 }
}

#[repr(C)]
struct NmiFrame {
    #[cfg(target_arch = "x86_64")]
    saved: [usize; 10],
    rip: usize,
    cs: usize,
    flags: usize,
    #[cfg(target_arch = "x86_64")]
    rsp: usize,
}

#[unsafe(naked)]
pub extern "C" fn nmi_entry() {
    #[cfg(target_arch = "x86")]
    irq32!(nmi_handler, 0);
    #[cfg(target_arch = "x86_64")]
    core::arch::naked_asm!(
        "push rax", "push rcx", "push rdx", "push rsi", "push rdi",
        "push r8", "push r9", "push r10", "push r11", "push rbp",
        "mov rbp, rsp",
        "mov rdi, rsp",
        "cld",
        "and rsp, -16",
        "call {handler}",
        "mov rsp, rbp",
        "pop rbp", "pop r11", "pop r10", "pop r9", "pop r8",
        "pop rdi", "pop rsi", "pop rdx", "pop rcx", "pop rax",
        "iretq",
        handler = sym nmi_handler,
    )
}

extern "C" fn nmi_handler(frame: &NmiFrame) {
    let (ticks, now) = (timer::ticks(), entropy::rdtsc());
    let (seen, since) = unsafe { SEEN };
    unsafe { NMIS += 1 };
    if unsafe { DEADLINE } != 0 {
        show_counts(ticks);
    }
    if ticks != seen {
        unsafe { SEEN = (ticks, now) };
    } else if unsafe { DEADLINE } != 0 && now - since > timer::tsc_hz() * STUCK_S {
        if !unsafe { DYING } {
            unsafe { DYING = true };
            stuck(frame);
        }
        restart();
    }
    if let Some(nmi) = unsafe { (*(&raw const NMI)).as_ref() } {
        nmi.rearm();
    }
}

// 止まっていた場所と、そこまでの呼び出し元の候補（スタックにある、カーネルの中を指す値）を残す
fn stuck(frame: &NmiFrame) {
    unsafe extern "C" {
        static __kernel_start: u8;
        static __kernel_file_end: u8;
    }
    log::line(&[Part::Text(b"lab: stuck at "), Part::Hex(frame.rip as u64), Part::Text(b" cs "), Part::Hex(frame.cs as u64), Part::Text(b" flags "), Part::Hex(frame.flags as u64)]);
    if frame.cs & 3 == 0 {
        #[cfg(target_arch = "x86_64")]
        let stack = frame.rsp as *const usize;
        #[cfg(target_arch = "x86")]
        let stack = unsafe { (&raw const frame.flags).add(1) };
        let kernel = &raw const __kernel_start as usize..&raw const __kernel_file_end as usize;
        for word in (0..256).map(|i| unsafe { stack.add(i).read_volatile() }).filter(|word| kernel.contains(word)).take(32) {
            log::line(&[Part::Text(b"lab: stack "), Part::Hex(word as u64)]);
        }
    }
    log::text(b"lab: result hang");
}
