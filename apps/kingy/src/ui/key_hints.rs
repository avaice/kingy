use super::{Area, Color, FontSize, Key, Style, text_width};

const FONT_SIZE: FontSize = FontSize::Small;
const KEY_FACE: Color = Color::White; // キーの四角
const KEY_TEXT: Color = Color::Black;
const LABEL: Color = Color::Muted;
const DISABLED: Color = Color::Gray; // 今は使えない操作の、キーの四角と説明
const MARGIN_X: u64 = 20; // 画面の左端との間
const MARGIN_Y: u64 = 10; // 画面の下端との間
const KEY_PAD_X: u64 = 5; // キーの四角とキー名の間
const KEY_PAD_Y: u64 = 2;
const LABEL_GAP: u64 = 6; // キーと説明の間
const ITEM_GAP: u64 = 18; // 操作と操作の間
const KEY_HEIGHT: u64 = FONT_SIZE.line_height() + 2 * KEY_PAD_Y;

// アプリの描画・入力ループからだけ読み書きする。
const MAX_ACTIONS: usize = 12;
static mut ACTIONS: [Option<(Area, Key)>; MAX_ACTIONS] = [None; MAX_ACTIONS];

pub(super) fn clear_actions() {
    unsafe { ACTIONS = [None; MAX_ACTIONS] };
}

/// 画面の下端に一行で出す、キーと操作の一覧です。
pub struct KeyHints<'a> {
    hints: &'a [(&'a str, &'a str)],
    disabled: &'a [&'a str],
    actions: &'a [(&'a str, Key)],
}

impl<'a> KeyHints<'a> {
    /// (キー, 操作) の組を並べます。キーの Up・Down・Left・Right は矢印で描きます。
    pub const fn new(hints: &'a [(&'a str, &'a str)]) -> Self {
        Self { hints, disabled: &[], actions: &[] }
    }

    /// 今は使えない操作を、キーで指定します。暗く描きます。
    pub const fn disabled(mut self, keys: &'a [&'a str]) -> Self {
        self.disabled = keys;
        self
    }

    /// 表示した操作のうち、クリックからも呼べるものを指定します。
    pub const fn actions(mut self, actions: &'a [(&'a str, Key)]) -> Self {
        self.actions = actions;
        self
    }

    /// クリックされた操作があれば、対応するキーを返します。
    pub fn resolve_click(key: Key) -> Key {
        let Key::Click { x, y } = key else { return key };
        let actions = unsafe { ACTIONS };
        actions.into_iter().flatten()
            .find_map(|(area, key)| area.contains(x, y).then_some(key))
            .unwrap_or(key)
    }

    /// 画面のうち、KeyHintsより上の範囲です。アプリはこの中に描きます。
    pub fn above() -> Area {
        let screen = Area::screen();
        Area { height: screen.height.saturating_sub(KEY_HEIGHT + 2 * MARGIN_Y), ..screen }
    }

    /// 画面の下端に描きます。幅に入らない操作は描きません。
    pub fn draw(&self) {
        let screen = Area::screen();
        let y = screen.height.saturating_sub(KEY_HEIGHT + MARGIN_Y);
        let right = screen.width.saturating_sub(MARGIN_X);
        let mut x = MARGIN_X;

        clear_actions();
        let mut actions = 0;
        for &(key, label) in self.hints {
            let key_width = parts(key).map(width_of).sum::<u64>() + 2 * KEY_PAD_X;
            let width = key_width + LABEL_GAP + width_of(label);
            if x + width > right {
                return;
            }
            let disabled = self.disabled.contains(&key);
            if !disabled && actions < MAX_ACTIONS {
                if let Some(&(_, action)) = self.actions.iter().find(|(name, _)| *name == key) {
                    unsafe { ACTIONS[actions] = Some((Area::new(x, y, width, KEY_HEIGHT), action)) };
                    actions += 1;
                }
            }
            let face = Area::new(x, y, key_width, KEY_HEIGHT);
            face.fill(if disabled { DISABLED } else { KEY_FACE });
            let mut name = face.shrink(KEY_PAD_X, KEY_PAD_Y);
            for part in parts(key) {
                name.text(part.as_bytes(), style(KEY_TEXT));
                let width = width_of(part);
                name.x += width;
                name.width -= width;
            }
            Area::new(x + key_width + LABEL_GAP, y + KEY_PAD_Y, width - key_width - LABEL_GAP, KEY_HEIGHT)
                .text(label.as_bytes(), style(if disabled { DISABLED } else { LABEL }));
            x += width + ITEM_GAP;
        }
    }
}

// キーを描く順に分ける。矢印キーは矢印にして、矢印どうしの間の / は省く
fn parts(key: &str) -> impl Iterator<Item = &str> {
    let mut after_arrow = false;
    key.split('/').enumerate().flat_map(move |(i, name)| {
        let arrow = arrow(name);
        let slash = if i == 0 || (after_arrow && arrow.is_some()) { "" } else { "/" };
        after_arrow = arrow.is_some();
        [slash, arrow.unwrap_or(name)]
    })
}

fn arrow(name: &str) -> Option<&'static str> {
    Some(match name {
        "Up" => "↑",
        "Down" => "↓",
        "Left" => "←",
        "Right" => "→",
        _ => return None,
    })
}

fn style(color: Color) -> Style {
    Style::new().font_size(FONT_SIZE).color(color)
}

fn width_of(text: &str) -> u64 {
    text_width(text.as_bytes(), FONT_SIZE)
}
