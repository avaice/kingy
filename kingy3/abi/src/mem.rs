//! コンパイラが呼ぶメモリの関数（リンクするライブラリがない）
use core::arch::asm;
use core::ffi::c_void;

#[unsafe(no_mangle)]
unsafe extern "C" fn memcpy(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void {
    unsafe {
        asm!(
            "xchg esi, eax", "rep movsd", "mov ecx, edx", "rep movsb", "mov esi, eax",
            inout("eax") from => _, in("edx") n & 3,
            inout("ecx") n / 4 => _, inout("edi") to => _, options(nostack, preserves_flags)
        );
    }
    to
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memmove(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void {
    if (to as usize).wrapping_sub(from as usize) >= n {
        return unsafe { memcpy(to, from, n) };
    }
    for i in (0..n).rev() {
        unsafe { to.cast::<u8>().add(i).write_volatile(from.cast::<u8>().add(i).read()) };
    }
    to
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memset(to: *mut c_void, value: i32, n: usize) -> *mut c_void {
    let word = value as u8 as u32 * 0x0101_0101;
    unsafe {
        asm!(
            "rep stosd", "mov ecx, edx", "rep stosb", in("edx") n & 3, in("eax") word,
            inout("ecx") n / 4 => _, inout("edi") to => _, options(nostack, preserves_flags)
        );
    }
    to
}

#[unsafe(no_mangle)]
unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    for i in 0..n {
        let (x, y) = unsafe { (a.cast::<u8>().add(i).read_volatile(), b.cast::<u8>().add(i).read_volatile()) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    unsafe { memcmp(a, b, n) }
}
