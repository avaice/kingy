// HPET: PIT のクロックが止められている機種で、PIT の代わりに使うタイマー
use crate::{acpi, paging};
use core::ptr::{read_volatile, write_volatile};

// レジスタ（64bit のものは、32bit ずつ読み書きする）
const CAPABILITIES: usize = 0x00;
const PERIOD: usize = 0x04; // 1 回進むのにかかる時間（フェムト秒 = 1e-15 秒）
const CONFIG: usize = 0x10;
const COUNTER: usize = 0xF0;
const TIMER0: usize = 0x100;
const COMPARATOR0: usize = 0x108;
const SIZE: usize = 0x400;

const LEGACY_CAPABLE: u32 = 1 << 15;
const ENABLE: u32 = 1 << 0;
const LEGACY: u32 = 1 << 1; // タイマー 0 を、PIT と同じ IRQ0 につなぐ

// タイマー 0 の設定
const LEVEL: u32 = 1 << 1;
const INTERRUPT: u32 = 1 << 2;
const PERIODIC: u32 = 1 << 3;
const PERIODIC_CAPABLE: u32 = 1 << 4;
const SET_VALUE: u32 = 1 << 6; // 次に COMPARATOR0 に書くものを、鳴らす時刻にする。そのあとに書いたものは、間隔になる
const NARROW: u32 = 1 << 8;    // 32bit で数える

const MAX_PERIOD: u32 = 100_000_000; // 規格の上限（10MHz より遅いものはない）

pub struct Hpet {
    regs: usize,
    period: u64,
    interval: u32, // start で決めた間隔
}

impl Hpet {
    // 1 秒に hz 回、IRQ0 を鳴らす。HPET がないか、動かなければ None
    pub fn start(hz: u32) -> Option<Hpet> {
        let regs = paging::map_mmio(usize::try_from(acpi::hpet()?).ok()?, SIZE)?;
        let read = |reg: usize| unsafe { read_volatile((regs + reg) as *const u32) };
        let period = read(PERIOD);
        let capable = read(CAPABILITIES) & LEGACY_CAPABLE != 0 && read(TIMER0) & PERIODIC_CAPABLE != 0;
        if !capable || !(1..=MAX_PERIOD).contains(&period) {
            return None;
        }
        let interval = (1_000_000_000_000_000 / hz as u64 / period as u64) as u32;
        let hpet = Hpet { regs, period: period as u64, interval };
        hpet.set_period(1);
        (0..100_000).any(|_| hpet.count() != 0).then_some(hpet)
    }

    // start で決めた間隔の times 倍ごとに鳴らす
    pub fn set_period(&self, times: u32) {
        let interval = self.interval.saturating_mul(times);
        self.write(CONFIG, self.read(CONFIG) & !(ENABLE | LEGACY));
        self.write(COUNTER, 0);
        self.write(COUNTER + 4, 0);
        self.write(TIMER0, self.read(TIMER0) & !LEVEL | INTERRUPT | PERIODIC | SET_VALUE | NARROW);
        self.write(COMPARATOR0, interval);
        self.write(COMPARATOR0, interval);
        self.write(CONFIG, self.read(CONFIG) | ENABLE | LEGACY);
    }

    fn read(&self, reg: usize) -> u32 {
        unsafe { read_volatile((self.regs + reg) as *const u32) }
    }

    fn write(&self, reg: usize, value: u32) {
        unsafe { write_volatile((self.regs + reg) as *mut u32, value) }
    }

    fn count(&self) -> u32 {
        self.read(COUNTER)
    }

    // us マイクロ秒待つ（1 秒まで）
    pub fn wait(&self, us: u64) {
        let ticks = (us * 1_000_000_000).div_ceil(self.period) as u32;
        let start = self.count();
        while self.count().wrapping_sub(start) <= ticks {
            core::hint::spin_loop();
        }
    }
}
