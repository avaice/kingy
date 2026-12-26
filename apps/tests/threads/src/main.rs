// スレッドのテスト。./dev.sh check threads [--cores 数] で動かす（イメージには入れない）
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use kingy::thread::{self, JoinHandle, Mutex};

kingy::app! {
    type: app,
}

const THREADS: usize = 8;
const PAGE: usize = 4096;

#[unsafe(no_mangle)]
fn main() {
    kingy::log(&format!("{} cores", thread::cores()));
    let tests: [(&str, fn() -> bool); 8] = [
        ("compute", compute),
        ("mutex", mutex),
        ("heap", heap),
        ("first touch", first_touch),
        ("release", release),
        ("simultaneous", simultaneous),
        ("guard", guard),
        ("wake", wake),
    ];
    let failed = tests.into_iter().find(|(_, test)| !test());
    kingy::log(&failed.map_or(String::from("test ok"), |(name, _)| format!("test fail: {name}")));
    kingy::pause();
}

// i 番目のスレッドで run(i) を動かして、返した値を集める
fn run<T: Send + 'static>(count: usize, run: impl Fn(usize) -> T + Send + Sync + 'static) -> Vec<T> {
    let run = Arc::new(run);
    let threads: Vec<JoinHandle<T>> = (0..count)
        .map(|i| {
            let run = run.clone();
            thread::spawn(move || run(i)).unwrap()
        })
        .collect();
    threads.into_iter().map(JoinHandle::join).collect()
}

// from から to までの素数の数と、平方根の合計
fn primes(from: u32, to: u32) -> (u32, f64) {
    let prime = |n: u32| n > 1 && (2..).take_while(|d| d * d <= n).all(|d| n % d != 0);
    (from..to).fold((0, 0.0), |(count, sum), n| (count + prime(n) as u32, sum + (n as f64) * 0.5))
}

// 分けて計算しても、1つのスレッドで計算したものと同じ
fn compute() -> bool {
    const PART: u32 = 200_000;
    let part = |i: usize| primes(i as u32 * PART, (i as u32 + 1) * PART);
    part(0); // QEMU の変換を済ませて、時間を比べられるようにする
    let start = rdtsc();
    let alone: Vec<_> = (0..THREADS).map(part).collect();
    let middle = rdtsc();
    let together = run(THREADS, part);
    let ms = |ticks: u64| ticks / (kingy::ticks_per_second() / 1000);
    kingy::log(&format!("compute: {} ms alone, {} ms with {THREADS} threads", ms(middle - start), ms(rdtsc() - middle)));
    alone == together
}

fn mutex() -> bool {
    const TIMES: u64 = 2_000;
    let total = Arc::new(Mutex::new(0u64));
    let shared = total.clone();
    run(THREADS, move |_| (0..TIMES).for_each(|_| *shared.lock() += 1));
    *total.lock() == TIMES * THREADS as u64
}

// 小さいものと大きいもの（予約で出る）を借りて返しても、ほかのスレッドのものと混ざらない
fn heap() -> bool {
    run(THREADS, |i| {
        (0..30usize).all(|round| {
            let sizes = [24, 700, 9_000, 300_000];
            let blocks: Vec<Vec<usize>> = sizes.iter().map(|size| (0..size / 8).map(|n| n ^ i ^ round).collect()).collect();
            blocks.iter().all(|block| block.iter().enumerate().all(|(n, &value)| value == n ^ i ^ round))
        })
    })
    .into_iter()
    .all(|ok| ok)
}

// まだページのない所に全員で同時に書いても、消えない
fn first_touch() -> bool {
    const PAGES: usize = 200;
    let bytes: Arc<Vec<AtomicU8>> = Arc::new({
        let mut bytes = core::mem::ManuallyDrop::new(alloc::vec![0u8; PAGES * PAGE]); // 0 のままなので、ページはまだない
        unsafe { Vec::from_raw_parts(bytes.as_mut_ptr().cast(), bytes.len(), bytes.capacity()) }
    });
    let shared = bytes.clone();
    run(THREADS, move |i| (0..PAGES).for_each(|page| shared[page * PAGE + i].store(i as u8 + 1, Ordering::Relaxed)));
    (0..PAGES).all(|page| (0..THREADS).all(|i| bytes[page * PAGE + i].load(Ordering::Relaxed) == i as u8 + 1))
}

// 手放したページを、ほかのコアが覚えたままにしない。どの回も、全員が新しい 0 のページを見る
fn release() -> bool {
    const ROUNDS: u32 = 500;
    let size = (1 + ROUNDS as usize) * PAGE;
    let Some(addr) = kingy::reserve(size) else { return false };
    let word = unsafe { &*(addr as *const AtomicU32) };
    let round = Arc::new(AtomicU32::new(0));
    let seen = Arc::new(AtomicU32::new(0));
    let (shared_round, shared_seen) = (round.clone(), seen.clone());
    let readers = 3;
    let threads: Vec<_> = (0..readers)
        .map(|_| {
            let (round, seen) = (shared_round.clone(), shared_seen.clone());
            thread::spawn(move || {
                (1..=ROUNDS).all(|n| {
                    wait_until(|| round.load(Ordering::Acquire) == n);
                    let value = word.load(Ordering::Relaxed);
                    seen.fetch_add(1, Ordering::Release);
                    value == n
                })
            })
            .unwrap()
        })
        .collect();
    let mut ok = true;
    for n in 1..=ROUNDS {
        ok &= word.load(Ordering::Relaxed) == 0;
        word.store(n, Ordering::Relaxed);
        seen.store(0, Ordering::Relaxed);
        round.store(n, Ordering::Release);
        wait_until(|| seen.load(Ordering::Acquire) == readers);
        ok &= kingy::discard(addr, PAGE);
        unsafe { ((addr + n as usize * PAGE) as *mut u32).write_volatile(u32::MAX) }; // 手放したページを、別の番地で使う
    }
    threads.into_iter().all(JoinHandle::join) & ok & kingy::release(addr, size)
}

// 眠るとコアが覚えたページの登録も消えるので、しばらくは回って待つ
fn wait_until(ready: impl Fn() -> bool) {
    while !(0..10_000).any(|_| ready()) {
        kingy::wait(0);
    }
}

// コアが2つ以上なら、2つのスレッドが本当に同時に動く（代わる代わるなら、1往復に 10ms かかる）
fn simultaneous() -> bool {
    const TIMES: u32 = 100;
    let quick = || {
        let turn = AtomicU32::new(0);
        let start = rdtsc();
        run(2, move |i| {
            for n in 0..TIMES {
                while turn.load(Ordering::Acquire) != n * 2 + i as u32 {
                    core::hint::spin_loop();
                }
                turn.fetch_add(1, Ordering::Release);
            }
        });
        rdtsc() - start < kingy::ticks_per_second() / 2
    };
    thread::cores() == 1 || (0..10).any(|_| quick()) // QEMU のコアが止められていることもあるので、繰り返す
}

// 隣の予約を手放しても、スタックの下のさわれないページは使い回されない
fn guard() -> bool {
    const SIZE: usize = 0x200_0000; // 穴に入らず、いちばん後ろに置かれる大きさ
    const STACK: usize = 0x10_0000;
    let Some(below) = kingy::reserve(SIZE) else { return false };
    let go = Arc::new(AtomicU32::new(0));
    let place = Arc::new(AtomicU32::new(0));
    let (shared_go, shared_place) = (go.clone(), place.clone());
    let thread = thread::spawn(move || {
        let local = 0u8;
        shared_place.store((&raw const local as usize - below) as u32, Ordering::Release);
        wait_until(|| shared_go.load(Ordering::Acquire) == 1);
    });
    wait_until(|| place.load(Ordering::Acquire) != 0);
    let next = (SIZE + PAGE..SIZE + PAGE + STACK).contains(&(place.load(Ordering::Relaxed) as usize)); // below のすぐ後ろにある
    let released = kingy::release(below, SIZE);
    let again = kingy::reserve(SIZE + PAGE);
    let apart = again.is_some_and(|again| again != below && kingy::release(again, SIZE + PAGE));
    go.store(1, Ordering::Release);
    drop(thread);
    next && released && apart
}

// 最初のスレッドは、入力を待ちながら、ほかのスレッドの知らせでも起きる
fn wake() -> bool {
    const TIMES: u32 = 10;
    let start = rdtsc();
    for _ in 0..TIMES {
        let done = Arc::new(AtomicU32::new(0));
        let shared = done.clone();
        let _thread = thread::spawn(move || {
            kingy::wait(20);
            shared.store(1, Ordering::Release);
            thread::wake();
        });
        while done.load(Ordering::Acquire) == 0 {
            kingy::wait(2_000);
        }
    }
    rdtsc() - start < kingy::ticks_per_second() * 10
}

fn rdtsc() -> u64 {
    let (low, high): (u32, u32);
    unsafe { core::arch::asm!("rdtsc", out("eax") low, out("edx") high, options(nomem, nostack)) };
    (high as u64) << 32 | low as u64
}
