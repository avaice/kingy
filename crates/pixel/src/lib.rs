#![cfg_attr(not(test), no_std)]
// 画素は 0x00RRGGBB

const RB: u32 = 0xFF_00FF;
const G: u32 = 0xFF00;

// a と b を t（0〜256）の割合で混ぜる
#[inline]
pub fn mix(a: u32, b: u32, t: u32) -> u32 {
    let u = 256 - t;
    let rb = ((a & RB) * u + (b & RB) * t) >> 8 & RB;
    let g = ((a & G) * u + (b & G) * t) >> 8 & G;
    rb | g
}

// 2画素を1つの u64 にまとめて計算する
const RB2: u64 = 0x00FF_00FF_00FF_00FF;

fn pack(pair: &[u32; 2]) -> u64 {
    pair[0] as u64 | (pair[1] as u64) << 32
}

fn unpack(pair: u64) -> [u32; 2] {
    [pair as u32 & 0xFF_FFFF, (pair >> 32) as u32 & 0xFF_FFFF]
}

fn mix_pair(a: u64, b: u64, t: u32) -> u64 {
    let (t, u) = (t as u64, 256 - t as u64);
    let rb = ((a & RB2) * u + (b & RB2) * t) >> 8 & RB2;
    let g = ((a >> 8 & RB2) * u + (b >> 8 & RB2) * t) & !RB2;
    rb | g
}

pub fn mix_row(out: &mut [u32], a: &[u32], b: &[u32], t: u32) {
    let ((out, last), (a, last_a), (b, last_b)) = (out.as_chunks_mut::<2>(), a.as_chunks::<2>(), b.as_chunks::<2>());
    for ((out, a), b) in out.iter_mut().zip(a).zip(b) {
        *out = unpack(mix_pair(pack(a), pack(b), t));
    }
    for ((out, a), b) in last.iter_mut().zip(last_a).zip(last_b) {
        *out = mix(*a, *b, t);
    }
}

// b を横に伸び縮みさせて、a に混ぜる。step は、出力の1画素あたりに b を進む量（16bit 固定小数）
pub fn mix_scaled_row(out: &mut [u32], a: &[u32], b: &[u32], step: usize, t: u32) {
    let ((out, last), (a, last_a)) = (out.as_chunks_mut::<2>(), a.as_chunks::<2>());
    let mut at = 0;
    for (out, a) in out.iter_mut().zip(a) {
        *out = unpack(mix_pair(pack(a), pack(&[b[at >> 16], b[(at + step) >> 16]]), t));
        at += 2 * step;
    }
    for (out, a) in last.iter_mut().zip(last_a) {
        *out = mix(*a, b[at >> 16], t);
    }
}

// dst に src を不透明度 alpha（0〜255）で重ねる
pub fn blend_row(dst: &mut [u32], src: &[u32], alpha: u32) {
    let (alpha, rest) = (alpha as u64, 255 - alpha as u64);
    // 0〜255*255 では (v + 1 + v / 256) / 256 が v / 255 と等しい
    let divided = |v: u64| v + 0x0001_0001_0001_0001 + (v >> 8 & RB2);
    let blend = |dst: u64, src: u64| {
        let rb = divided((src & RB2) * alpha + (dst & RB2) * rest) >> 8 & RB2;
        let g = divided((src >> 8 & RB2) * alpha + (dst >> 8 & RB2) * rest) & !RB2;
        unpack(rb | g)
    };
    let ((dst, last), (src, last_src)) = (dst.as_chunks_mut::<2>(), src.as_chunks::<2>());
    for (dst, src) in dst.iter_mut().zip(src) {
        *dst = blend(pack(dst), pack(src));
    }
    for (dst, src) in last.iter_mut().zip(last_src) {
        *dst = blend(*dst as u64, *src as u64)[0];
    }
}

const MAX_RADIUS: usize = 14;
const HISTORY: usize = 16; // MAX_RADIUS + 1 より大きい2の累乗
const LANES: usize = 16; // 縦の処理で一度に進める列の数

// pixels（1行 stride 画素）の左上の w × h をぼかす。縦横半分に縮めてぼかし、元の大きさに戻す。
// 作業用のメモリは使わず、縮めた絵も同じ場所に置く。smooth なら、戻すときに隣の画素と補間する
pub fn blur(pixels: &mut [u32], stride: usize, w: usize, h: usize, radius: usize, smooth: bool) {
    if w == 0 || h == 0 {
        return;
    }
    let (half_w, half_h) = (w.div_ceil(2), h.div_ceil(2));
    let radius = (radius / 2).min(MAX_RADIUS);
    for y in 0..half_h {
        shrink_row(pixels, stride, w, h, y);
        spread::<1>(&mut pixels[y * stride..], half_w, 1, radius);
    }
    columns(pixels, half_w, |pixels| spread::<LANES>(pixels, half_h, stride, radius), |pixels| spread::<1>(pixels, half_h, stride, radius));
    for y in 0..half_h {
        enlarge::<1>(&mut pixels[y * stride..], w, 1, smooth);
    }
    columns(pixels, w, |pixels| enlarge::<LANES>(pixels, h, stride, smooth), |pixels| enlarge::<1>(pixels, h, stride, smooth));
}

fn columns(pixels: &mut [u32], w: usize, many: impl Fn(&mut [u32]), one: impl Fn(&mut [u32])) {
    let whole = w - w % LANES;
    for x in (0..whole).step_by(LANES) {
        many(&mut pixels[x..]);
    }
    for x in whole..w {
        one(&mut pixels[x..]);
    }
}

// 2 × 2 画素の平均を、縮めた絵の y 行目にする
fn shrink_row(pixels: &mut [u32], stride: usize, w: usize, h: usize, y: usize) {
    let (top, bottom, out) = (2 * y * stride, (2 * y + 1).min(h - 1) * stride, y * stride);
    for x in 0..w.div_ceil(2) {
        let (left, right) = (2 * x, (2 * x + 1).min(w - 1));
        let four = [pixels[top + left], pixels[top + right], pixels[bottom + left], pixels[bottom + right]];
        let rb: u32 = four.iter().map(|v| v & RB).sum();
        let g: u32 = four.iter().map(|v| v & G).sum();
        pixels[out + x] = (rb + 0x2_0002) >> 2 & RB | (g + 0x200) >> 2 & G;
    }
}

fn lanes<const N: usize>(pixels: &mut [u32], at: usize) -> &mut [u32; N] {
    (&mut pixels[at..at + N]).try_into().unwrap()
}

// N 列を並べて、stride おきの len 画素を、前後 radius 画素との平均にする。端では、ある画素だけで平均する
fn spread<const N: usize>(pixels: &mut [u32], len: usize, stride: usize, radius: usize) {
    let mut history = [[0u32; N]; HISTORY]; // 平均で上書きした画素の、元の値
    let (mut rb, mut g) = ([0u32; N], [0u32; N]);
    let mut count = 0;
    let mut inverse = 0;
    for i in 0..len + radius {
        let before = count;
        if i < len {
            let row = lanes::<N>(pixels, i * stride);
            for k in 0..N {
                rb[k] += row[k] & RB;
                g[k] += row[k] >> 8 & 0xFF;
            }
            count += 1;
        }
        let Some(at) = i.checked_sub(radius) else { continue };
        if at > radius {
            let old = &history[(at - radius - 1) % HISTORY];
            for k in 0..N {
                rb[k] -= old[k] & RB;
                g[k] -= old[k] >> 8 & 0xFF;
            }
            count -= 1;
        }
        if count != before || inverse == 0 {
            inverse = (1u32 << 20).div_ceil(count);
        }
        let row = lanes::<N>(pixels, at * stride);
        history[at % HISTORY] = *row;
        let average = |sum: u32| (sum + count / 2) * inverse >> 20;
        for k in 0..N {
            row[k] = average(rb[k] >> 16) << 16 | average(g[k]) << 8 | average(rb[k] & 0xFFFF);
        }
    }
}

// N 列を並べて、stride おきの、縮めた画素を len 画素に戻す。読む前の画素を上書きしないよう、後ろから進む
fn enlarge<const N: usize>(pixels: &mut [u32], len: usize, stride: usize, smooth: bool) {
    // 近いほうを3、遠いほうを1の重みで混ぜる
    let near = |a: u32, b: u32| ((a & RB) * 3 + (b & RB) + 0x2_0002) >> 2 & RB | ((a & G) * 3 + (b & G) + 0x200) >> 2 & G;
    let half = len.div_ceil(2);
    let mut next = *lanes::<N>(pixels, (half - 1) * stride);
    for i in (0..half).rev() {
        let current = *lanes::<N>(pixels, i * stride);
        let previous = *lanes::<N>(pixels, i.saturating_sub(1) * stride);
        if 2 * i + 1 < len {
            let row = lanes::<N>(pixels, (2 * i + 1) * stride);
            for k in 0..N {
                row[k] = if smooth { near(current[k], next[k]) } else { current[k] };
            }
        }
        let row = lanes::<N>(pixels, 2 * i * stride);
        for k in 0..N {
            row[k] = if smooth { near(current[k], previous[k]) } else { current[k] };
        }
        next = current;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STRIDE: usize = 90;

    fn channels(v: u32) -> [i32; 3] {
        [0, 8, 16].map(|shift| (v >> shift & 0xFF) as i32)
    }

    // 定義どおりに、画素ごとに計算したぼかし
    fn reference(source: &[u32], w: usize, h: usize, radius: usize, smooth: bool) -> Vec<[i32; 3]> {
        let (hw, hh, r) = (w.div_ceil(2), h.div_ceil(2), (radius / 2).min(MAX_RADIUS));
        let at = |x: usize, y: usize| channels(source[y.min(h - 1) * STRIDE + x.min(w - 1)]);
        let average = |list: Vec<[i32; 3]>| {
            let n = list.len() as i32;
            [0, 1, 2].map(|c| (list.iter().map(|v| v[c]).sum::<i32>() + n / 2) / n)
        };
        let half = |f: &dyn Fn(usize, usize) -> [i32; 3]| -> Vec<[i32; 3]> { (0..hw * hh).map(|i| f(i % hw, i / hw)).collect() };
        let small = half(&|x, y| average(vec![at(2 * x, 2 * y), at(2 * x + 1, 2 * y), at(2 * x, 2 * y + 1), at(2 * x + 1, 2 * y + 1)]));
        let across = half(&|x, y| average((x.saturating_sub(r)..=(x + r).min(hw - 1)).map(|i| small[y * hw + i]).collect()));
        let blurred = half(&|x, y| average((y.saturating_sub(r)..=(y + r).min(hh - 1)).map(|j| across[j * hw + x]).collect()));
        let neighbor = |v: usize, n: usize| if v % 2 == 0 { (v / 2).saturating_sub(1) } else { (v / 2 + 1).min(n - 1) };
        let near = |a: [i32; 3], b: [i32; 3]| [0, 1, 2].map(|c| if smooth { (3 * a[c] + b[c] + 2) / 4 } else { a[c] });
        (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                let row = |j: usize| near(blurred[j * hw + x / 2], blurred[j * hw + neighbor(x, hw)]);
                near(row(y / 2), row(neighbor(y, hh)))
            })
            .collect()
    }

    #[test]
    fn blur_matches_reference_and_leaves_the_outside() {
        let mut seed = 1u32;
        let source: Vec<u32> = (0..STRIDE * 60)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                seed >> 8
            })
            .collect();
        for (w, h) in [(1, 1), (1, 9), (2, 2), (3, 50), (16, 16), (33, 1), (35, 31), (70, 59)] {
            for radius in [0, 1, 5, 6, 12, 28, 100] {
                for smooth in [false, true] {
                    let mut pixels = source.clone();
                    blur(&mut pixels, STRIDE, w, h, radius, smooth);
                    let expected = reference(&source, w, h, radius, smooth);
                    for (i, v) in pixels.iter().enumerate() {
                        let (x, y) = (i % STRIDE, i / STRIDE);
                        if x < w && y < h {
                            assert_eq!(channels(*v), expected[y * w + x], "{w}x{h} r{radius} {smooth} ({x}, {y})");
                        } else {
                            assert_eq!(*v, source[i]);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn blur_keeps_a_flat_color() {
        for color in [0, 0xFFFFFF, 0x010203, 0xFE807F] {
            let mut pixels = vec![color; STRIDE * 40];
            blur(&mut pixels, STRIDE, 81, 39, 12, true);
            assert!(pixels.iter().all(|&v| v == color));
        }
    }

    #[test]
    fn mix_has_exact_endpoints_and_no_channel_bleed() {
        for a in [0, 0x102030, 0xFF00FF, 0xFFFFFF] {
            for b in [0, 0xFEFEFE, 0x00FF00, 0xFFFFFF] {
                for t in 0..=256 {
                    let c = mix(a, b, t);
                    for shift in [0, 8, 16] {
                        let channel = |v: u32| (v >> shift) & 255;
                        assert_eq!(channel(c), (channel(a) * (256 - t) + channel(b) * t) / 256);
                    }
                }
            }
        }
    }

    #[test]
    fn rows_match_single_pixels() {
        let a: Vec<u32> = (0..99u32).map(|i| i.wrapping_mul(2654435761)).collect();
        let b: Vec<u32> = (0..99u32).map(|i| i.wrapping_mul(1103515245) + 12345).collect();
        for len in [0, 1, 2, 7, 98] {
            for t in [0, 1, 100, 255, 256] {
                let mut out = vec![0; len];
                mix_row(&mut out, &a[..len], &b[..len], t);
                assert!((0..len).all(|i| out[i] == mix(a[i], b[i], t)));
                for step in [0x7000, 0x1_0000, 0x1_00A0] {
                    mix_scaled_row(&mut out, &a[..len], &b, step, t);
                    assert!((0..len).all(|i| out[i] == mix(a[i], b[i * step >> 16], t)));
                }
            }
        }
    }

    #[test]
    fn blend_divides_by_255_exactly() {
        for alpha in 0..=255 {
            for a in 0..=255u32 {
                let src: Vec<u32> = (0..=255).map(|_| a * 0x0101_0101).collect();
                let mut dst: Vec<u32> = (0..=255u32).map(|b| b | (255 - b) << 8 | b << 16 | b << 24).collect();
                blend_row(&mut dst, &src, alpha);
                for (b, v) in (0..=255u32).zip(dst) {
                    let blend = |b: u32| (a * alpha + b * (255 - alpha)) / 255;
                    assert_eq!(v, blend(b) | blend(255 - b) << 8 | blend(b) << 16);
                }
            }
        }
    }
}
