// 言語モデルの計算が、この機械でどれだけ速いかを測ってログに出す（./lmbench.sh）。
#![no_std]
#![no_main]
#![allow(dead_code)]

mod bench;
mod kernels;
mod lm;
mod ime;
#[path = "../../../apps/kingy/src/sentence.rs"]
mod sentence;

use bench::{Env, Line};
use core::fmt::Write;
use kingy::{argument, log, pause, read_file, reserve, ticks, ticks_per_second};

kingy::app! {
    type: app,
    permissions: [Read],
    name: { en: "LM Bench", ja: "LM 計測" },
}

const COLS: usize = 512;
const ROWS: usize = 512;
const MATRICES: usize = 16; // 重み 4MB ぶん（8 ビットのとき）
const MACS: u64 = (COLS * ROWS * MATRICES) as u64;

macro_rules! say {
    ($($part:tt)*) => {{
        let mut line = Line { bytes: [0; 200], len: 0 };
        let _ = write!(line, $($part)*);
        log(core::str::from_utf8(&line.bytes[..line.len]).unwrap_or("?"));
    }};
}

fn now() -> u64 {
    static mut PER_SECOND: u64 = 0;
    unsafe {
        if PER_SECOND == 0 {
            PER_SECOND = ticks_per_second().max(1);
        }
        (ticks() as u128 * 1_000_000_000 / PER_SECOND as u128) as u64
    }
}

fn area<T>(count: usize) -> &'static mut [T] {
    let address = reserve(count * size_of::<T>()).expect("reserve");
    unsafe { core::slice::from_raw_parts_mut(address as *mut T, count) }
}

// 一回りぶん（全部の行列 × 入力）を 1 秒以上回し、いちばん速い一回りで速さを出す。
fn measure(name: &str, mut pass: impl FnMut() -> i64) {
    let (mut best, mut total, mut passes, mut sum) = (u64::MAX, 0u64, 0u32, 0i64);
    while passes < 2 || (total < 1_000_000_000 && passes < 40) {
        let start = now();
        sum = pass();
        let spent = (now() - start).max(1);
        best = best.min(spent);
        total += spent;
        passes += 1;
    }
    let rate = MACS * 10_000 / best; // 10 万回/秒
    say!("kern {name}: {}.{} M/s  x{passes}  sum {sum}", rate / 10, rate % 10);
}

fn kernels() {
    let w8: &mut [i8] = area(COLS * ROWS * MATRICES);
    let w16: &mut [i16] = area(COLS * ROWS * MATRICES);
    let wf: &mut [f32] = area(COLS * ROWS * MATRICES);
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for index in 0..w8.len() {
        w8[index] = next() as i8;
        w16[index] = w8[index] as i16;
        wf[index] = w8[index] as f32;
    }
    let mut x8 = [0i8; COLS];
    let mut x16 = [0i16; COLS];
    let mut xf = [0f32; COLS];
    for index in 0..COLS {
        x8[index] = next() as i8;
        x16[index] = x8[index] as i16;
        xf[index] = x8[index] as f32;
    }
    measure("i8*i8", || w8.chunks_exact(COLS).map(|row| kernels::i8_i8(row, &x8) as i64).sum());
    measure("i8*i16", || w8.chunks_exact(COLS).map(|row| kernels::i8_i16(row, &x16) as i64).sum());
    measure("i16*i16", || w16.chunks_exact(COLS).map(|row| kernels::i16_i16(row, &x16) as i64).sum());
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        measure("mmx i8*i16", || w8.chunks_exact(COLS).map(|row| kernels::mmx_i8_i16(row, &x16) as i64).sum());
        measure("mmx i16*i16", || w16.chunks_exact(COLS).map(|row| kernels::mmx_i16_i16(row, &x16) as i64).sum());
        measure("sse f32", || wf.chunks_exact(COLS).map(|row| kernels::sse_f32(row, &xf) as i64).sum());
    }
    #[cfg(target_arch = "x86_64")]
    {
        measure("sse2 i8*i16", || w8.chunks_exact(COLS).map(|row| kernels::sse2_i8_i16(row, &x16) as i64).sum());
        measure("sse2 i16*i16", || w16.chunks_exact(COLS).map(|row| kernels::sse2_i16_i16(row, &x16) as i64).sum());
    }
}

#[unsafe(no_mangle)]
fn main() {
    let env = Env { now, say: log };
    let argument = argument().unwrap_or("kern");
    let mut words = argument.split(' ');
    let mode = words.next().unwrap_or("kern");
    say!("start {mode} {} bit", usize::BITS);
    let size = 48 << 20;
    let mut arena = lm::Arena { base: reserve(size).expect("reserve"), size, used: 0 };
    match mode {
        "step8" => bench::shapes::<i8>(&env, &mut arena),
        "step16" => bench::shapes::<i16>(&env, &mut arena),
        "type8" | "type16" => {
            let data: &mut [u8] = area(24 << 20);
            let start = now();
            let len = read_file("system/sentdict.bin", data).unwrap_or(0);
            say!("dictionary {} bytes read in {} ms", len, (now() - start) / 1_000_000);
            let wanted = words.next().unwrap_or("4x320");
            for (name, shape) in bench::SHAPES {
                if name == wanted && mode == "type8" {
                    bench::sessions::<i8>(&env, &mut arena, &data[..len], shape, name);
                } else if name == wanted {
                    bench::sessions::<i16>(&env, &mut arena, &data[..len], shape, name);
                }
            }
        }
        "check8" | "check16" => {
            let buffer: &'static mut [u8] = area(24 << 20);
            let len = read_file("system/lm.bin", buffer).unwrap_or(0);
            let data: &'static [u8] = buffer;
            let text: &mut [u8] = area(1 << 20);
            let size = read_file("system/lm.check", text).unwrap_or(0);
            let expected = core::str::from_utf8(&text[..size]).unwrap_or("");
            if mode == "check8" {
                bench::check::<i8>(&env, &mut arena, &data[..len], expected);
            } else {
                bench::check::<i16>(&env, &mut arena, &data[..len], expected);
            }
        }
        _ => kernels(),
    }
    say!("done");
    pause();
}
