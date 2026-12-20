use alloc::vec::Vec;

pub const BANK_PATH: &str = "system/media/KingyGM.kgm";
pub const BANK_LIMIT: usize = 12 * 1024 * 1024;
const PRESETS: usize = 129;
const REGION_BYTES: usize = 68;

pub struct Bank {
    presets: [usize; PRESETS + 1],
    regions: Vec<Region>,
    samples: Vec<Sample>,
    pub(crate) pcm: Vec<i16>,
}

pub(crate) struct Sample {
    pub(crate) offset: usize,
    pub(crate) count: usize,
}

pub(crate) struct Region {
    pub(crate) sample: usize,
    pub(crate) keys: (u8, u8),
    pub(crate) velocities: (u8, u8),
    pub(crate) mode: u8,
    pub(crate) exclusive: u8,
    pub(crate) fixed_key: u8,
    pub(crate) fixed_velocity: u8,
    pub(crate) pitch: i16,
    pub(crate) scale: i16,
    pub(crate) pan: f32,
    pub(crate) loop_start: u32,
    pub(crate) loop_end: u32,
    pub(crate) attack: u32,
    pub(crate) decay: u32,
    pub(crate) release: u32,
    pub(crate) delay: u32,
    pub(crate) hold: u32,
    pub(crate) sustain: f32,
    pub(crate) gain: f32,
    pub(crate) filter: f32,
    pub(crate) reverb: f32,
    pub(crate) chorus: f32,
    pub(crate) modulation: i16,
    pub(crate) vibrato: i16,
}

impl Bank {
    pub fn parse(mut data: &[u8]) -> Option<Self> {
        if data.len() > BANK_LIMIT || take(&mut data, 4)? != b"KGM1" {
            return None;
        }
        let region_count = number(&mut data)? as usize;
        let sample_count = number(&mut data)? as usize;
        if region_count > data.len() / REGION_BYTES || sample_count > data.len() / 7 {
            return None;
        }
        let mut presets = [0; PRESETS + 1];
        for index in &mut presets {
            *index = number(&mut data)? as usize;
        }
        if presets[0] != 0 || presets[PRESETS] != region_count
            || presets.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return None;
        }

        let mut regions = Vec::new();
        regions.try_reserve_exact(region_count).ok()?;
        for _ in 0..region_count {
            regions.push(Region::parse(take(&mut data, REGION_BYTES)?)?);
        }
        let mut samples = Vec::new();
        let mut pcm = Vec::new();
        samples.try_reserve_exact(sample_count).ok()?;
        // ADPCM stores two samples per byte, with one predictor per sample.
        pcm.try_reserve_exact(data.len() * 2).ok()?;
        for _ in 0..sample_count {
            let count = number(&mut data)? as usize;
            if count < 2 {
                return None;
            }
            let encoded = take(&mut data, 3 + count / 2)?;
            samples.push(Sample { offset: pcm.len(), count });
            decode(encoded, count, &mut pcm)?;
        }
        if !data.is_empty() || regions.iter().any(|region| {
            samples.get(region.sample).is_none_or(|sample| {
                region.mode != 0 && (region.loop_start >= region.loop_end || region.loop_end as usize > sample.count)
            })
        }) {
            return None;
        }
        Some(Self { presets, regions, samples, pcm })
    }

    pub(crate) fn regions(&self, program: u8, drums: bool) -> core::ops::Range<usize> {
        let index = if drums { PRESETS - 1 } else { program as usize };
        self.presets[index]..self.presets[index + 1]
    }

    pub(crate) fn region(&self, index: usize) -> &Region {
        &self.regions[index]
    }

    pub(crate) fn sample(&self, index: usize) -> &Sample {
        &self.samples[index]
    }
}

impl Region {
    fn parse(data: &[u8]) -> Option<Self> {
        let short = |at| i16::from_le_bytes([data[at], data[at + 1]]);
        let long = |at| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
        let real = |at| f32::from_bits(long(at));
        if data[3] > 127 || data[5] > 127 || !matches!(data[6], 0 | 1 | 3)
            || data[2] > data[3] || data[4] > data[5]
            || [44, 48, 52, 56, 60].into_iter().any(|at| !(0.0..=1.0).contains(&real(at)))
            || long(24) == 0 || long(28) == 0 || long(32) == 0
        {
            return None;
        }
        Some(Self {
            sample: u16::from_le_bytes([data[0], data[1]]) as usize,
            keys: (data[2], data[3]), velocities: (data[4], data[5]), mode: data[6],
            exclusive: data[7], fixed_key: data[8], fixed_velocity: data[9],
            pitch: short(10), scale: short(12), pan: f32::from(short(14)).clamp(-500.0, 500.0) / 500.0,
            loop_start: long(16), loop_end: long(20), attack: long(24), decay: long(28),
            release: long(32), delay: long(36), hold: long(40), sustain: real(44), gain: real(48),
            filter: real(52), reverb: real(56), chorus: real(60), modulation: short(64), vibrato: short(66),
        })
    }
}

fn take<'a>(data: &mut &'a [u8], count: usize) -> Option<&'a [u8]> {
    let (head, rest) = data.split_at_checked(count)?;
    *data = rest;
    Some(head)
}

fn number(data: &mut &[u8]) -> Option<u32> {
    Some(u32::from_le_bytes(take(data, 4)?.try_into().ok()?))
}

fn decode(encoded: &[u8], count: usize, pcm: &mut Vec<i16>) -> Option<()> {
    let mut predictor = i32::from(i16::from_le_bytes([encoded[0], encoded[1]]));
    let mut index = usize::from(encoded[2]);
    if index >= STEPS.len() {
        return None;
    }
    pcm.push(predictor as i16);
    for position in 0..count - 1 {
        let code = (encoded[3 + position / 2] >> (4 * (position % 2))) & 15;
        let step = STEPS[index];
        let mut delta = step >> 3;
        for bit in 0..3 {
            if code & (4 >> bit) != 0 {
                delta += step >> bit;
            }
        }
        let direction = if code & 8 == 0 { 1 } else { -1 };
        predictor = (predictor + direction * delta).clamp(-32768, 32767);
        index = (index as i32 + ADJUST[(code & 7) as usize]).clamp(0, 88) as usize;
        pcm.push(predictor as i16);
    }
    Some(())
}

const ADJUST: [i32; 8] = [-1, -1, -1, -1, 2, 4, 6, 8];
const STEPS: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41,
    45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190,
    209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724,
    796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484,
    7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818,
    18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

#[cfg(test)]
mod tests {
    use super::Bank;
    use crate::BUILTIN_BANK;

    #[test]
    fn bundled_bank_covers_gm() {
        let bank = Bank::parse(BUILTIN_BANK).expect("bundled bank");
        for program in 0..=128 {
            let drums = program == 128;
            let keys = if drums { 35..82 } else { 0..128 };
            for key in keys {
                let mut layers = [0; 128];
                for index in bank.regions(if drums { 0 } else { program }, drums) {
                    let region = bank.region(index);
                    if (region.keys.0..=region.keys.1).contains(&key) {
                        for count in &mut layers[region.velocities.0 as usize..=region.velocities.1 as usize] {
                            *count += 1;
                        }
                    }
                }
                let max_layers = crate::synth::VOICES / 32;
                assert!(layers[1..].iter().all(|&count| (1..=max_layers).contains(&count)),
                        "program {program}, key {key}");
            }
        }
    }
}
