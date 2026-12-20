pub fn mix(a: u32, b: u32, t: u32) -> u32 {
    let u = 256 - t;
    let rb = ((a & 0xff00ff) * u + (b & 0xff00ff) * t) >> 8 & 0xff00ff;
    let g = ((a & 0xff00) * u + (b & 0xff00) * t) >> 8 & 0xff00;
    rb | g
}

// Separable box filter. Keep just the samples that were overwritten on the
// trailing edge of the running window. Standard uses two-pixel samples.
pub fn sweep(line: &mut [u32], len: usize, stride: usize, radius: usize, step: usize) {
    let n = len.div_ceil(step);
    let r = (radius / step).min(14);
    let mut history = [0u32; 16];
    let mut sum = [0u32; 3];
    let mut count = 0;
    for i in 0..n + r {
        if i < n {
            let v = line[i * step * stride];
            for k in 0..3 {
                sum[k] += (v >> (k * 8)) & 255;
            }
            count += 1;
        }
        if i < r {
            continue;
        }
        let j = i - r;
        if j > r {
            let v = history[(j - r - 1) % 16];
            for k in 0..3 {
                sum[k] -= (v >> (k * 8)) & 255;
            }
            count -= 1;
        }
        history[j % 16] = line[j * step * stride];
        let color = sum[0] / count | (sum[1] / count) << 8 | (sum[2] / count) << 16;
        for k in j * step..((j + 1) * step).min(len) {
            line[k * stride] = color
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_filter_matches_reference_at_edges_and_odd_sizes() {
        for n in 1..80 {
            let original: Vec<u32> = (0..n * 3)
                .map(|i| ((i * 103) % 256) as u32 * 0x010101)
                .collect();
            for step in [1, 2] {
                for radius in [1, 5, 6, 12, 14] {
                    let mut data = original.clone();
                    sweep(&mut data, n, 3, radius, step);
                    for i in 0..n {
                        let first = (i / step).saturating_sub(radius / step);
                        let last = (i / step + radius / step).min((n - 1) / step);
                        let sum: u32 = (first..=last).map(|j| original[j * step * 3] & 255).sum();
                        assert_eq!(data[i * 3], sum / (last + 1 - first) as u32 * 0x010101);
                        assert_eq!(&data[i * 3 + 1..i * 3 + 3], &original[i * 3 + 1..i * 3 + 3]);
                    }
                }
            }
        }
    }

    #[test]
    fn blend_has_exact_endpoints_and_no_channel_bleed() {
        for a in [0, 0x102030, 0xff00ff, 0xffffff] {
            for b in [0, 0xfefefe, 0x00ff00, 0xffffff] {
                for t in 0..=256 {
                    let c = mix(a, b, t);
                    for shift in [0, 8, 16] {
                        let channel = |v: u32| (v >> shift) & 255u32;
                        assert_eq!(channel(c), (channel(a) * (256 - t) + channel(b) * t) / 256);
                    }
                }
            }
        }
    }
}
