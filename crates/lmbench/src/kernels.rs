// 積和（重み × 入力の和）の計り比べ。整数のものは、どれも同じ値を返す。
#![allow(dead_code)]

pub fn i8_i8(w: &[i8], x: &[i8]) -> i32 {
    let mut sum = 0i32;
    for (&w, &x) in w.iter().zip(x) {
        sum = sum.wrapping_add(w as i32 * x as i32);
    }
    sum
}

pub fn i8_i16(w: &[i8], x: &[i16]) -> i32 {
    let mut sum = 0i32;
    for (&w, &x) in w.iter().zip(x) {
        sum = sum.wrapping_add(w as i32 * x as i32);
    }
    sum
}

pub fn i16_i16(w: &[i16], x: &[i16]) -> i32 {
    let mut sum = 0i32;
    for (&w, &x) in w.iter().zip(x) {
        sum = sum.wrapping_add(w as i32 * x as i32);
    }
    sum
}

// 4 つの和に分けて足す（命令どうしの待ちを減らす）。
pub fn i8_i8_4(w: &[i8], x: &[i8]) -> i32 {
    let mut sums = [0i32; 4];
    for (w, x) in w.chunks_exact(4).zip(x.chunks_exact(4)) {
        for lane in 0..4 {
            sums[lane] = sums[lane].wrapping_add(w[lane] as i32 * x[lane] as i32);
        }
    }
    sums.iter().fold(0i32, |sum, &lane| sum.wrapping_add(lane))
}

// MMX。
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub fn mmx_i8_i16(w: &[i8], x: &[i16]) -> i32 {
    let len = w.len().min(x.len()) & !7;
    if len == 0 {
        return i8_i16(w, x);
    }
    let result: u32;
    unsafe {
        core::arch::asm!(
            "pxor mm0, mm0",
            "pxor mm7, mm7",
            "2:",
            "movq mm1, [{w} + {i}]",
            "movq mm2, mm7",
            "pcmpgtb mm2, mm1",
            "movq mm3, mm1",
            "punpcklbw mm1, mm2",
            "punpckhbw mm3, mm2",
            "pmaddwd mm1, [{x} + {i}*2]",
            "pmaddwd mm3, [{x} + {i}*2 + 8]",
            "paddd mm0, mm1",
            "paddd mm0, mm3",
            "add {i}, 8",
            "cmp {i}, {n}",
            "jb 2b",
            "movq mm1, mm0",
            "psrlq mm1, 32",
            "paddd mm0, mm1",
            "movd {r:e}, mm0",
            "emms",
            w = in(reg) w.as_ptr(),
            x = in(reg) x.as_ptr(),
            n = in(reg) len,
            i = inout(reg) 0usize => _,
            r = out(reg) result,
            out("mm0") _, out("mm1") _, out("mm2") _, out("mm3") _,
            out("mm4") _, out("mm5") _, out("mm6") _, out("mm7") _,
            options(nostack, readonly),
        );
    }
    (result as i32).wrapping_add(i8_i16(&w[len..], &x[len..]))
}

// MMX、重みも 16 ビット。
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub fn mmx_i16_i16(w: &[i16], x: &[i16]) -> i32 {
    let len = w.len().min(x.len()) & !7;
    if len == 0 {
        return i16_i16(w, x);
    }
    let result: u32;
    unsafe {
        core::arch::asm!(
            "pxor mm0, mm0",
            "pxor mm4, mm4",
            "2:",
            "movq mm1, [{w} + {i}*2]",
            "movq mm3, [{w} + {i}*2 + 8]",
            "pmaddwd mm1, [{x} + {i}*2]",
            "pmaddwd mm3, [{x} + {i}*2 + 8]",
            "paddd mm0, mm1",
            "paddd mm4, mm3",
            "add {i}, 8",
            "cmp {i}, {n}",
            "jb 2b",
            "paddd mm0, mm4",
            "movq mm1, mm0",
            "psrlq mm1, 32",
            "paddd mm0, mm1",
            "movd {r:e}, mm0",
            "emms",
            w = in(reg) w.as_ptr(),
            x = in(reg) x.as_ptr(),
            n = in(reg) len,
            i = inout(reg) 0usize => _,
            r = out(reg) result,
            out("mm0") _, out("mm1") _, out("mm2") _, out("mm3") _,
            out("mm4") _, out("mm5") _, out("mm6") _, out("mm7") _,
            options(nostack, readonly),
        );
    }
    (result as i32).wrapping_add(i16_i16(&w[len..], &x[len..]))
}

// SSE の小数。長さは 8 の倍数。
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub fn sse_f32(w: &[f32], x: &[f32]) -> f32 {
    #[cfg(target_arch = "x86")]
    use core::arch::x86::*;
    #[cfg(target_arch = "x86_64")]
    use core::arch::x86_64::*;
    let len = w.len().min(x.len()) & !7;
    unsafe {
        let (mut a, mut b) = (_mm_setzero_ps(), _mm_setzero_ps());
        let mut i = 0;
        while i < len {
            a = _mm_add_ps(a, _mm_mul_ps(_mm_loadu_ps(w.as_ptr().add(i)), _mm_loadu_ps(x.as_ptr().add(i))));
            b = _mm_add_ps(b, _mm_mul_ps(_mm_loadu_ps(w.as_ptr().add(i + 4)), _mm_loadu_ps(x.as_ptr().add(i + 4))));
            i += 8;
        }
        let mut out = [0f32; 4];
        _mm_storeu_ps(out.as_mut_ptr(), _mm_add_ps(a, b));
        out[0] + out[1] + out[2] + out[3]
    }
}

// SSE2。
#[cfg(target_arch = "x86_64")]
pub fn sse2_i8_i16(w: &[i8], x: &[i16]) -> i32 {
    use core::arch::x86_64::*;
    let len = w.len().min(x.len()) & !15;
    unsafe {
        let zero = _mm_setzero_si128();
        let mut sum = zero;
        let mut i = 0;
        while i < len {
            let bytes = _mm_loadu_si128(w.as_ptr().add(i).cast());
            let sign = _mm_cmpgt_epi8(zero, bytes);
            let low = _mm_madd_epi16(_mm_unpacklo_epi8(bytes, sign), _mm_loadu_si128(x.as_ptr().add(i).cast()));
            let high = _mm_madd_epi16(_mm_unpackhi_epi8(bytes, sign), _mm_loadu_si128(x.as_ptr().add(i + 8).cast()));
            sum = _mm_add_epi32(sum, _mm_add_epi32(low, high));
            i += 16;
        }
        let mut out = [0i32; 4];
        _mm_storeu_si128(out.as_mut_ptr().cast(), sum);
        out.iter().fold(i8_i16(&w[len..], &x[len..]), |sum, &lane| sum.wrapping_add(lane))
    }
}

// SSE2、重みも 16 ビット。
#[cfg(target_arch = "x86_64")]
pub fn sse2_i16_i16(w: &[i16], x: &[i16]) -> i32 {
    use core::arch::x86_64::*;
    let len = w.len().min(x.len()) & !15;
    unsafe {
        let (mut a, mut b) = (_mm_setzero_si128(), _mm_setzero_si128());
        let mut i = 0;
        while i < len {
            a = _mm_add_epi32(a, _mm_madd_epi16(_mm_loadu_si128(w.as_ptr().add(i).cast()), _mm_loadu_si128(x.as_ptr().add(i).cast())));
            b = _mm_add_epi32(b, _mm_madd_epi16(_mm_loadu_si128(w.as_ptr().add(i + 8).cast()), _mm_loadu_si128(x.as_ptr().add(i + 8).cast())));
            i += 16;
        }
        let mut out = [0i32; 4];
        _mm_storeu_si128(out.as_mut_ptr().cast(), _mm_add_epi32(a, b));
        out.iter().fold(i16_i16(&w[len..], &x[len..]), |sum, &lane| sum.wrapping_add(lane))
    }
}
