// MacBook の内蔵キーボード。fn はブートプロトコルでは届かないので、レポートディスクリプタから場所を調べて読む。
// 届いたレポートは、ファンクションキーを印刷された機能に替えて、ブートプロトコルの形（8バイト）にする

use crate::trackpad::Reports;
#[cfg(test)]
use crate::usage::{KEYS_DOWN, KEYS_UP, SCREEN_DOWN, SCREEN_UP, START};

#[cfg(test)]
const MUTE: u8 = 0x7F;
const F1: u8 = 0x3A;
const NONE: u8 = 0;
const ROLL_OVER: u8 = 1; // 一度に押しすぎた

// レポートの中の場所（bit 単位）
#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    id: u8, // レポートの番号。0 = 番号なし
    modifiers: usize,
    keys: usize,
    fn_key: (usize, usize), // (位置, 大きさ)
}

#[derive(Clone, Copy)]
pub struct Keyboard {
    reports: Reports,
    layout: Layout,
    held: [(u8, bool); 6], // 押しているキーの Usage と、印刷された機能として押したか
}

impl Keyboard {
    #[cfg(test)]
    pub fn new(descriptor: &[u8]) -> Option<Keyboard> {
        Self::usb(descriptor, crate::trackpad::USB)
    }
    pub fn usb(descriptor: &[u8], reports: Reports) -> Option<Keyboard> {
        Some(Keyboard {
            reports,
            layout: parse_layout(descriptor, reports.0[4])?,
            held: [(NONE, false); 6],
        })
    }
    pub const fn spi(reports: Reports) -> Keyboard {
        let [modifiers, keys, at, size] = reports.0[5];
        Keyboard {
            reports,
            layout: Layout {
                id: 0,
                modifiers: modifiers as usize,
                keys: keys as usize,
                fn_key: (at as usize, size as usize),
            },
            held: [(NONE, false); 6],
        }
    }

    // 届いたレポートを、ブートプロトコルの形にする。
    // キーの役目は押したときの fn で決まり、離すまで変わらない（fn を先に離しても、別のキーを押したことにならない）
    pub fn boot_report(&mut self, data: &[u8]) -> Option<[u8; 8]> {
        let layout = self.layout;
        if layout.id != 0 && data.first() != Some(&layout.id) {
            return None;
        }
        let modifiers = *data.get(layout.modifiers / 8)?;
        let keys = data.get(layout.keys / 8..layout.keys / 8 + 6)?;
        if keys.contains(&ROLL_OVER) {
            return None;
        }
        let (at, size) = layout.fn_key;
        let fn_pressed = (at..at + size).any(|bit| data.get(bit / 8).is_some_and(|byte| byte >> (bit % 8) & 1 != 0));
        let mut held = [(NONE, false); 6];
        let mut report = [0; 8];
        for (index, &usage) in keys.iter().enumerate().filter(|(_, usage)| **usage != NONE) {
            let before = self.held.iter().find(|(key, _)| *key == usage);
            let special = before.map_or(!fn_pressed, |(_, special)| *special);
            held[index] = (usage, special);
            report[2 + index] = if special && (F1..F1 + 12).contains(&usage) {
                let i = (usage - F1) as usize;
                self.reports.0[6 + i / 4][i % 4] as u8
            } else {
                usage
            };
        }
        self.held = held;
        report[0] = modifiers;
        Some(report)
    }
}

const MODIFIERS: u32 = 0x0007_00E0;
const KEY_PAGE: u32 = 0x0007;

// Apple の fn の Usage。ページは機種によって違う
#[cfg(test)]
fn parse(descriptor: &[u8]) -> Option<Layout> {
    parse_layout(descriptor, crate::trackpad::USB.0[4])
}
fn parse_layout(descriptor: &[u8], fn_usages: [u32; 4]) -> Option<Layout> {
    let (mut page, mut size, mut count, mut id) = (0, 0, 0, 0);
    let mut usage = None; // Usage か Usage Minimum の、最初のもの
    let mut length = 0usize; // 今のレポートの、ここまでの長さ
    let (mut modifiers, mut keys, mut fn_key) = (None, None, None);
    let mut at = 0;
    while at < descriptor.len() {
        let prefix = descriptor[at];
        if prefix == 0xFE {
            return None;
        }
        let bytes = [0, 1, 2, 4][(prefix & 0b11) as usize];
        let value = descriptor
            .get(at + 1..at + 1 + bytes)?
            .iter()
            .rev()
            .fold(0u32, |value, &byte| value << 8 | byte as u32);
        at += 1 + bytes;
        match prefix & 0xFC {
            0x04 => page = value,
            0x74 => size = value as usize,
            0x94 => count = value as usize,
            0x84 => {
                id = value as u8;
                length = 8;
                (modifiers, keys, fn_key) = (None, None, None);
            }
            0x08 | 0x18 => {
                usage.get_or_insert(if bytes == 4 { value } else { page << 16 | value });
            }
            // Input
            0x80 => {
                let bits = size.checked_mul(count)?;
                let (constant, variable) = (value & 1 != 0, value & 2 != 0);
                if let Some(usage) = usage.filter(|_| !constant) {
                    if variable && usage == MODIFIERS && (size, count) == (1, 8) {
                        modifiers = Some(length);
                    } else if !variable && usage >> 16 == KEY_PAGE && size == 8 && count >= 6 {
                        keys = Some(length);
                    } else if variable && fn_usages[..3].contains(&usage) && bits > 0 {
                        fn_key = Some((length, size));
                    }
                }
                length = length.checked_add(bits)?;
            }
            _ => {}
        }
        if prefix & 0x0C == 0 {
            usage = None;
        }
        if let (Some(modifiers), Some(keys), Some(fn_key)) = (modifiers, keys, fn_key) {
            return (modifiers % 8 == 0 && keys % 8 == 0).then_some(Layout {
                id,
                modifiers,
                keys,
                fn_key,
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    // Mac の内蔵キーボードのレポートディスクリプタ（キーボードの部分）。番号の付いたレポート
    const NUMBERED: [u8; 77] = [
        0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x85, 0x01, 0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01,
        0x95, 0x08, 0x81, 0x02, 0x95, 0x01, 0x75, 0x08, 0x81, 0x01, 0x95, 0x05, 0x75, 0x01, 0x05, 0x08, 0x19, 0x01, 0x29, 0x05,
        0x91, 0x02, 0x95, 0x01, 0x75, 0x03, 0x91, 0x03, 0x95, 0x06, 0x75, 0x08, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x05, 0x07, 0x19,
        0x00, 0x29, 0xFF, 0x81, 0x00, 0x05, 0x0C, 0x75, 0x01, 0x95, 0x01, 0x09, 0xB8, 0x15, 0x00, 0x25, 0x01,
    ];
    const NUMBERED_END: [u8; 12] = [0x81, 0x02, 0x05, 0xFF, 0x09, 0x03, 0x75, 0x07, 0x95, 0x01, 0x81, 0x02];

    fn descriptor() -> [u8; 89] {
        let mut all = [0; 89];
        all[..77].copy_from_slice(&NUMBERED);
        all[77..].copy_from_slice(&NUMBERED_END);
        all
    }

    // 番号のないもの（先頭の Report ID を除く）
    fn plain() -> Keyboard {
        let all = descriptor();
        let mut short = [0; 87];
        short[..6].copy_from_slice(&all[..6]);
        short[6..].copy_from_slice(&all[8..]);
        Keyboard::new(&short).unwrap()
    }

    fn report(modifiers: u8, keys: &[u8], fn_pressed: bool) -> [u8; 10] {
        let mut data = [0; 10];
        data[0] = modifiers;
        data[2..2 + keys.len()].copy_from_slice(keys);
        data[8] = (fn_pressed as u8) << 1;
        data
    }

    #[test]
    fn finds_the_fields() {
        assert_eq!(
            parse(&descriptor()),
            Some(Layout {
                id: 1,
                modifiers: 8,
                keys: 24,
                fn_key: (73, 7)
            })
        );
        assert_eq!(
            plain().layout,
            Layout {
                id: 0,
                modifiers: 0,
                keys: 16,
                fn_key: (65, 7)
            }
        );
    }

    #[test]
    fn rejects_other_descriptors() {
        assert_eq!(parse(&NUMBERED), None); // fn がない
        for end in 0..descriptor().len() {
            assert_eq!(parse(&descriptor()[..end]), None);
        }
        assert_eq!(
            parse(&[0x75, 0xFF, 0x97, 0xFF, 0xFF, 0xFF, 0xFF, 0x81, 0x02, 0x81, 0x02]),
            None
        );
    }

    #[test]
    fn printed_functions_without_fn() {
        for (key, expected) in [
            (1, SCREEN_DOWN),
            (2, SCREEN_UP),
            (3, F1 + 2),
            (4, START),
            (5, KEYS_DOWN),
            (6, KEYS_UP),
            (7, F1 + 6),
            (8, F1 + 7),
            (9, F1 + 8),
            (10, 0x7F),
            (11, 0x81),
            (12, 0x80),
        ] {
            assert_eq!(
                plain().boot_report(&report(0, &[F1 + key - 1], false)),
                Some([0, 0, expected, 0, 0, 0, 0, 0])
            );
        }
    }

    #[test]
    fn function_keys_with_fn() {
        for usage in F1..F1 + 12 {
            assert_eq!(
                plain().boot_report(&report(4, &[usage], true)),
                Some([4, 0, usage, 0, 0, 0, 0, 0])
            );
        }
    }

    #[test]
    fn other_keys_do_not_change() {
        for fn_pressed in [false, true] {
            assert_eq!(
                plain().boot_report(&report(2, &[4, 0x28, 0x90], fn_pressed)),
                Some([2, 0, 4, 0x28, 0x90, 0, 0, 0])
            );
        }
    }

    #[test]
    fn a_held_key_keeps_its_meaning() {
        let mut keyboard = plain();
        assert_eq!(keyboard.boot_report(&report(0, &[F1 + 9], true)).unwrap()[2], F1 + 9);
        assert_eq!(keyboard.boot_report(&report(0, &[F1 + 9], false)).unwrap()[2], F1 + 9);
        assert_eq!(
            keyboard.boot_report(&report(0, &[4, F1 + 9], false)).unwrap()[2..4],
            [4, F1 + 9]
        ); // 並びが変わっても
        assert_eq!(keyboard.boot_report(&report(0, &[], false)), Some([0; 8]));
        assert_eq!(keyboard.boot_report(&report(0, &[F1 + 9], false)).unwrap()[2], MUTE);
        assert_eq!(keyboard.boot_report(&report(0, &[F1 + 9], true)).unwrap()[2], MUTE);
    }

    #[test]
    fn short_and_foreign_reports() {
        // 8バイトだけ届いても、fn のないキーボードとして使える
        assert_eq!(
            plain().boot_report(&report(0, &[4], false)[..8]),
            Some([0, 0, 4, 0, 0, 0, 0, 0])
        );
        assert_eq!(plain().boot_report(&[0; 3]), None);
        let mut keyboard = Keyboard::new(&descriptor()).unwrap();
        assert_eq!(keyboard.boot_report(&[2, 0, 0, 4, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(
            keyboard.boot_report(&[1, 0, 0, F1, 0, 0, 0, 0, 0, 2]),
            Some([0, 0, F1, 0, 0, 0, 0, 0])
        );
        assert_eq!(keyboard.boot_report(&[1, 0, 0, 1, 1, 1, 1, 1, 1, 0]), None); // 押しすぎ
    }
}
