// JS が登録した手順を、無線を使うたびに再実行する。登録後は変更できない。
mod api;
mod ar5;
mod mvm;
use driver::Pci;

#[derive(Clone, Copy)]
struct Command {
    id: (u8, u8),
    requires: [u8; 2],
    antenna: bool,
    bytes: [u8; 32],
    len: usize,
}
impl Command {
    const EMPTY: Self = Self {
        id: (0, 0),
        requires: [0; 2],
        antenna: false,
        bytes: [0; 32],
        len: 0,
    };
}
struct Plan {
    name: [u8; 64],
    name_len: usize,
    file: [u8; 96],
    file_len: usize,
    writes: [(u32, u32, bool); 320],
    write_count: usize,
    banks: [(u32, u32); 128],
    bank_len: usize,
    tuning: [(u32, u32, u32); 13],
    tuned: u64,
    channels: [(u8, bool, u64); 51],
    channel_count: usize,
    commands: [Command; 16],
    command_count: usize,
}
impl Plan {
    const EMPTY: Self = Self {
        name: [0; 64],
        name_len: 0,
        file: [0; 96],
        file_len: 0,
        writes: [(0, 0, false); 320],
        write_count: 0,
        banks: [(0, 0); 128],
        bank_len: 0,
        tuning: [(0, 0, 0); 13],
        tuned: 0,
        channels: [(0, false, 0); 51],
        channel_count: 0,
        commands: [Command::EMPTY; 16],
        command_count: 0,
    };
    fn firmware(&self) -> &[u8] {
        &self.file[..self.file_len]
    }
    fn writes(&self) -> &[(u32, u32, bool)] {
        &self.writes[..self.write_count]
    }
    fn channels(&self) -> &[(u8, bool, u64)] {
        &self.channels[..self.channel_count]
    }
    fn commands(&self) -> &[Command] {
        &self.commands[..self.command_count]
    }
}
static mut PLAN: Plan = Plan::EMPTY;
fn plan() -> &'static Plan {
    unsafe { &*(&raw const PLAN) }
}

struct Session {
    index: u64,
    card: Pci,
    kind: u64,
    saved: [u32; 3],
    identified: bool,
    attached: bool,
    ready: bool,
}
static mut ACTIVE: bool = false;
static mut SESSION: Option<Session> = None;

pub fn finish(success: bool) {
    let Some(s) = (unsafe { (&mut *(&raw mut SESSION)).take() }) else {
        return;
    };
    let p = plan();
    let name = &p.name[..p.name_len];
    if success
        && s.ready
        && match s.kind {
            1 => ar5::bind(s.card, name),
            _ => mvm::bind(s.card, name),
        }
        .is_some()
    {
        unsafe {
            super::profiles::radio(s.card);
            ACTIVE = true;
        }
        return;
    }
    s.card.write(4, s.saved[0] & 65535);
    s.card.write(12, s.saved[1]);
    s.card.write(0x40, s.saved[2]);
}

pub fn setup([op, index, a, b, c, d]: [u64; 6]) -> Option<u64> {
    if unsafe { ACTIVE } {
        return None;
    }
    if op == 70 {
        finish(false);
        let card = crate::pci::function(index.try_into().ok()?)?;
        if card.read(16) & 1 != 0 || !matches!((a, card.class()), (1, 0x020000) | (2, 0x028000)) {
            return None;
        }
        let saved = [card.read(4), card.read(12), card.read(0x40)];
        if b as u32 != saved[2] & !0xff00 {
            return None;
        }
        unsafe {
            SESSION = Some(Session {
                index,
                card,
                kind: a,
                saved,
                identified: false,
                attached: false,
                ready: false,
            });
        }
        card.write(0x40, b as u32);
        let p = unsafe { &mut *(&raw mut PLAN) };
        p.name_len = 0;
        p.write_count = 0;
        p.bank_len = 0;
        p.tuned = 0;
        p.channel_count = 0;
        p.command_count = 0;
        let prefix = b"system/firmware/";
        p.file[..prefix.len()].copy_from_slice(prefix);
        p.file_len = prefix.len();
        return Some(0);
    }
    let s = unsafe { (&mut *(&raw mut SESSION)).as_mut()? };
    if s.index != index || s.ready {
        return None;
    }
    let p = unsafe { &mut *(&raw mut PLAN) };
    match op {
        71 if a == 0 && (32..127).contains(&b) => {
            *p.name.get_mut(p.name_len)? = b as u8;
            p.name_len += 1;
        }
        71 if a == 1 && (33..127).contains(&b) && !matches!(b, 47 | 92 | 58) => {
            *p.file.get_mut(p.file_len)? = b as u8;
            p.file_len += 1;
        }
        72 if s.kind == 1 && !s.identified && a <= 65535 => {
            s.card.write(12, (s.saved[1] & !65535) | a as u32);
            let info = ar5::attach(s.card)?;
            s.identified = true;
            return Some(info);
        }
        78 if s.identified && !s.attached => return ar5::revisions(),
        79 if s.identified && !s.attached => {
            let mode = ar5::calibrate(a, b, c != 0)?;
            s.attached = true;
            return Some(mode);
        }
        81 if s.attached => return ar5::calibration(a),
        82 if s.attached && (0x9800..0xa000).contains(&a) && a % 4 == 0 => {
            *p.banks.get_mut(p.bank_len)? = (a as u32, b as u32);
            p.bank_len += 1;
        }
        83 if s.attached && (1..=13).contains(&a) => {
            p.tuning[a as usize - 1] = (b as u32, c as u32, d as u32);
            p.tuned |= 1 << (a - 1);
        }
        73 if s.attached && a < 65536 && a % 4 == 0 => {
            *p.writes.get_mut(p.write_count)? = (a as u32, b as u32, c != 0);
            p.write_count += 1;
        }
        74 if (1..=196).contains(&a)
            && (s.kind == 2 || (a <= 13 && (b == 0 || a <= 11) && (1..=500).contains(&c))) =>
        {
            *p.channels.get_mut(p.channel_count)? = (a as u8, b != 0, c);
            p.channel_count += 1;
        }
        75 if s.kind == 2 => {
            *p.commands.get_mut(p.command_count)? = Command {
                id: (a.try_into().ok()?, b.try_into().ok()?),
                requires: (c as u16).to_le_bytes(),
                antenna: d != 0,
                ..Command::EMPTY
            };
            p.command_count += 1;
        }
        76 => {
            let cmd = p.commands.get_mut(p.command_count.checked_sub(1)?)?;
            cmd.bytes
                .get_mut(cmd.len..cmd.len + 4)?
                .copy_from_slice(&(a as u32).to_le_bytes());
            cmd.len += 4;
        }
        77 if p.name_len > 0
            && match s.kind {
                1 => {
                    s.attached
                        && p.write_count > 0
                        && p.bank_len > 64
                        && p.tuned == 8191
                        && p.channel_count == 13
                        && p.channels()
                            .iter()
                            .enumerate()
                            .all(|(i, ch)| ch.0 as usize == i + 1)
                }
                _ => {
                    p.firmware().ends_with(b".ucode")
                        && p.channel_count == 51
                        && p.command_count > 0
                        && p.commands().iter().all(|c| c.len > 0)
                }
            } =>
        {
            s.ready = true
        }
        _ => return None,
    }
    Some(0)
}
