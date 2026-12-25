// MacBook（2012〜2014 年の USB 接続のもの）の内蔵トラックパッドが、指ごとの位置を送るときの形式
//   先頭 30 バイト（15 バイト目が押し込み）のあとに、指1本につき 28 バイトが続く。値は符号つき 16bit のリトルエンディアン
use touchpad::{Finger, Frame, Size, MAX_FINGERS};

pub const ENDPOINT: u8 = 0x81; // 指の位置が届く口

// 形式の切り替え: インターフェース 0 の Feature レポート（番号 0、8 バイト）の先頭を書き換える
pub const FEATURE: u16 = 0x0300;
pub const FEATURE_SIZE: usize = 8;
pub const FINGERS: u8 = 0x01;
pub const MOUSE: u8 = 0x08;


const HEADER: usize = 30;
const PRESSED: usize = 15;
const FINGER: usize = 28;

// 指の記録の中の場所
const X: usize = 2;
const Y: usize = 4;
const TOUCH: usize = 16; // 触れている所の長いほうの径。0 なら離れている

// 届く値の範囲（y は奥が大きい）と、パッドの大きさ（MacBook Pro 13" Retina）
const X_RANGE: (i32, i32) = (-4750, 5280);
const Y_RANGE: (i32, i32) = (-150, 6730);
pub const SIZE: Size = Size { width: 10_500, height: 7_600 };

fn scale(value: i32, (min, max): (i32, i32), size: i32) -> i32 {
    (value - min) * size / (max - min)
}

// 届いたレポートを読む。この形式でなければ None
pub fn decode(data: &[u8]) -> Option<Frame> {
    let records = data.get(HEADER..)?;
    if records.len() % FINGER != 0 || records.len() / FINGER > MAX_FINGERS {
        return None;
    }
    let mut frame = Frame::new(data[PRESSED] != 0);
    for record in records.chunks_exact(FINGER) {
        let word = |at: usize| i16::from_le_bytes([record[at], record[at + 1]]) as i32;
        if word(TOUCH) <= 0 {
            continue;
        }
        frame.push(Finger {
            x: scale(word(X), X_RANGE, SIZE.width),
            y: SIZE.height - scale(word(Y), Y_RANGE, SIZE.height),
            size: word(TOUCH) * 2,
        });
    }
    Some(frame)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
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
        assert_eq!(frame.fingers(), [Finger { x: 0, y: 0, size: 400 }, Finger { x: 10_500, y: 7_600, size: 200 }]);
    }

    #[test]
    fn skips_lifted_records_and_reads_an_empty_pad() {
        let frame = decode(&report(0, &[record(0, 0, 0), record(265, 3290, 150)])).unwrap();
        assert!(!frame.pressed);
        assert_eq!(frame.fingers(), [Finger { x: 5250, y: 3800, size: 300 }]);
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
                let bytes = report(i as u8 & 1, &[record(value, value.wrapping_mul(i), i16::MAX), record(value.wrapping_add(i), value, 200)]);
                let frame = decode(&bytes).unwrap();
                now += 1;
                gestures.tick(now, &mut |_| {});
                gestures.frame(now, &frame, &mut |_| {});
            }
        }
    }
}
