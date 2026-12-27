// メモリの保護のテスト。./dev.sh check protect [--cores 数] で動かす（イメージには入れない）
// protect:heap のように引数を付けると、アプリが止められることを確かめる。heap、stack、reserved は、実行を禁じられる CPU だけ
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
use kingy::thread::{self, JoinHandle};

kingy::app! {
    type: app,
}

const PAGE: usize = 4096;
const PAGES: usize = 3;

#[unsafe(no_mangle)]
fn main() {
    if let Some(case) = kingy::argument() {
        crash(case);
        kingy::log("test fail: not stopped");
        kingy::pause();
    }
    let tests: [(&str, fn() -> bool); 5] = [
        ("run", run),
        ("untouched", untouched),
        ("range", range),
        ("kernel writes", kernel_writes),
        ("threads", threads),
    ];
    let failed = tests.into_iter().find(|(_, test)| !test());
    kingy::log(&failed.map_or(String::from("test ok"), |(name, _)| format!("test fail: {name}")));
    kingy::pause();
}

// addr に、value を返す関数を書く
fn write(addr: usize, value: u32) {
    let mut code = [0xB8, 0, 0, 0, 0, 0xC3]; // mov eax, value; ret
    code[1..5].copy_from_slice(&value.to_le_bytes());
    unsafe { core::ptr::copy_nonoverlapping(code.as_ptr(), addr as *mut u8, code.len()) };
}

fn call(addr: usize) -> u32 {
    let f: extern "C" fn() -> u32 = unsafe { core::mem::transmute(addr) };
    f()
}

// 書く、動かす、書き直す、を繰り返せる。ページを返した後は、読み書きできるページに戻る
fn run() -> bool {
    let Some(area) = kingy::reserve(PAGES * PAGE) else { return false };
    for round in 0..3 {
        for page in 0..PAGES {
            write(area + page * PAGE, (round * 10 + page) as u32);
        }
        if !kingy::executable(area, PAGES * PAGE, true) || (0..PAGES).any(|page| call(area + page * PAGE) != (round * 10 + page) as u32) {
            return false;
        }
        if round < 2 && !kingy::executable(area, PAGES * PAGE, false) {
            return false;
        }
    }
    kingy::discard(area, PAGE) && {
        write(area, 7);
        kingy::executable(area, PAGE, true) && call(area) == 7 && call(area + PAGE) == 21
    } && kingy::release(area, PAGES * PAGE)
}

// さわっていないページがあれば、実行に切り替えられない
fn untouched() -> bool {
    let Some(area) = kingy::reserve(PAGES * PAGE) else { return false };
    write(area, 1);
    !kingy::executable(area, PAGES * PAGE, true) && {
        write(area, 2); // 失敗しても、書けるまま
        kingy::executable(area, PAGE, true)
    } && call(area) == 2 && kingy::release(area, PAGES * PAGE)
}

// 予約の外と、ページ境界からでない番地は断る
fn range() -> bool {
    let Some(area) = kingy::reserve(PAGE) else { return false };
    write(area, 1);
    let heap = Vec::<u8>::with_capacity(4 * PAGE);
    let refused = [(area + 1, PAGE), (area, 2 * PAGE), (area, 0), ((heap.as_ptr() as usize).next_multiple_of(PAGE), PAGE), (main as fn() as usize & !(PAGE - 1), PAGE)];
    refused.iter().all(|&(addr, len)| !kingy::executable(addr, len, true) && !kingy::executable(addr, len, false)) && kingy::release(area, PAGE)
}

// 実行できるページと機械語には、カーネルも書かない
fn kernel_writes() -> bool {
    let Some(area) = kingy::reserve(PAGE) else { return false };
    write(area, 1);
    let into = |addr: usize| kingy::app_name(unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, 64) }).is_some();
    into(area) && {
        write(area, 5);
        kingy::executable(area, PAGE, true)
    } && !into(area) && !into(main as fn() as usize) && call(area) == 5 && kingy::release(area, PAGE)
}

// ほかのコアで動いているスレッドにも、切り替えがすぐ届く
fn threads() -> bool {
    let threads: Vec<JoinHandle<bool>> = (0..4)
        .map(|i| {
            thread::spawn(move || {
                let Some(area) = kingy::reserve(PAGE) else { return false };
                (0..200).all(|round| {
                    write(area, i * 1000 + round);
                    kingy::executable(area, PAGE, true) && call(area) == i * 1000 + round && kingy::executable(area, PAGE, false)
                })
            })
            .unwrap()
        })
        .collect();
    threads.into_iter().all(JoinHandle::join)
}

// 禁じたことをする。止められなければ戻る
fn crash(case: &str) {
    let heap = alloc::vec![0u8; 64];
    let mut stack = [0u8; 64];
    let area = kingy::reserve(PAGE).unwrap();
    let run = |addr: usize| {
        write(addr, 1);
        kingy::log("crash next");
        call(core::hint::black_box(addr));
    };
    match case {
        "heap" => run(heap.as_ptr() as usize),
        "stack" => run(stack.as_mut_ptr() as usize),
        "reserved" => run(area),
        "code" => {
            kingy::log("crash next");
            write(main as fn() as usize, 1);
        }
        "shared" => shared(area),
        _ => {}
    }
}

// ほかのスレッドが書き続けているページを、実行に切り替える
fn shared(area: usize) {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    // 終わらないので、待たない
    core::mem::forget(thread::spawn(move || {
        loop {
            write(area, 1);
            COUNT.fetch_add(1, Relaxed);
        }
    }));
    while COUNT.load(Relaxed) < 1000 {
        core::hint::spin_loop();
    }
    kingy::log("crash next");
    if !kingy::executable(area, PAGE, true) {
        return;
    }
    // 切り替えが終わる前に始めた 1 回だけは、数えてよい
    let before = COUNT.load(Relaxed);
    let until = kingy::ticks() + kingy::ticks_per_second() / 100;
    while kingy::ticks() < until {
        if COUNT.load(Relaxed) > before + 1 {
            return;
        }
    }
    // wait は、ほかの知らせがあるとすぐ戻る。コアが 1 つなら、スレッドはまだ書いていない
    let until = kingy::ticks() + kingy::ticks_per_second() * 5;
    while kingy::ticks() < until {
        kingy::wait(10);
    }
}
