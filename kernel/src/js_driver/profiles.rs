// 起動時に各版を別プロセスで実行し、検査済みの設定だけを残す。
#[path = "../../../shared/driver_profile.rs"]
mod format;
use crate::{disk, launcher, log, process, user};
use driver::Pci;
pub(crate) use format::SLOTS;
use format::*;
pub mod pointer;

static mut INSTALLED: [Option<Profile>; SLOTS] = [None; SLOTS];
static mut STARTING: [Option<[u8; 4]>; SLOTS] = [None; SLOTS];
static mut REQUEST: [u8; LIMIT] = [0; LIMIT];
static mut RESULT: Option<Profile> = None;
static mut RUNNING: bool = false;

pub fn reply(data: &[u8]) -> bool {
    if !unsafe { RUNNING } {
        return data == b"ok";
    }
    if data.len() != SIZE {
        return false;
    }
    let mut p = Profile([0; WORDS]);
    for (out, word) in p.0.iter_mut().zip(data.chunks_exact(2)) {
        *out = u16::from_le_bytes([word[0], word[1]]);
    }
    if !p.valid() {
        return false;
    }
    unsafe {
        RESULT = Some(p);
    }
    true
}
fn read(slot: usize, part: u8, out: &mut [u8]) -> Option<usize> {
    disk::locked(|| {
        let fs = launcher::fs()?;
        let file = fs.open(&path(slot, part)).filter(|f| !f.dir)?;
        fs.read_file(&file, out)
    })
}
fn save(slot: usize, state: [u8; 4]) -> Option<()> {
    disk::locked(|| {
        launcher::fs()?.write_file(&path(slot, b's'), &state)?;
        disk::sync()
    })
}
fn run(slot: usize, part: u8, app: usize, binary: &[u8], entry: usize) -> Option<Profile> {
    let buf = unsafe { &mut *(&raw mut REQUEST) };
    let n = read(slot, part, buf)?;
    unsafe {
        RESULT = None;
        RUNNING = true;
    }
    let done = process::call(app, binary, entry, 0, &[&buf[..n]], 0, 0);
    unsafe {
        RUNNING = false;
    }
    if done? != 0 {
        return None;
    }
    let p = unsafe { RESULT? };
    if !matches!(p.0[0], MOUSE | POINTER) && !matches_card(&p) {
        return None;
    }
    if unsafe { INSTALLED }.iter().flatten().any(|other| {
        if matches!(p.0[0], MOUSE | POINTER) {
            matches!(other.0[0], MOUSE | POINTER) && other.0[1..4] == p.0[1..4]
        } else {
            other.0[..3] == p.0[..3]
        }
    }) {
        return None;
    }
    if p.0[0] == POINTER {
        pointer::install(slot, part, &buf[..n])?;
    }
    Some(p)
}

static mut CARDS: [u32; 3] = [0; 3];
fn matches_card(p: &Profile) -> bool {
    let id = p.0[1] as u32 | (p.0[2] as u32) << 16;
    unsafe { CARDS[(p.0[0] - GAIN) as usize] == id }
}
pub fn audio(card: Pci) {
    unsafe {
        CARDS[0] = card.read(0);
    }
}
pub fn panel(card: Pci) {
    unsafe {
        CARDS[1] = card.read(0);
    }
}
pub fn radio(card: Pci) {
    unsafe {
        CARDS[2] = card.read(0);
    }
}

fn fallback([current, previous, pending, _]: [u8; 4]) -> [u8; 4] {
    [
        if pending != EMPTY { current } else { previous },
        EMPTY,
        EMPTY,
        b'2',
    ]
}
pub fn boot(app: usize, binary: &[u8]) {
    let Some((entry, 0)) = user::connector(binary, b"activate") else {
        return;
    };
    for slot in 0..SLOTS {
        let mut state = INITIAL;
        if read(slot, b's', &mut state) != Some(4) || !valid_state(state) {
            continue;
        }
        if state[3] == b'1' {
            state = fallback(state);
            if save(slot, state).is_none() {
                continue;
            }
            log::text(b"js: recovered interrupted driver");
        }
        for _ in 0..2 {
            let [current, previous, pending, status] = state;
            let part = if pending != EMPTY { pending } else { current };
            if part == EMPTY || status == b'3' {
                break;
            }
            state[3] = b'1';
            if save(slot, state).is_none() {
                log::text(b"js: cannot arm driver recovery");
                break;
            }
            if let Some(p) = run(slot, part, app, binary, entry) {
                unsafe {
                    INSTALLED[slot] = Some(p);
                    STARTING[slot] = Some([
                        part,
                        if pending != EMPTY { current } else { previous },
                        EMPTY,
                        status,
                    ]);
                }
                log::line(&[
                    log::Part::Text(b"js: activated slot "),
                    log::Part::Number(slot as u64),
                ]);
                break;
            }
            log::line(&[
                log::Part::Text(b"js: rejected slot "),
                log::Part::Number(slot as u64),
            ]);
            state = fallback(state);
            if save(slot, state).is_none() {
                break;
            }
        }
    }
}

// デスクトップが表示されるまでは実行中の印を消さない。
pub fn ready() {
    for i in 0..SLOTS {
        if let Some(state) = unsafe { (&mut *(&raw mut STARTING))[i].take() } {
            if save(i, state).is_none() {
                log::text(b"js: driver state not committed");
            }
        }
    }
}
pub fn mouse(id: (u16, u16), iface: u8) -> Option<[u16; WORDS]> {
    unsafe { INSTALLED }
        .into_iter()
        .flatten()
        .find(|p| p.0[..4] == [MOUSE, id.0, id.1, iface as u16])
        .map(|p| p.0)
}
fn get(kind: u16) -> Option<[u16; WORDS]> {
    unsafe { INSTALLED }
        .into_iter()
        .flatten()
        .find(|p| p.0[0] == kind)
        .map(|p| p.0)
}
pub fn gain(level: usize, max: usize) -> usize {
    let Some(p) = get(GAIN) else { return level };
    if max == 0 {
        return 0;
    }
    let step = level.min(max) * 16;
    let i = step / max;
    let frac = step % max;
    (p[i + 3] as usize * (max - frac) + p[(i + 4).min(19)] as usize * frac + 500) / 1000
}
pub fn brightness(value: u32, max: u32, by: isize) -> Option<u32> {
    let p = get(BACKLIGHT)?;
    let i = (1..=16).min_by_key(|i| (p[i + 3] as u32 * max).abs_diff(value * 1000))?;
    let n = i.saturating_add_signed(by).clamp(1, 16);
    let target = (p[n + 3] as u32 * max / 1000).max(1);
    Some(if by < 0 {
        target.min(value.max(1))
    } else {
        target.max(value)
    })
}
pub fn dwell(default: u64) -> u64 {
    get(SCAN).map_or(default, |p| p[3] as u64)
}
pub fn timeout() -> u64 {
    get(SCAN).map_or(15000, |p| p[4] as u64)
}
pub fn attempts() -> u16 {
    get(SCAN).map_or(3, |p| p[5])
}
