// SMC（Mac の電源・ファン・キーボードバックライトなどを受け持つ小さなコンピューター）とのやりとり

pub const DATA: u16 = 0x300;
pub const COMMAND: u16 = 0x304; // 読むと状態

const READY: u8 = 1;  // 読める値がある
const CLOSED: u8 = 2; // 書いても受け取らない
const BUSY: u8 = 4;   // 命令の途中

const READ: u8 = 0x10;
const WRITE: u8 = 0x11;
const KEY_TYPE: u8 = 0x13;

const TRIES: usize = 1000; // 1回に待つ上限は TRIES × pause

pub trait Port {
    fn read(&mut self, port: u16) -> u8;
    fn write(&mut self, port: u16, value: u8);
    fn pause(&mut self); // 10 マイクロ秒
}

fn wait(port: &mut impl Port, mask: u8, value: u8) -> Option<()> {
    for _ in 0..TRIES {
        if port.read(COMMAND) & mask == value {
            return Some(());
        }
        port.pause();
    }
    None
}

fn command(port: &mut impl Port, value: u8) -> Option<()> {
    wait(port, CLOSED, 0)?;
    port.write(COMMAND, value);
    Some(())
}

fn send(port: &mut impl Port, value: u8) -> Option<()> {
    wait(port, CLOSED, 0)?;
    wait(port, BUSY, BUSY)?; // CLOSED が消えたあとで、別に確かめる
    port.write(DATA, value);
    Some(())
}

fn begin(port: &mut impl Port, value: u8, key: &[u8; 4], length: usize) -> Option<()> {
    if wait(port, BUSY, 0).is_none() {
        command(port, READ)?; // 前の命令の途中で止まっている。新しい命令で終わらせる
        wait(port, BUSY, 0)?;
    }
    command(port, value)?;
    for &byte in key {
        send(port, byte)?;
    }
    send(port, length as u8)
}

// key の値の大きさ。key がなければ None
pub fn size(port: &mut impl Port, key: &[u8; 4]) -> Option<usize> {
    let mut info = [0; 6]; // 大きさ、種類4文字、性質
    begin(port, KEY_TYPE, key, info.len())?;
    for byte in &mut info {
        wait(port, READY | BUSY, READY | BUSY)?;
        *byte = port.read(DATA);
    }
    for _ in 0..16 {
        port.pause();
        if port.read(COMMAND) & READY == 0 {
            break;
        }
        port.read(DATA);
    }
    wait(port, BUSY, 0)?;
    Some(info[0] as usize)
}

pub fn write(port: &mut impl Port, key: &[u8; 4], data: &[u8]) -> Option<()> {
    begin(port, WRITE, key, data.len())?;
    for &byte in data {
        send(port, byte)?;
    }
    wait(port, BUSY, 0)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    // 書かれるたびに少しの間 CLOSED になる、にせものの SMC。LKSB だけを持つ
    #[derive(Default)]
    struct Fake {
        command: u8,
        input: Vec<u8>,
        output: Vec<u8>,
        closed: u8,
        busy: bool,
        stuck: bool,
        absent: bool,
        light: Option<[u8; 2]>,
        pauses: usize,
    }

    impl Port for Fake {
        fn read(&mut self, port: u16) -> u8 {
            if self.absent {
                return 0xFF;
            }
            if port == DATA {
                assert!(!self.output.is_empty());
                let byte = self.output.remove(0);
                self.busy = !self.output.is_empty();
                return byte;
            }
            if self.closed > 0 {
                self.closed -= 1;
                return CLOSED | BUSY;
            }
            (self.busy as u8 * BUSY) | (!self.output.is_empty()) as u8 * READY
        }

        fn write(&mut self, port: u16, value: u8) {
            assert!(!self.absent && self.closed == 0);
            if port == COMMAND {
                if self.stuck {
                    (self.stuck, self.busy) = (false, false);
                    return;
                }
                (self.command, self.busy) = (value, true);
                self.input.clear();
            } else {
                assert!(self.busy);
                self.input.push(value);
                let known = self.input.starts_with(b"LKSB");
                if self.command == KEY_TYPE && self.input.len() == 5 {
                    if known {
                        self.output = b"\x02{lkb\x40".to_vec();
                    } else {
                        self.busy = false;
                    }
                }
                if self.command == WRITE && self.input.len() == 5 + self.input.get(4).copied().unwrap_or(9) as usize {
                    self.light = Some([self.input[5], self.input[6]]);
                    self.busy = false;
                }
            }
            self.closed = 3;
        }

        fn pause(&mut self) {
            self.pauses += 1;
        }
    }

    #[test]
    fn finds_and_sets_the_key_light() {
        let mut smc = Fake::default();
        assert_eq!(size(&mut smc, b"LKSB"), Some(2));
        assert_eq!(write(&mut smc, b"LKSB", &[0x80, 0]), Some(()));
        assert_eq!(smc.light, Some([0x80, 0]));
    }

    #[test]
    fn a_missing_key_is_none() {
        assert_eq!(size(&mut Fake::default(), b"NONE"), None);
    }

    #[test]
    fn recovers_from_a_stuck_command() {
        let mut smc = Fake { busy: true, stuck: true, ..Fake::default() };
        assert_eq!(write(&mut smc, b"LKSB", &[1, 0]), Some(()));
        assert_eq!(smc.light, Some([1, 0]));
    }

    #[test]
    fn gives_up_without_an_smc() {
        let mut smc = Fake { absent: true, ..Fake::default() };
        assert_eq!(size(&mut smc, b"LKSB"), None);
        assert!(smc.pauses <= 2 * TRIES);
    }
}
