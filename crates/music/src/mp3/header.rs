//! フレームの先頭の 4 byte
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub lsf: bool,         // MPEG-2・2.5（1 フレームが 1 グラニュール）
    pub rate_index: usize, // tables.rs の周波数の番号
    pub rate: u32,
    pub channels: usize,
    pub mid_side: bool,
    pub intensity: bool,
    pub crc: bool,
    pub size: usize, // 次のフレームまでの byte 数
}

impl Header {
    /// Layer III のフレームでなければ None。free は、ビットレートの書かれていないフレームの大きさ（分からなければ 0）
    pub fn parse(data: &[u8], free: usize) -> Option<Self> {
        const RATES: [u32; 3] = [44_100, 48_000, 32_000];
        const KBPS: [[usize; 14]; 2] = [
            [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320],
            [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
        ];
        let &[sync, b, c, d, ..] = data else { return None };
        let version = b >> 3 & 3; // 0 = 2.5、2 = 2、3 = 1
        let (bitrate, rate, emphasis) = (c as usize >> 4, c as usize >> 2 & 3, d & 3);
        if sync != 0xFF || b & 0xE6 != 0xE2 || version == 1 || bitrate == 15 || rate == 3 || emphasis == 2 {
            return None;
        }
        if bitrate == 0 && free == 0 {
            return None;
        }
        let shift = [2, 0, 1, 0][version as usize];
        let lsf = shift > 0;
        let hz = RATES[rate] >> shift;
        let padding = c as usize >> 1 & 1;
        let joint = d >> 6 == 1;
        let size = match bitrate {
            0 => free,
            _ => (if lsf { 72_000 } else { 144_000 }) * KBPS[lsf as usize][bitrate - 1] / hz as usize,
        };
        Some(Self {
            lsf,
            rate_index: rate + 3 * shift,
            rate: hz,
            channels: if d >> 6 == 3 { 1 } else { 2 },
            mid_side: joint && d & 0x20 != 0,
            intensity: joint && d & 0x10 != 0,
            crc: b & 1 == 0,
            size: size + padding,
        })
    }

    /// 1 フレームのサンプル数
    pub fn samples(&self) -> usize {
        if self.lsf { 576 } else { 1152 }
    }

    /// side information の大きさ
    pub fn side_size(&self) -> usize {
        match (self.lsf, self.channels) {
            (false, 2) => 32,
            (true, 1) => 9,
            _ => 17,
        }
    }

    /// 音のデータが始まる位置
    pub fn data_start(&self) -> usize {
        4 + 2 * self.crc as usize + self.side_size()
    }
}
