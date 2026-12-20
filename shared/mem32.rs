// 32bit 版のカーネルとアプリで使う memcpy などの関数（Linux 向けのターゲットは OS のライブラリにある前提なので、自前で用意する）。
// 引数はスタックに積まれてくる（cdecl）。esi・edi は呼び出し元のものなので、退避してから使う

use core::ffi::c_void;

// n byte を写す（重なっていないこと）。書く先を 4 の倍数の番地にそろえてから、4 byte ずつ写す
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    core::arch::naked_asm!(
        "push esi", "push edi",
        "mov edi, [esp + 12]",
        "mov esi, [esp + 16]",
        "mov edx, [esp + 20]",
        "mov eax, edi",
        "cmp edx, 16",
        "jb 2f",
        "mov ecx, edi",
        "neg ecx",
        "and ecx, 3",
        "sub edx, ecx",
        "rep movsb",
        "mov ecx, edx",
        "shr ecx, 2",
        "rep movsd",
        "and edx, 3",
        "2:",
        "mov ecx, edx",
        "rep movsb",
        "pop edi", "pop esi",
        "ret",
    )
}

// n byte を写す（重なっていてもよい）。後ろへずらすときは、後ろから写す
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memmove(dest: *mut c_void, src: *const c_void, n: usize) -> *mut c_void {
    core::arch::naked_asm!(
        "mov ecx, [esp + 4]",
        "sub ecx, [esp + 8]",
        "cmp ecx, [esp + 12]",
        "jae {memcpy}", // 重なっていないか、前へずらす
        "push esi", "push edi",
        "mov edi, [esp + 12]",
        "mov esi, [esp + 16]",
        "mov edx, [esp + 20]",
        "mov eax, edi",
        "lea esi, [esi + edx - 4]",
        "lea edi, [edi + edx - 4]",
        "std",
        "mov ecx, edx",
        "shr ecx, 2",
        "rep movsd",
        "add esi, 3",
        "add edi, 3",
        "mov ecx, edx",
        "and ecx, 3",
        "rep movsb",
        "cld",
        "pop edi", "pop esi",
        "ret",
        memcpy = sym memcpy,
    )
}

// n byte を c で埋める
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(dest: *mut c_void, c: i32, n: usize) -> *mut c_void {
    core::arch::naked_asm!(
        "push edi",
        "mov edi, [esp + 8]",
        "movzx eax, byte ptr [esp + 12]",
        "mov edx, [esp + 16]",
        "imul eax, eax, 0x01010101",
        "cmp edx, 16",
        "jb 2f",
        "mov ecx, edi",
        "neg ecx",
        "and ecx, 3",
        "sub edx, ecx",
        "rep stosb",
        "mov ecx, edx",
        "shr ecx, 2",
        "rep stosd",
        "and edx, 3",
        "2:",
        "mov ecx, edx",
        "rep stosb",
        "mov eax, [esp + 8]",
        "pop edi",
        "ret",
    )
}

// n byte を比べる。同じなら 0、最初に違った byte が a の方が小さければ負、大きければ正
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    core::arch::naked_asm!(
        "push esi", "push edi",
        "mov edi, [esp + 12]",
        "mov esi, [esp + 16]",
        "mov edx, [esp + 20]",
        "mov ecx, edx",
        "shr ecx, 2",
        "repe cmpsd",
        "jne 2f",
        "mov ecx, edx",
        "and ecx, 3",
        "repe cmpsb",
        "jne 3f",
        "xor eax, eax",
        "pop edi", "pop esi",
        "ret",
        "2:", // 違う 4 byte の中から、最初に違う byte を探す
        "sub edi, 4",
        "sub esi, 4",
        "mov ecx, 4",
        "repe cmpsb",
        "3:",
        "movzx eax, byte ptr [edi - 1]",
        "movzx ecx, byte ptr [esi - 1]",
        "sub eax, ecx",
        "pop edi", "pop esi",
        "ret",
    )
}

#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    core::arch::naked_asm!("jmp {memcmp}", memcmp = sym memcmp)
}
