// 計測アプリと同じ計算を、Mac の上でそのまま動かす（./lmbench.sh mac）。
#![allow(dead_code)]

mod bench;
mod ime;
#[path = "../../../apps/kingy/src/lm.rs"]
mod lm;
#[path = "../../../apps/kingy/src/rerank.rs"]
mod rerank;
#[path = "../../../apps/kingy/src/sentence.rs"]
mod sentence;

use std::sync::OnceLock;
use std::time::Instant;

fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

fn say(text: &str) {
    println!("{text}");
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    let env = bench::Env { now, say };
    let size = 48 << 20;
    let base = unsafe { std::alloc::alloc_zeroed(std::alloc::Layout::from_size_align(size, 4096).unwrap()) } as usize;
    let mut arena = lm::Arena { base, size, used: 0 };
    let read = |path: &str| -> &'static [u8] { std::fs::read(path).expect(path).leak() };
    let ok = match mode.as_str() {
        "type" => bench::typing(&env, &mut arena, read("build/sentdict.bin"), read("build/lm.bin")),
        "check" => bench::check(&env, &mut arena, read("build/lm.bin"), std::str::from_utf8(read("assets/ime/lm.check")).expect("lm.check")),
        _ => { eprintln!("usage: host <check|type>"); false }
    };
    if !ok {
        std::process::exit(1);
    }
}
