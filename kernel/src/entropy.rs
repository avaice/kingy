// 予測できない値（乱数の種）を集める
//   割り込みやパケットが届いた瞬間の CPU のクロック数（TSC）は、下の方の桁が毎回ばらつく。それを混ぜて溜めておく
//   暗号に使える乱数にするのはアプリ側（apps/tls）。ここは材料を集めるだけ
const SIZE: usize = 32;

static mut POOL: [u64; SIZE] = [0; SIZE];
static mut NEXT: usize = 0;

pub fn rdtsc() -> u64 {
    unsafe { crate::cpu::_rdtsc() }
}

// 割り込みの中からも、外からも呼べる（混ぜている途中で割り込まれないように、一瞬だけ割り込みを止める）
pub fn add(value: u64) {
    unsafe {
        let flags = crate::io::save_and_disable_interrupts();
        let i = NEXT;
        POOL[i] = (POOL[i].rotate_left(17) ^ value).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        NEXT = (i + 1) % SIZE;
        if flags & (1 << 9) != 0 {
            core::arch::asm!("sti"); // 元々割り込みを受け付けていたなら戻す
        }
    }
}

pub fn random() -> [u8; 32] {
    let mut out = [0; 32];
    read(&mut out);
    out
}

// 外に出してよい乱数で buf を埋める。溜まっているものはハッシュにして隠す（中身が見えると、ほかのアプリの種が分かる）
pub fn read(buf: &mut [u8]) {
    use sha2::Digest;
    add(rdtsc());
    let mut pool = [0u8; SIZE * 8];
    for (chunk, value) in pool.chunks_mut(8).zip(unsafe { &*(&raw const POOL) }.iter()) {
        chunk.copy_from_slice(&value.to_le_bytes());
    }
    for (i, chunk) in buf.chunks_mut(32).enumerate() {
        let hash = sha2::Sha256::new().chain_update(pool).chain_update((i as u64).to_le_bytes()).finalize();
        chunk.copy_from_slice(&hash[..chunk.len()]);
    }
}
