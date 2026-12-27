// driverhost とカーネルで同じ形式を検査する。固定長の数値列だけを受け取る。
pub const SLOTS: usize = 8;
pub const LIMIT: usize = 65536;
pub const WORDS: usize = 20;
pub const SIZE: usize = WORDS * 2;
pub const POINTER: u16 = 5;
pub const MOUSE: u16 = 1;
pub const GAIN: u16 = 2;
pub const BACKLIGHT: u16 = 3;
pub const SCAN: u16 = 4;
pub const EMPTY: u8 = b'-';
pub const INITIAL: [u8; 4] = *b"---0"; // 使用中、前の版、次に試す版、実行状態
pub fn valid_state(s: [u8; 4]) -> bool {
    s[..3].iter().all(|&b| matches!(b, b'a' | b'b' | EMPTY))
        && matches!(s[3], b'0' | b'1' | b'2' | b'3')
        && (s[0] == EMPTY || (s[0] != s[1] && s[0] != s[2]))
}

pub fn path(slot: usize, part: u8) -> [u8; 26] {
    let mut p = *b"appdata/driverhost/0s.json";
    p[19] = b'0' + slot as u8;
    p[20] = part;
    p
}
#[derive(Clone, Copy)]
pub struct Profile(pub [u16; WORDS]);
impl Profile {
    pub fn valid(&self) -> bool {
        let w = &self.0;
        if w[1] == 0 || w[1] == 65535 {
            return false;
        }
        match w[0] {
            POINTER => w[3] <= 255 && w[4] <= 255 && w[5] == 1,
            MOUSE => {
                // offset はレポート先頭から数える。番号があれば先頭 8 bit は使えない。
                let min = if w[4] == 0 { 0 } else { 8 };
                w[3] <= 255
                    && w[4] <= 255
                    && [5, 7, 9, 11, 13, 15].into_iter().all(|i| {
                        let bits = w[i + 1];
                        if bits == 0 {
                            return i >= 9 && w[i] == 0;
                        }
                        w[i] >= min
                            && (if i >= 11 { bits == 1 } else { bits <= 16 })
                            && w[i] as u32 + bits as u32 <= 512
                    })
            }
            GAIN | BACKLIGHT => {
                w[3] == 0
                    && w[19] == 1000
                    && w[3..].windows(2).all(|s| s[0] <= s[1])
                    && (w[0] == GAIN || w[4] >= 63)
            }
            SCAN => {
                (20..=300).contains(&w[3])
                    && (1000..=20000).contains(&w[4])
                    && (1..=4).contains(&w[5])
            }
            _ => false,
        }
    }
}
