// レポートを固定長のキューに写す。JS が停止しても割り込み側は待たない。
use super::{INSTALLED, STARTING, fallback, format::*, read, save};
use crate::{lock, log, memory, mouse, process};

#[derive(Clone, Copy)]
struct Packet {
    data: [u8; 64],
    len: usize,
}
const EMPTY_PACKET: Packet = Packet {
    data: [0; 64],
    len: 0,
};
struct Stream {
    code: usize,
    len: usize,
    part: u8,
    source: Option<usize>,
    worker: Option<usize>,
    stopped: bool,
    disabled: bool,
    queue: [Packet; 16],
    head: usize,
    count: usize,
}
impl Stream {
    const NEW: Self = Self {
        code: 0,
        len: 0,
        part: 0,
        source: None,
        worker: None,
        stopped: false,
        disabled: false,
        queue: [EMPTY_PACKET; 16],
        head: 0,
        count: 0,
    };
}
static mut STREAMS: [Stream; SLOTS] = [const { Stream::NEW }; SLOTS];
static mut START: Option<usize> = None;
// すべてカーネルロック内で使う。タスクを切り替える間は参照を残さない。
fn stream(i: usize) -> &'static mut Stream {
    unsafe { &mut (*(&raw mut STREAMS))[i] }
}

pub(super) fn install(slot: usize, part: u8, code: &[u8]) -> Option<()> {
    let addr = memory::alloc_contiguous(code.len().div_ceil(memory::PAGE_SIZE))?;
    unsafe {
        core::ptr::copy_nonoverlapping(code.as_ptr(), addr as *mut u8, code.len());
    }
    *stream(slot) = Stream {
        code: addr,
        len: code.len(),
        part,
        ..Stream::NEW
    };
    Some(())
}

pub fn find(id: (u16, u16), iface: u8) -> Option<usize> {
    unsafe { INSTALLED }
        .iter()
        .position(|p| p.is_some_and(|p| p.0[..4] == [POINTER, id.0, id.1, iface as u16]))
}
pub fn submit(slot: usize, source: usize, bytes: &[u8]) -> bool {
    let s = stream(slot);
    if s.disabled
        || s.stopped
        || s.source.is_some_and(|n| n != source)
        || bytes.is_empty()
        || bytes.len() > 64
    {
        return false;
    }
    let Some(p) = (unsafe { INSTALLED[slot] }) else {
        return false;
    };
    if p.0[4] != 0 && p.0[4] != bytes[0] as u16 {
        return false;
    }
    s.source = Some(source);
    if s.count == s.queue.len() {
        s.head = (s.head + 1) % s.queue.len();
        s.count -= 1;
    }
    let next = (s.head + s.count) % s.queue.len();
    let mut packet = EMPTY_PACKET;
    packet.data[..bytes.len()].copy_from_slice(bytes);
    packet.len = bytes.len();
    s.queue[next] = packet;
    s.count += 1;
    if let Some(worker) = s.worker {
        process::wake(worker);
    }
    true
}
pub fn detach(source: usize) {
    lock::with(|| {
        for i in 0..SLOTS {
            let s = stream(i);
            if s.source != Some(source) {
                continue;
            }
            s.source = None;
            s.count = 0;
            if let Some(worker) = s.worker {
                s.stopped = true;
                process::wake(worker);
            }
        }
    });
}
pub fn poll() {
    if unsafe { START }.is_some() {
        return;
    }
    for i in 0..SLOTS {
        let s = stream(i);
        if !s.disabled && s.worker.is_none() && s.count != 0 {
            if process::spawn_worker(work) {
                unsafe {
                    START = Some(i);
                }
            }
            break;
        }
    }
}
extern "C" fn work() {
    let Some(i) = (unsafe { (&mut *(&raw mut START)).take() }) else {
        return;
    };
    if stream(i).source.is_none() {
        return;
    }
    stream(i).worker = Some(process::current());
    let success = run(i).is_some();
    let s = stream(i);
    s.worker = None;
    s.count = 0;
    if s.stopped {
        s.stopped = false;
        return;
    }
    if success {
        return;
    }
    s.disabled = true;
    if let Some(source) = s.source {
        mouse::push(source, 0, 0, 0, 0);
    }
    let part = s.part;
    // ホーム画面が出る前に最初のレポートで失敗する場合もある。
    let starting = unsafe { (&mut *(&raw mut STARTING))[i].take() };
    log::text(b"js: pointer fallback");
    // 今回の起動中に新しいバージョンが保存されていたら上書きしない。
    let mut state = INITIAL;
    if read(i, b's', &mut state) == Some(4)
        && valid_state(state)
        && ((state[0] == part && state[2] == EMPTY)
            || (starting.is_some() && state[3] == b'1' && state[2] == part))
    {
        save(i, fallback(state));
    }
}
fn run(i: usize) -> Option<()> {
    let (used, total) = memory::usage();
    // 新しい常駐 VM を起動しても、ほかのアプリと無線制御用に余裕を残す。
    if total.saturating_sub(used) < (64 << 20) / memory::PAGE_SIZE {
        return None;
    }
    let (app, binary, entry) = super::super::host(b"stream")?;
    let code = unsafe { core::slice::from_raw_parts(stream(i).code as *const u8, stream(i).len) };
    let mut packet = EMPTY_PACKET;
    let mut first = true;
    process::drive(app, binary, entry, code, |[op, a, b, c, d, e]| match op {
        200 if packet.len == 0 => {
            while stream(i).count == 0 && !stream(i).stopped {
                if process::driver_cancelled() {
                    return None;
                }
                process::sleep(250);
            }
            let s = stream(i);
            if s.stopped {
                return Some(0);
            }
            packet = s.queue[s.head];
            s.count -= 1;
            s.head = (s.head + 1) % s.queue.len();
            Some(packet.len as u64)
        }
        201 if a < 16 && a * 4 < packet.len as u64 => {
            let off = 4 * a as usize;
            Some(u32::from_le_bytes(packet.data[off..off + 4].try_into().ok()?) as u64)
        }
        202 if packet.len > 0 && a < 8 && e <= 1 => {
            let (x, y, wheel) = (b as i16, c as i16, i8::try_from(d as i16).ok()?);
            if wheel == i8::MIN {
                return None;
            }
            if let Some(source) = stream(i).source.filter(|_| e == 1) {
                mouse::push(source, a as u8, x as i32, y as i32, -wheel);
                if first {
                    log::text(b"js: pointer report");
                    first = false;
                }
            }
            packet.len = 0;
            Some(0)
        }
        _ => None,
    })
    .then_some(())
}
