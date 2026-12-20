//! 見た目の色（0x00RRGGBB）

pub const INK: u32 = 0x222222;
pub const OFF_INK: u32 = 0x9aa0aa;
pub const FACE: u32 = 0xf2f2f2;
pub const CONTENT: u32 = 0xffffff;
pub const ACCENT: u32 = 0x1375bf;
pub const LINE: u32 = 0x9c9c9c;

pub const BUTTON: u32 = 0xededed;
pub const BUTTON_TOP: u32 = 0xffffff; // 枠のすぐ内側、上端の1本
pub const BUTTON_HOT: u32 = 0xd6ecff;
pub const BUTTON_DOWN: u32 = 0xb8dcf7;
pub const BUTTON_DOWN_TOP: u32 = 0xb4bac4;
pub const BUTTON_OFF: u32 = 0xe7e9ed;
pub const BUTTON_OFF_LINE: u32 = 0xbcc1c9;

pub const FIELD_TOP: u32 = 0xe5e5e5;
pub const TRACK: u32 = 0xdddddd;

pub const ARROW: u32 = 0x4a505b;
pub const ARROW_OFF: u32 = 0xb9bcc1; // 動かせないときの矢印（35% の濃さ）
pub const HEAD: u32 = 0xf5f5f5;
pub const HEAD_HOT: u32 = 0xf8f9fa;
pub const HEAD_LINE: u32 = 0xd4d4d4;
pub const SELECT: u32 = 0xcfe9ff;
pub const SELECT_INK: u32 = 0x092740;
pub const SELECT_OFF: u32 = 0xdceaf6; // フォーカスがないときの選択
pub const ROW_HOT: u32 = 0xe2ebf8;

pub const MENU: u32 = 0xf5f6f8;
pub const MENU_LINE: u32 = 0x14161a;
pub const SHORTCUT: u32 = 0x666c78;
pub const FIELD_HOT_LINE: u32 = 0x1375bf;
pub const TAB: u32 = 0xececec;
pub const TAB_HOT: u32 = 0xe1f2ff;
pub const TAB_LINE: u32 = 0xaaaaaa;
pub const PAGE: u32 = 0xffffff;
pub const BAR_LINE: u32 = 0xd4d4d4; // ステータスバーの上の線
pub const PROGRESS_TOP: u32 = 0x87c9f5;

// ウィンドウの枠（ダイアログ）
pub const WINDOW_LINE: u32 = 0x14161a;
pub const WINDOW_RING: u32 = 0x8292a2; // 枠のすぐ内側の明るい線
pub const TITLE: u32 = 0x172639;
pub const TITLE_INK: u32 = 0xffffff;
pub const TITLE_OFF: u32 = 0x434d5a; // 前面にないとき
pub const TITLE_OFF_INK: u32 = 0xffffff;
pub const CLOSE: u32 = 0xcf3a2b;
pub const CLOSE_HOT: u32 = 0xe04a3a;
pub const CLOSE_DOWN: u32 = 0xa82a1e;
pub const CLOSE_LINE: u32 = 0x7d1a10;
pub const CLOSE_TOP: u32 = 0xe2695c;
pub const CLOSE_DOWN_TOP: u32 = 0x8a2016;
pub const CLOSE_OFF: u32 = 0x8a909b;
pub const CLOSE_OFF_LINE: u32 = 0x666c78;
pub const CLOSE_OFF_TOP: u32 = 0xa3a9b3;

pub(crate) fn mix(a: u32, b: u32, level: u32) -> u32 {
    let inv = 256 - level;
    let rb = ((a & 0xff00ff) * inv + (b & 0xff00ff) * level) >> 8 & 0xff00ff;
    let g = ((a & 0xff00) * inv + (b & 0xff00) * level) >> 8 & 0xff00;
    rb | g
}
