// MacBook（2012〜2014 年の USB 接続のもの）の内蔵トラックパッドが、指ごとの位置を送るときの形式
//   先頭 30 バイト（15 バイト目が押し込み）のあとに、指1本につき 28 バイトが続く。値は符号つき 16bit のリトルエンディアン
use touchpad::{Finger, Frame, MAX_FINGERS, Size};

#[derive(Clone, Copy)]
pub struct Reports(pub [[u32; 4]; 9]);
impl Reports {
    pub const EMPTY: Self = Self([[0; 4]; 9]);
    pub fn valid(&self) -> bool {
        let [header, stride, pressed, count] = self.0[0];
        let [x, y, touch, factor] = self.0[1];
        (1..=255).contains(&header)
            && (2..=128).contains(&stride)
            && pressed < header
            && (count == 255 || count < header)
            && (1..=4).contains(&factor)
            && [x, y, touch].iter().all(|n| *n <= stride - 2)
            && self.0[2..4].iter().all(|&[lo, hi, size, _]| {
                (lo as i32) < (hi as i32) && lo as i32 >= -32768 && hi as i32 <= 32767 && (100..=30000).contains(&size)
            })
            && self.0[5].iter().all(|n| *n <= 512)
    }
    pub fn size(&self) -> Size {
        Size {
            width: self.0[2][2] as i32,
            height: self.0[3][2] as i32,
        }
    }
    pub fn decode(&self, data: &[u8]) -> Option<Frame> {
        if !self.valid() {
            return None;
        }
        let [header, stride, pressed, count] = self.0[0].map(|n| n as usize);
        let [x, y, touch, factor] = self.0[1].map(|n| n as usize);
        let records = data.get(header..)?;
        let n = records.len() / stride;
        if records.len() % stride != 0 || n > MAX_FINGERS || (count != 255 && data[count] as usize != n) {
            return None;
        }
        let mut frame = Frame::new(data[pressed] != 0);
        for record in records.chunks_exact(stride) {
            let word = |at: usize| i16::from_le_bytes([record[at], record[at + 1]]) as i32;
            if word(touch) <= 0 {
                continue;
            }
            let scale = |value: i32, axis: usize| {
                let [min, max, size, _] = self.0[axis].map(|n| n as i32);
                (value - min) * size / (max - min)
            };
            frame.push(Finger {
                x: scale(word(x), 2),
                y: self.size().height - scale(word(y), 3),
                size: word(touch) * factor as i32,
            });
        }
        Some(frame)
    }
}

#[cfg(test)]
pub const USB: Reports = Reports([
    [30, 28, 15, 255],
    [2, 4, 16, 2],
    [(-4750i32) as u32, 5280, 10500, 0],
    [(-150i32) as u32, 6730, 7600, 0],
    [0xff0003, 0xff000003, 0xff010003, 0],
    [8, 24, 72, 8],
    [0xa8, 0xa9, 0x3c, 0xac],
    [0xaa, 0xab, 0x40, 0x41],
    [0x42, 0x7f, 0x81, 0x80],
]);
#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    const SIZE: Size = Size {
        width: 10500,
        height: 7600,
    };
    fn decode(bytes: &[u8]) -> Option<Frame> {
        USB.decode(bytes)
    }
    use std::{vec, vec::Vec};
    use touchpad::{Gestures, Settings};

    fn record(x: i16, y: i16, touch: i16) -> [u8; 28] {
        let mut out = [0; 28];
        out[2..4].copy_from_slice(&x.to_le_bytes());
        out[4..6].copy_from_slice(&y.to_le_bytes());
        out[16..18].copy_from_slice(&touch.to_le_bytes());
        out
    }

    fn report(pressed: u8, records: &[[u8; 28]]) -> Vec<u8> {
        let mut out = vec![0xAA; 30];
        out[15] = pressed;
        out.extend(records.iter().flatten());
        out
    }

    #[test]
    fn reads_fingers_in_millimetres_from_the_far_left() {
        let frame = decode(&report(1, &[record(-4750, 6730, 200), record(5280, -150, 100)])).unwrap();
        assert!(frame.pressed);
        assert_eq!(
            frame.fingers(),
            [
                Finger { x: 0, y: 0, size: 400 },
                Finger {
                    x: 10_500,
                    y: 7_600,
                    size: 200
                }
            ]
        );
    }

    #[test]
    fn skips_lifted_records_and_reads_an_empty_pad() {
        let frame = decode(&report(0, &[record(0, 0, 0), record(265, 3290, 150)])).unwrap();
        assert!(!frame.pressed);
        assert_eq!(
            frame.fingers(),
            [Finger {
                x: 5250,
                y: 3800,
                size: 300
            }]
        );
        assert_eq!(decode(&report(0, &[])).unwrap().fingers(), []);
    }

    #[test]
    fn refuses_other_formats() {
        assert_eq!(decode(&[0; 8]), None); // マウスとしてのレポート
        assert_eq!(decode(&[0; 2]), None);
        assert_eq!(decode(&[]), None);
        let full = report(0, &[record(0, 0, 100); 16]);
        assert_eq!(decode(&full).unwrap().fingers().len(), 16);
        assert_eq!(decode(&full[..full.len() - 1]), None);
        assert_eq!(decode(&report(0, &[record(0, 0, 100); 17])), None);
    }

    #[test]
    fn survives_any_values() {
        for value in [i16::MIN, -1, 0, 1, i16::MAX] {
            let mut gestures = Gestures::new(SIZE, 2560, Settings::DEFAULT);
            let mut now = 1000;
            for i in 0..50i16 {
                let bytes = report(
                    i as u8 & 1,
                    &[
                        record(value, value.wrapping_mul(i), i16::MAX),
                        record(value.wrapping_add(i), value, 200),
                    ],
                );
                let frame = decode(&bytes).unwrap();
                now += 1;
                gestures.tick(now, &mut |_| {});
                gestures.frame(now, &frame, &mut |_| {});
            }
        }
    }
}
