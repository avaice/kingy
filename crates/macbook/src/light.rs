// 明るさの段階と、Haswell の GPU の画面のバックライト（PWM）のレジスタの読み方

pub const LEVELS: u32 = 16;

// 段階を change だけ変えた値。min は一番暗いときの段階
pub fn step(value: u32, max: u32, change: isize, min: u32) -> u32 {
    let (wide, levels) = (value.min(max) as u64, LEVELS as u64);
    let level = ((wide * levels + max as u64 / 2) / max.max(1) as u64) as i64;
    let next = (level + change as i64).clamp(min as i64, levels as i64) as u64;
    (max as u64 * next / levels) as u32
}

pub const ENABLE: u32 = 1 << 31;
pub const OVERRIDE: u32 = 1 << 30; // PCH のレジスタの値で光らせる（0 なら CPU 側のレジスタの値）
const VALUE: u32 = 0xFFFF;

// ファームウェアが設定した、バックライトのレジスタ
#[derive(Clone, Copy)]
pub struct Pwm {
    pub pch_control: u32,
    pub pch_data: u32, // 上位16bit = 最大、下位16bit = 明るさ
    pub cpu_control: u32,
    pub cpu_data: u32, // 下位16bit = 明るさ
}

impl Pwm {
    pub fn overridden(&self) -> bool {
        self.pch_control & OVERRIDE != 0
    }

    // 今の明るさと最大。バックライトを動かしていないか、値がおかしければ None
    pub fn brightness(&self) -> Option<(u32, u32)> {
        let max = self.pch_data >> 16;
        let value = if self.overridden() { self.pch_data } else { self.cpu_data } & VALUE;
        let running = self.pch_control & ENABLE != 0 && (self.overridden() || self.cpu_control & ENABLE != 0);
        (running && max >= LEVELS && value <= max).then_some((value, max))
    }

    // 明るさを value にしたときの、pch_data
    pub fn with(&self, value: u32) -> u32 {
        self.pch_data & !VALUE | value & VALUE
    }

    // change 段階変えたときの明るさ。真っ暗にはしない（一番暗くて最大の 1/16）
    pub fn stepped(&self, change: isize) -> Option<u32> {
        let (value, max) = self.brightness()?;
        let next = step(value, max, change, 1);
        // もともと一番暗い段階より暗ければ、下げるキーで明るくならないようにする
        Some(if change < 0 { next.min(value.max(1)) } else { next })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAX: u32 = 0x0AD9;

    fn overridden(value: u32) -> Pwm {
        Pwm { pch_control: ENABLE | OVERRIDE, pch_data: MAX << 16 | value, cpu_control: 0, cpu_data: 0 }
    }

    #[test]
    fn never_dark_and_never_over_the_maximum() {
        let mut value = MAX;
        for _ in 0..40 {
            value = overridden(value).stepped(-1).unwrap();
            assert!(value >= MAX / LEVELS);
        }
        assert_eq!(value, MAX / LEVELS);
        for _ in 0..40 {
            value = overridden(value).stepped(1).unwrap();
            assert!(value <= MAX);
        }
        assert_eq!(value, MAX);
    }

    #[test]
    fn every_press_moves_one_level() {
        let mut value = MAX / LEVELS;
        for level in 2..=LEVELS {
            value = overridden(value).stepped(1).unwrap();
            assert_eq!(value, MAX * level / LEVELS);
        }
        for level in (1..LEVELS).rev() {
            value = overridden(value).stepped(-1).unwrap();
            assert_eq!(value, MAX * level / LEVELS);
        }
    }

    #[test]
    fn down_does_not_brighten() {
        assert_eq!(overridden(10).stepped(-1), Some(10));
        assert_eq!(overridden(0).stepped(-1), Some(1));
        assert_eq!(overridden(0).stepped(1), Some(MAX / LEVELS));
    }

    #[test]
    fn keeps_the_period() {
        assert_eq!(overridden(5).with(0x100), MAX << 16 | 0x100);
    }

    #[test]
    fn reads_the_side_in_use() {
        let cpu = Pwm { pch_control: ENABLE, pch_data: MAX << 16, cpu_control: ENABLE, cpu_data: 0xABCD_0100 };
        assert_eq!(cpu.brightness(), Some((0x100, MAX)));
        assert_eq!(overridden(7).brightness(), Some((7, MAX)));
    }

    #[test]
    fn refuses_unknown_states() {
        assert_eq!(Pwm { pch_control: 0, ..overridden(5) }.stepped(1), None);
        assert_eq!(Pwm { pch_control: ENABLE, ..overridden(5) }.stepped(1), None); // どちらも動いていない
        assert_eq!(Pwm { pch_data: 5, ..overridden(5) }.stepped(1), None); // 最大が分からない
        assert_eq!(overridden(MAX + 1).stepped(1), None);
        assert_eq!(Pwm { pch_control: !0, pch_data: !0, cpu_control: !0, cpu_data: !0 }.stepped(1), Some(0xFFFF));
    }

    #[test]
    fn key_light_can_be_off() {
        assert_eq!(step(0, 255, -1, 0), 0);
        assert_eq!(step(15, 255, -1, 0), 0);
        assert_eq!(step(0, 255, 1, 0), 15);
        assert_eq!(step(255, 255, 1, 0), 255);
    }
}
