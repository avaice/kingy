use alloc::vec::Vec;

pub const BANK_PATH: &str = "system/media/KingyGM.kgm";
pub const BANK_LIMIT: usize = 16 * 1024 * 1024;
const PROGRAMS: usize = 128;
const REGION_BYTES: usize = 70;
const FILTER_BYTES: usize = 26;

pub struct Bank {
    // 楽器128種、続けてドラムキットの順に並ぶ。
    presets: Vec<usize>,
    kits: Vec<u8>,
    filters: Vec<Filter>,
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
    pub(crate) brightness: f32,
    pub(crate) filter: usize,
    pub(crate) reverb: f32,
    pub(crate) chorus: f32,
    pub(crate) modulation: i16,
    pub(crate) vibrato: i16,
}

/// レゾナンスのあるローパスフィルターと、その動き。時間は1フレームあたりの変化量で持つ。
pub(crate) struct Filter {
    pub(crate) cutoff: i16,    // セント。0 は 8.18Hz
    pub(crate) resonance: i16, // 0.1dB 単位
    pub(crate) depth: i16,     // セント
    pub(crate) moving: bool,
    pub(crate) attack: f32,
    pub(crate) peak: f32, // 立ち上がりと保持を合わせた長さ
    pub(crate) decay: f32,
    pub(crate) release: f32,
    pub(crate) sustain: f32,
}

impl Bank {
    pub fn parse(mut data: &[u8]) -> Option<Self> {
        if data.len() > BANK_LIMIT || take(&mut data, 4)? != b"KGM2" {
            return None;
        }
        let region_count = number(&mut data)? as usize;
        let sample_count = number(&mut data)? as usize;
        let filter_count = number(&mut data)? as usize;
        let kit_count = number(&mut data)? as usize;
        if region_count > data.len() / REGION_BYTES || sample_count > data.len() / 7
            || filter_count > data.len() / FILTER_BYTES || !(1..=PROGRAMS).contains(&kit_count)
        {
            return None;
        }
        let kits = take(&mut data, kit_count)?.to_vec();
        let mut presets = Vec::new();
        for _ in 0..=PROGRAMS + kit_count {
            presets.push(number(&mut data)? as usize);
        }
        if presets[0] != 0 || presets[PROGRAMS + kit_count] != region_count || kits[0] != 0
            || presets.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return None;
        }

        let mut filters = Vec::new();
        filters.try_reserve_exact(filter_count).ok()?;
        for _ in 0..filter_count {
            filters.push(Filter::parse(take(&mut data, FILTER_BYTES)?)?);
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
            region.filter >= filters.len() || samples.get(region.sample).is_none_or(|sample| {
                region.mode != 0 && (region.loop_start >= region.loop_end || region.loop_end as usize > sample.count)
            })
        }) {
            return None;
        }
        Some(Self { presets, kits, filters, regions, samples, pcm })
    }

    pub(crate) fn regions(&self, program: u8) -> core::ops::Range<usize> {
        self.preset(usize::from(program))
    }

    /// ドラムキットの音。キットがなければ同じ系統（8番ごと）の先頭、それもなければ標準のキットを使う。
    pub(crate) fn drums(&self, program: u8) -> core::ops::Range<usize> {
        let find = |number| self.kits.iter().position(|&kit| kit == number);
        self.preset(PROGRAMS + find(program).or_else(|| find(program & !7)).unwrap_or(0))
    }

    fn preset(&self, index: usize) -> core::ops::Range<usize> {
        self.presets[index]..self.presets[index + 1]
    }

    pub(crate) fn filter(&self, index: usize) -> &Filter {
        &self.filters[index]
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
            || [44, 52, 56, 60].into_iter().any(|at| !(0.0..=1.0).contains(&real(at)))
            || !(0.0..=4.0).contains(&real(48))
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
            brightness: real(52), reverb: real(56), chorus: real(60),
            modulation: short(64), vibrato: short(66), filter: u16::from_le_bytes([data[68], data[69]]) as usize,
        })
    }
}

impl Filter {
    fn parse(data: &[u8]) -> Option<Self> {
        let short = |at| i16::from_le_bytes([data[at], data[at + 1]]);
        let long = |at| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
        let (attack, hold, decay, release) = (long(6), long(10), long(14), long(18));
        let sustain = f32::from_bits(long(22));
        if attack == 0 || decay == 0 || release == 0 || !(0.0..=1.0).contains(&sustain) {
            return None;
        }
        let (resonance, depth) = (short(2), short(4));
        Some(Self {
            cutoff: short(0), resonance, depth, moving: resonance != 0 || depth != 0,
            attack: 1.0 / attack as f32, peak: attack as f32 + hold as f32, decay: 1.0 / decay as f32,
            release: 1.0 / release as f32, sustain,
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
    let mut advance = |code: u8| {
        let (delta, next) = DECODER[index][usize::from(code)];
        predictor = (predictor + delta).clamp(-32768, 32767);
        index = usize::from(next);
        predictor as i16
    };
    let (pairs, rest) = encoded[3..].split_at((count - 1) / 2);
    pcm.extend(pairs.iter().flat_map(|&byte| [advance(byte & 15), advance(byte >> 4)]));
    if let [byte] = rest {
        pcm.push(advance(byte & 15));
    }
    Some(())
}

/// 符号ごとの、値の変化量と次の位置。
const DECODER: [[(i32, u8); 16]; STEPS.len()] = {
    let mut table = [[(0, 0); 16]; STEPS.len()];
    let mut index = 0;
    while index < STEPS.len() {
        let mut code = 0;
        while code < 16 {
            let step = STEPS[index];
            let mut delta = step >> 3;
            let mut bit = 0;
            while bit < 3 {
                if code & (4 >> bit) != 0 {
                    delta += step >> bit;
                }
                bit += 1;
            }
            let next = index as i32 + ADJUST[code & 7];
            let last = STEPS.len() as i32 - 1;
            let next = if next < 0 { 0 } else if next > last { last } else { next };
            table[index][code] = (if code & 8 == 0 { delta } else { -delta }, next as u8);
            code += 1;
        }
        index += 1;
    }
    table
};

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
        let kits = bank.kits.iter().map(|&kit| (kit, true));
        for (program, drums) in (0..128).map(|program| (program, false)).chain(kits) {
            let keys = if drums { 35..82 } else { 0..128 };
            for key in keys {
                let mut layers = [0; 128];
                for index in if drums { bank.drums(program) } else { bank.regions(program) } {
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
