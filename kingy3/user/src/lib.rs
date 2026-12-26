//! ユーザープログラムの土台: カーネルの呼び出しと、サービスとのやりとり
#![no_std]

pub use abi::{ENDPOINT, PAGE, REGION, USER_END, USER_START, boot, op, right, status};
use core::arch::global_asm;

pub mod heap;

global_asm!(
    ".globl start", "start:", "pushl %ebx", "call main", "ud2",
    ".globl kernel_enter", "kernel_enter:",
    "pushl %ebx", "pushl %esi", "pushl %edi", "pushl %ebp",
    "movl 20(%esp), %ecx", "pushl %ecx",
    "movl (%ecx), %eax", "movl 4(%ecx), %ebx", "movl 8(%ecx), %esi", "movl 12(%ecx), %edi", "movl 16(%ecx), %ebp",
    "movl $1f, %edx", "movl %esp, %ecx", "sysenter",
    "1: popl %ecx",
    "movl %eax, (%ecx)", "movl %ebx, 4(%ecx)", "movl %esi, 8(%ecx)", "movl %edi, 12(%ecx)", "movl %ebp, 16(%ecx)",
    "popl %ebp", "popl %edi", "popl %esi", "popl %ebx", "ret",
    options(att_syntax)
);

unsafe extern "C" {
    fn kernel_enter(registers: *mut [u32; 5]);
}

pub type Handle = u32;

pub fn enter(operation: u32, handle: Handle, extra: Handle, words: [u32; 4]) -> [u32; 5] {
    let mut r = [operation | handle << 8 | extra << 16, words[0], words[1], words[2], words[3]];
    unsafe { kernel_enter(&mut r) };
    r
}

fn simple(operation: u32, handle: Handle, words: [u32; 4]) -> Result<Handle, u32> {
    let r = enter(operation, handle, 0, words);
    if r[0] & 0xFFFF == status::OK { Ok(r[0] >> 16) } else { Err(r[0] & 0xFFFF) }
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Message {
    pub words: [u32; 3],
    /// 一緒に渡す、または受け取ったハンドル。0 はなし
    pub handle: Handle,
    pub badge: u32,
}

pub enum Event {
    Message(Message),
    Notice(u32),
}

pub fn call(endpoint: Handle, words: [u32; 3], lend: Handle) -> Result<Message, u32> {
    let r = enter(op::CALL, endpoint, lend, [words[0], words[1], words[2], 0]);
    match r[0] & 0xFFFF {
        status::OK => Ok(Message { words: [r[1], r[2], r[3]], handle: r[0] >> 16, badge: 0 }),
        e => Err(e),
    }
}

pub fn reply_recv(endpoint: Handle, reply: [u32; 3], lend: Handle) -> Result<Event, u32> {
    let r = enter(op::REPLY_RECV, endpoint, lend, [reply[0], reply[1], reply[2], 0]);
    match r[0] & 0xFFFF {
        status::OK => Ok(Event::Message(Message { words: [r[1], r[2], r[3]], handle: r[0] >> 16, badge: r[4] })),
        status::NOTIFIED => Ok(Event::Notice(r[4])),
        e => Err(e),
    }
}

pub fn recv(endpoint: Handle) -> Result<Event, u32> {
    reply_recv(endpoint, [0; 3], 0)
}

pub fn notify(handle: Handle, bits: u32) -> Result<(), u32> {
    simple(op::NOTIFY, handle, [bits, 0, 0, 0]).map(|_| ())
}

/// x、y の意味は種類による（エンドポイントならバッジ、ほかは先頭からの位置と個数）
pub fn derive(handle: Handle, rights: u32, x: u32, y: u32) -> Result<Handle, u32> {
    simple(op::DERIVE, handle, [rights, x, y, 0])
}

pub fn revoke(handle: Handle) -> Result<(), u32> {
    simple(op::REVOKE, handle, [0; 4]).map(|_| ())
}

pub fn close(handle: Handle) -> Result<(), u32> {
    simple(op::CLOSE, handle, [0; 4]).map(|_| ())
}

pub fn attach(handle: Handle, x: u32, y: u32) -> Result<(), u32> {
    simple(op::ATTACH, handle, [x, y, 0, 0]).map(|_| ())
}

pub fn create(memory: Handle, kind: u32, pages: u32) -> Result<Handle, u32> {
    simple(op::CREATE, memory, [kind, pages, 0, 0])
}

/// 子はハンドル 1 から順に lend を受け取る。終わると on_exit に bits（異常終了なら 16 ビット上）を通知する
pub fn spawn(programs: Handle, program: u32, arg: u32, lend: [Handle; 4], on_exit: Handle, bits: u32) -> Result<Handle, u32> {
    let lend = u32::from_le_bytes(lend.map(|h| h as u8));
    let r = enter(op::SPAWN, programs, on_exit, [lend, bits, arg, program]);
    if r[0] & 0xFFFF == status::OK { Ok(r[0] >> 16) } else { Err(r[0] & 0xFFFF) }
}

pub fn exit(code: u32) -> ! {
    enter(op::EXIT, 0, 0, [code, 0, 0, 0]);
    unreachable!()
}

/// 埋め込んだプログラムの番号（kernel/build.rs の順）
pub mod program {
    pub const UART: u32 = 1;
    pub const FILES: u32 = 2;
    pub const APP: u32 = 3;
    pub const ATTACK: u32 = 4;
    pub const BENCH: u32 = 5;
    pub const SCREEN: u32 = 6;
    pub const RUNTIME: u32 = 7;
}

/// 記録。1 回の呼び出しで 11 文字まで送る
pub struct Log(pub Handle);

impl core::fmt::Write for Log {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for part in s.as_bytes().chunks(11) {
            let mut bytes = [0; 12];
            bytes[0] = part.len() as u8;
            bytes[1..=part.len()].copy_from_slice(part);
            let word = |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
            call(self.0, [word(0), word(4), word(8)], 0).map_err(|_| core::fmt::Error)?;
        }
        Ok(())
    }
}

#[macro_export]
macro_rules! say {
    ($log:expr, $($t:tt)*) => {{ use core::fmt::Write; let _ = writeln!($crate::Log($log), $($t)*); }};
}

/// 画面のサービスとの決まり。呼び出しは words[0] = 操作
pub mod screen {
    /// 返事は [幅, 高さ] と、描く先の共有メモリ（1 画素 4 バイト）
    pub const SURFACE: u32 = 0;
    /// 描いたものを画面に出す
    pub const PRESENT: u32 = 1;
}

pub fn outl(port: u16, value: u32) {
    unsafe { core::arch::asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack)) }
}

pub fn inl(port: u16) -> u32 {
    let value;
    unsafe { core::arch::asm!("in eax, dx", in("dx") port, out("eax") value, options(nomem, nostack)) }
    value
}

pub fn outw(port: u16, value: u16) {
    unsafe { core::arch::asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack)) }
}

/// ファイルサービスとの決まり
///
/// フォルダのハンドルのバッジ = フォルダの番号 | 権利 << 8。名前は 8 文字まで
pub mod files {
    pub const READ: u32 = 1 << 8;
    pub const WRITE: u32 = 2 << 8;
    /// words = [操作, 名前]。返事は [0 = 成功, 長さ] と、中身の共有メモリ
    pub const OPEN: u32 = 0;
    pub const OPEN_WRITE: u32 = 1;

    pub fn name(name: &str) -> [u32; 2] {
        let mut bytes = [0; 8];
        bytes[..name.len()].copy_from_slice(name.as_bytes());
        [u32::from_le_bytes(bytes[..4].try_into().unwrap()), u32::from_le_bytes(bytes[4..].try_into().unwrap())]
    }
}

pub fn outb(port: u16, value: u8) {
    unsafe { core::arch::asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack)) }
}

pub fn inb(port: u16) -> u8 {
    let value;
    unsafe { core::arch::asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack)) }
    value
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    exit(101)
}

// 配布されている alloc は、巻き戻しのあるビルドのもの。panic = "abort" なので呼ばれない
#[unsafe(no_mangle)]
extern "C" fn _Unwind_Resume() -> ! {
    exit(101)
}

#[unsafe(no_mangle)]
extern "C" fn rust_eh_personality() {}
