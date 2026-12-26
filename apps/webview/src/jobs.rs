// 最初のスレッドを待たせない仕事（動画の復号）を、頼まれた順に別のスレッドで動かす
use alloc::collections::VecDeque;
use kingy::thread::{self, Mutex, Signal};
use web::media::{Background, Job};

static JOBS: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());
static READY: Signal = Signal::new();
static WORKING: Mutex<bool> = Mutex::new(false); // スレッドを作った

/// コアが 1 つなら None（分けても速くならない）
pub fn background() -> Option<Background> {
    (thread::cores() > 1).then_some(push)
}

fn push(job: Job) {
    let mut working = WORKING.lock();
    if !*working {
        // 仕事がない間は眠っている。アプリと一緒に終わる
        let Some(thread) = thread::spawn(work) else { return job() };
        core::mem::forget(thread);
        *working = true;
    }
    JOBS.lock().push_back(job);
    READY.notify();
}

fn work() {
    loop {
        let job = JOBS.lock().pop_front();
        match job {
            Some(job) => job(),
            None => READY.wait(None),
        }
    }
}
