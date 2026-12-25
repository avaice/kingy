#[path = "keymap.rs"]
mod keymap;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Key {
    Character(u8),
    Click { x: u64, y: u64 }, // アプリの描画領域内の論理座標
    Enter,
    Backspace,
    Delete,
    Tab,
    BackTab,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    ShiftLeft,
    ShiftRight,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    Meta, // Super（Windows キー）。カーネルが、スタートメニューのためにシェルにだけ渡す
    Kana(Option<bool>), // 日本語入力の切り替え（Some なら、入れるか切るかが決まっている）
}

// スキャンコードに足す印。JIS 配列のキーボードのもの（付いていなければ US 配列）
pub const JIS: u16 = 0x100;

pub struct Keyboard {
    left_shift: bool,
    right_shift: bool,
    left_alt: bool,
    right_alt: bool,
    ctrl: bool,

    // 矢印キーとかだと最初に0xE0がくる。2バイトで届くキーコードにも対応させるために必要
    // [TODO] 3バイト以上のキーコードもある。例えばPauseキーは0xE1 0x1D 0x45 0xE1 0x9D 0xC5の6バイト
    extended: bool,
    numpad: bool, // 最後に返したキーは、テンキーのもの
}

impl Default for Keyboard {
    fn default() -> Self {
        Self::new()
    }
}

impl Keyboard {
    pub const fn new() -> Self {
        Self {
            left_shift: false,
            right_shift: false,
            left_alt: false,
            right_alt: false,
            ctrl: false,
            extended: false,
            numpad: false,
        }
    }

    pub fn shift_pressed(&self) -> bool {
        self.left_shift || self.right_shift
    }

    pub fn alt_pressed(&self) -> bool {
        self.left_alt || self.right_alt
    }

    pub fn ctrl_pressed(&self) -> bool {
        self.ctrl
    }

    // 最後に process が返したキーは、テンキーのもの
    pub fn numpad(&self) -> bool {
        self.numpad
    }

    pub fn process(&mut self, code: u16) -> Option<Key> {
        let jis = code & JIS != 0;
        let code = code as u8;
        // 拡張キー
        if code == 0xE0 {
            self.extended = true;
            return None;
        }
        if self.extended {
            self.extended = false;
            if matches!(code, 0x38 | 0xB8) {
                self.right_alt = code == 0x38;
                return None;
            }
            if matches!(code, 0x1D | 0x9D) {
                self.ctrl = code == 0x1D;
                return None;
            }
            self.numpad = matches!(code, 0x1C | 0x35);
            return match code {
                0x1C => Some(Key::Enter),           // テンキー
                0x35 => Some(Key::Character(b'/')), // テンキー
                0x47 => Some(Key::Home),
                0x4F => Some(Key::End),
                0x49 => Some(Key::PageUp),
                0x51 => Some(Key::PageDown),
                0x48 => Some(Key::Up),
                0x50 => Some(Key::Down),
                0x4B if self.shift_pressed() => Some(Key::ShiftLeft),
                0x4B => Some(Key::Left),
                0x4D if self.shift_pressed() => Some(Key::ShiftRight),
                0x4D => Some(Key::Right),
                0x53 => Some(Key::Delete),
                0x5B => Some(Key::Meta),
                _ => None,
            };
        }

        match code {
            0x38 | 0xB8 => {
                self.left_alt = code == 0x38;
                return None;
            }
            0x1D | 0x9D => {
                self.ctrl = code == 0x1D;
                return None;
            }
            0x2A => {
                self.left_shift = true;
                return None;
            }
            0xAA => {
                self.left_shift = false;
                return None;
            }
            0x36 => {
                self.right_shift = true;
                return None;
            }
            0xB6 => {
                self.right_shift = false;
                return None;
            }
            _ => {}
        }

        // キーを離した場合
        if code & 0x80 != 0 {
            return None;
        }

        let shift = self.shift_pressed();
        self.numpad = matches!(code, 0x37 | 0x47..=0x53);
        match code {
            0x01 => Some(Key::Escape),
            0x1C => Some(Key::Enter),
            0x0E => Some(Key::Backspace),
            0x0F if shift => Some(Key::BackTab),
            0x0F => Some(Key::Tab),
            0x3B => Some(Key::F1),
            0x3C => Some(Key::F2),
            0x3D => Some(Key::F3),
            0x3E => Some(Key::F4),
            0x3F => Some(Key::F5),
            0x40 => Some(Key::F6),
            0x41 => Some(Key::F7),
            0x42 => Some(Key::F8),
            0x43 => Some(Key::F9),
            0x44 => Some(Key::F10),
            0x57 => Some(Key::F11),
            0x58 => Some(Key::F12),
            0x70 => Some(Key::Kana(None)),        // カタカナひらがな（Alt+` も、カーネルがこれにして渡す）
            0x79 => Some(Key::Kana(Some(true))),  // 変換
            0x7B => Some(Key::Kana(Some(false))), // 無変換
            0x29 if jis => Some(Key::Kana(None)), // 半角/全角
            _ => keymap::to_ascii(code, shift, jis).map(Key::Character),
        }
    }
}
