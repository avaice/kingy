// USB のキーボードのページのうち、使われていない番号。明るさのキーを、ほかのキーと同じ道で運ぶ
pub const SCREEN_DOWN: u8 = 0xA8;
pub const SCREEN_UP: u8 = 0xA9;
pub const KEYS_DOWN: u8 = 0xAA; // キーボードバックライト
pub const KEYS_UP: u8 = 0xAB;
pub const START: u8 = 0xAC; // スタートメニュー（Super と同じ。Ctrl との入れ替えでは変わらない）
