// 書き込みの進み具合。タイマー割り込みが読んで画面に描く
//
// ファイルごとに、今の中身と比べる量と書く量を、どちらもファイルの大きさとして見込む
use core::sync::atomic::{AtomicUsize, Ordering::Relaxed};

static DONE: AtomicUsize = AtomicUsize::new(0);
static TOTAL: AtomicUsize = AtomicUsize::new(1);

pub fn start(total: usize) {
    DONE.store(0, Relaxed);
    TOTAL.store(total.max(1), Relaxed);
}

pub fn add(bytes: usize) {
    DONE.fetch_add(bytes, Relaxed);
}

pub fn cost(size: usize) -> usize {
    2 * size
}

// 大きさが size のファイルを入れる。比べたり書いたりしなくて済んだ分も、終わったことにする
pub fn file(size: usize, install: impl FnOnce() -> Option<()>) -> Option<()> {
    let end = DONE.load(Relaxed) + cost(size);
    install()?;
    DONE.store(end, Relaxed);
    Some(())
}

// 幅 width のうち、塗る長さ
pub fn filled(width: usize) -> usize {
    let (done, total) = (DONE.load(Relaxed), TOTAL.load(Relaxed));
    (done.min(total) as u64 * width as u64 / total as u64) as usize
}
