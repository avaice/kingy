// スキャンコードを文字にする（shared/keyboard.rs・keymap.rs）
use kingy::keyboard::{JIS, Key, Keyboard};

// code を、そのままと Shift を押しながらで打った文字
fn typed(code: u8, layout: u16) -> [Option<Key>; 2] {
    let mut keyboard = Keyboard::new();
    let mut press = |code: u8| keyboard.process(layout | u16::from(code));
    let normal = press(code);
    press(0x2A);
    [normal, press(code)]
}

fn characters(codes: &[u8], layout: u16) -> [String; 2] {
    [0, 1].map(|i| {
        codes.iter().map(|&code| match typed(code, layout)[i] {
            Some(Key::Character(c)) => c as char,
            key => panic!("{code:#x}: {key:?}"),
        }).collect()
    })
}

// 数字の段から順に、記号の変わるキー
const KEYS: [u8; 23] = [
    0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, // 1〜0 - ^
    0x1A, 0x1B, 0x27, 0x28, 0x2B, 0x33, 0x34, 0x35, 0x1E, 0x2C, 0x39,
];

#[test]
fn us_layout() {
    assert_eq!(characters(&KEYS, 0), ["1234567890-=[];'\\,./az ", "!@#$%^&*()_+{}:\"|<>?AZ "]);
    assert_eq!(characters(&[0x29], 0), ["`", "~"]);
    assert_eq!(typed(0x73, 0), [None, None]);
}

#[test]
fn jis_layout() {
    assert_eq!(characters(&KEYS, JIS), ["1234567890-^@[;:],./az ", "!\"#$%&'()0=~`{+*}<>?AZ "]);
    assert_eq!(characters(&[0x73, 0x7D], JIS), ["\\\\", "_|"]);
    assert_eq!(typed(0x29, JIS), [Some(Key::Kana(None)); 2]); // 半角/全角
}

#[test]
fn jis_layout_keeps_other_keys() {
    let mut keyboard = Keyboard::new();
    let mut press = |code: u8| keyboard.process(JIS | u16::from(code));
    assert_eq!(press(0xE0), None);
    assert_eq!(press(0x48), Some(Key::Up));
    assert_eq!(press(0x1C), Some(Key::Enter));
    assert_eq!(press(0x1D), None);
    assert!(keyboard.ctrl_pressed());
}
