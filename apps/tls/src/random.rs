// 暗号に使える乱数
//   カーネルが集めたばらつき（kingy::entropy）と時刻を SHA-256 で混ぜて 32byte の種にし、
//   ChaCha20 の鍵ストリームを乱数として使う
//   rustls（の中の getrandom）は __getrandom_v03_custom を呼んで乱数をもらう
use chacha20::ChaCha20;
use chacha20::cipher::{KeyIvInit, StreamCipher};
use sha2::{Digest, Sha256};

static mut RNG: Option<ChaCha20> = None;

fn rng() -> &'static mut ChaCha20 {
    let rng = unsafe { &mut *(&raw mut RNG) };
    rng.get_or_insert_with(|| {
        let mut entropy = [0u8; 256];
        kingy::entropy(&mut entropy);
        let mut hasher = Sha256::new();
        hasher.update(entropy);
        hasher.update(kingy::time().to_le_bytes());
        hasher.update(kingy::ticks().to_le_bytes());
        let key: [u8; 32] = hasher.finalize().into();
        ChaCha20::new(&key.into(), &[0u8; 12].into())
    })
}

pub fn fill(buf: &mut [u8]) {
    buf.fill(0);
    rng().apply_keystream(buf); // 0 と鍵ストリームの XOR = 鍵ストリームそのもの
}

#[unsafe(no_mangle)]
unsafe extern "Rust" fn __getrandom_v03_custom(dest: *mut u8, len: usize) -> Result<(), getrandom::Error> {
    fill(unsafe { core::slice::from_raw_parts_mut(dest, len) });
    Ok(())
}
