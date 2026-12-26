// PIT のクロックがなく、深い省電力状態で HPET も止まり得る機器用。
// 省電力状態でも動くローカル APIC タイマー（ARAT）を ACPI の PM タイマーで測る。
use crate::{acpi, cpu::__cpuid, entropy::rdtsc, io::inl, paging, pic};
use core::ptr::{read_volatile, write_volatile};

const TSC_MSR_APIC: u32 = 1 << 4 | 1 << 5 | 1 << 9;
const ARAT: u32 = 1 << 2;
const APIC_BASE: u32 = 0x1B;
const PRIORITY: usize = 0x80;
const EOI: usize = 0xB0;
const SPURIOUS: usize = 0xF0;
const TIMER: usize = 0x320;
const LINT0: usize = 0x350;
const INITIAL: usize = 0x380;
const CURRENT: usize = 0x390;
const DIVIDE: usize = 0x3E0;
const MASKED: u32 = 1 << 16;
const PERIODIC: u32 = 1 << 17;
const VECTOR: u32 = 32;
const PM_HZ: u64 = 3_579_545;

pub struct Local {
    base: usize,
    interval: u32, // 1ms の間に数える数
}

impl Local {
    fn read(&self, reg: usize) -> u32 {
        unsafe { read_volatile((self.base + reg) as *const u32) }
    }

    fn write(&self, reg: usize, value: u32) {
        unsafe { write_volatile((self.base + reg) as *mut u32, value) }
    }

    // 起動時、割り込みを許可する前に呼ぶ。TSC の周波数も一緒に求める。
    pub fn start(hz: u32) -> Option<(Self, u64)> {
        if __cpuid(0).eax < 6 || __cpuid(6).eax & ARAT == 0 || __cpuid(1).edx & TSC_MSR_APIC != TSC_MSR_APIC {
            return None;
        }
        let port = acpi::pm_timer()?;
        let (base, high): (u32, u32);
        unsafe { core::arch::asm!("rdmsr", in("ecx") APIC_BASE, out("eax") base, out("edx") high, options(nostack)) };
        if high != 0 || base & 0xC00 != 0x800 {
            return None; // 無効か x2APIC
        }
        let mut apic = Local { base: paging::map_mmio((base & 0xFFFF_F000) as usize, 4096)?, interval: 0 };
        let svr = apic.read(SPURIOUS);
        apic.write(TIMER, MASKED | VECTOR);
        if svr & 0x100 == 0 {
            apic.write(SPURIOUS, svr | 0x1FF);
        }
        apic.write(DIVIDE, 3); // 16 分周
        apic.write(INITIAL, u32::MAX);
        let measured = apic.measure(port, hz);
        apic.write(INITIAL, 0);
        let Some((interval, tsc)) = measured else {
            apic.write(SPURIOUS, svr);
            return None;
        };
        if svr & 0x100 == 0 {
            apic.write(LINT0, 7 << 8); // キーボードなどの PIC 割り込みを通す
        }
        pic::mask_timer();
        apic.write(PRIORITY, 0);
        apic.write(TIMER, PERIODIC | VECTOR);
        apic.interval = interval;
        apic.set_period(1);
        Some((apic, tsc))
    }

    // ms ミリ秒ごとに鳴らす
    pub fn set_period(&self, ms: u32) {
        self.write(INITIAL, self.interval.saturating_mul(ms));
    }

    fn measure(&self, port: u16, hz: u32) -> Option<(u32, u64)> {
        let pm = || unsafe { inl(port) };
        let start = pm();
        let count = self.read(CURRENT);
        let tsc = rdtsc();
        for _ in 0..1_000_000 {
            let elapsed = (pm().wrapping_sub(start) & 0xFF_FFFF) as u64;
            if elapsed >= PM_HZ / 50 {
                let cycles = count.checked_sub(self.read(CURRENT))? as u64;
                let ticks = rdtsc().wrapping_sub(tsc);
                let interval = u32::try_from(cycles * PM_HZ / elapsed / hz as u64).ok()?;
                let freq = ticks.checked_mul(PM_HZ)? / elapsed;
                return (elapsed <= PM_HZ / 4 && interval > 0 && freq >= 1_000_000).then_some((interval, freq));
            }
            core::hint::spin_loop();
        }
        None
    }

    // BIOS は EOI を書かないので、止める前に届いていた分も BIOS に渡さない（start で受け取る）
    pub fn stop(&self) {
        self.write(PRIORITY, VECTOR);
        self.write(TIMER, MASKED | VECTOR);
        self.write(INITIAL, 0);
    }

    pub fn end_of_interrupt(&self) {
        self.write(EOI, 0);
    }
}
