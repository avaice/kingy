// チップセット（Sunrise Point-LP）の SPI コントローラ。割り込みも DMA も使わず、送りながら受け取る

// レジスタの位置
pub const SIZE: usize = 0x1000;
const CONTROL0: usize = 0x00;
const CONTROL1: usize = 0x04;
const STATUS: usize = 0x08;
const DATA: usize = 0x10;
const CLOCK: usize = 0x200;
const RESET: usize = 0x204;
const CHIP_SELECT: usize = 0x224;

const BYTES: u32 = 7;        // 1 回に 8bit
const ENABLE: u32 = 1 << 7;
const DIVIDER: u32 = 14 << 8; // 120MHz ÷ (14 + 1) = 8MHz

const WRITABLE: u32 = 1 << 2; // 送るほうの FIFO に空きがある
const READABLE: u32 = 1 << 3; // 受け取ったものがある
const BUSY: u32 = 1 << 4;
const OVERRUN: u32 = 1 << 7;

const CLOCK_ENABLE: u32 = 1 << 0;
const CLOCK_RATIO: u32 = 1 << 1 | 1 << 16; // 分数の分周は 1/1
const CLOCK_UPDATE: u32 = 1 << 31;

const RUNNING: u32 = 0b111; // コントローラと DMA のリセットを解く

const SOFTWARE: u32 = 1 << 0; // CS をこちらで上げ下げする
const HIGH: u32 = 1 << 1;     // CS を上げる（選んでいない）

const FIFO: usize = 64;
const TRIES: usize = 10_000; // 1 回のやりとりで、状態を読む回数の上限（256 バイトは約 0.26ms、1 回読むのは 1us ほど）

pub trait Registers {
    fn read(&mut self, register: usize) -> u32;
    fn write(&mut self, register: usize, value: u32);
}

pub fn start(registers: &mut impl Registers) {
    registers.write(RESET, 0);
    registers.write(RESET, RUNNING);
    registers.write(CLOCK, CLOCK_RATIO | CLOCK_UPDATE);
    registers.write(CLOCK, CLOCK_RATIO | CLOCK_UPDATE | CLOCK_ENABLE);
    registers.write(CHIP_SELECT, SOFTWARE | HIGH);
    registers.write(CONTROL0, 0);
    registers.write(CONTROL1, 0); // 待っている間のクロックは低く、最初の変化で読む
    registers.write(CONTROL0, BYTES | DIVIDER | ENABLE);
}

pub fn select(registers: &mut impl Registers, selected: bool) {
    registers.write(CHIP_SELECT, if selected { SOFTWARE } else { SOFTWARE | HIGH });
}

// send を送りながら、同じ数だけ received に受け取る。send が短ければ、残りは 0 を送る
pub fn transfer(registers: &mut impl Registers, send: &[u8], received: &mut [u8]) -> Option<()> {
    // 前の残りを捨てる。FIFO の段数より多ければ、レジスタを正しく読めていない
    let mut left = FIFO;
    while registers.read(STATUS) & READABLE != 0 {
        left = left.checked_sub(1)?;
        registers.read(DATA);
    }
    registers.write(STATUS, OVERRUN); // 1 を書くと消える
    let (mut sent, mut got) = (0, 0);
    for _ in 0..TRIES {
        let status = registers.read(STATUS);
        if status & READABLE != 0 {
            received[got] = registers.read(DATA) as u8;
            got += 1;
        }
        // 受け取るほうの FIFO があふれないよう、送りすぎない
        if status & WRITABLE != 0 && sent < received.len() && sent < got + FIFO - 1 {
            registers.write(DATA, send.get(sent).copied().unwrap_or(0) as u32);
            sent += 1;
        }
        if got == received.len() {
            return (registers.read(STATUS) & (OVERRUN | BUSY) == 0).then_some(());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::{collections::VecDeque, vec, vec::Vec};

    // つないだ機器が、受け取ったものに 1 を足して返すコントローラ
    #[derive(Default)]
    struct Fake {
        fifo: VecDeque<u8>,
        waiting: VecDeque<u8>,
        seen: Vec<u8>,
        set: std::collections::BTreeMap<usize, u32>,
        overrun: bool,
        stuck: bool,
        gone: bool, // どのレジスタも 1 で埋まって読める
    }

    impl Registers for Fake {
        fn read(&mut self, register: usize) -> u32 {
            if self.gone {
                return u32::MAX;
            }
            match register {
                STATUS => {
                    if let Some(byte) = self.waiting.pop_front().filter(|_| !self.stuck) {
                        self.overrun |= self.fifo.len() == FIFO;
                        self.fifo.push_back(byte.wrapping_add(1));
                    }
                    let mut status = if self.waiting.len() < FIFO { WRITABLE } else { 0 };
                    status |= if self.fifo.is_empty() { 0 } else { READABLE };
                    status | if self.overrun { OVERRUN } else { 0 }
                }
                DATA => self.fifo.pop_front().unwrap() as u32,
                _ => self.set[&register],
            }
        }

        fn write(&mut self, register: usize, value: u32) {
            match register {
                DATA => {
                    assert!(self.set[&CONTROL0] & ENABLE != 0);
                    self.waiting.push_back(value as u8);
                    self.seen.push(value as u8);
                }
                STATUS => self.overrun &= value & OVERRUN == 0,
                _ => {
                    self.set.insert(register, value);
                }
            }
        }
    }

    fn fake() -> Fake {
        let mut fake = Fake::default();
        start(&mut fake);
        fake
    }

    #[test]
    fn starts_with_the_device_not_selected() {
        let mut fake = fake();
        assert_eq!(fake.set[&CHIP_SELECT], 0b11);
        assert_eq!(fake.set[&CONTROL0], 0x0E87);
        assert_eq!(fake.set[&CLOCK], 0x8001_0003);
        select(&mut fake, true);
        assert_eq!(fake.set[&CHIP_SELECT], 0b01);
    }

    #[test]
    fn sends_and_receives_the_same_length() {
        let mut fake = fake();
        fake.fifo.extend([9, 9]); // 前の残り
        fake.overrun = true;
        let send: Vec<u8> = (0..=255).collect();
        let mut received = vec![0; 256];
        transfer(&mut fake, &send, &mut received).unwrap();
        assert_eq!(received, send.iter().map(|byte| byte.wrapping_add(1)).collect::<Vec<_>>());
        let mut received = [0; 4];
        transfer(&mut fake, &[], &mut received).unwrap();
        assert_eq!(received, [1; 4]);
        assert_eq!(fake.seen[256..], [0; 4]);
    }

    #[test]
    fn gives_up_when_nothing_moves() {
        let mut fake = fake();
        fake.stuck = true;
        assert_eq!(transfer(&mut fake, &[1; 256], &mut [0; 256]), None);
    }

    #[test]
    fn gives_up_when_the_controller_is_gone() {
        let mut fake = fake();
        fake.fifo.extend([9; FIFO]); // いっぱいまで残っていても、捨てて続ける
        transfer(&mut fake, &[], &mut [0; 4]).unwrap();
        fake.gone = true;
        assert_eq!(transfer(&mut fake, &[], &mut [0; 4]), None);
    }
}
