// ローマ字 → かな

// 子音ごとの、a i u e o の段（"" は、そのつづりがない）
const TABLE: &[(&[u8], [&str; 5])] = &[
    (b"", ["あ", "い", "う", "え", "お"]),
    (b"k", ["か", "き", "く", "け", "こ"]),
    (b"s", ["さ", "し", "す", "せ", "そ"]),
    (b"t", ["た", "ち", "つ", "て", "と"]),
    (b"n", ["な", "に", "ぬ", "ね", "の"]),
    (b"h", ["は", "ひ", "ふ", "へ", "ほ"]),
    (b"m", ["ま", "み", "む", "め", "も"]),
    (b"y", ["や", "い", "ゆ", "いぇ", "よ"]),
    (b"r", ["ら", "り", "る", "れ", "ろ"]),
    (b"w", ["わ", "うぃ", "う", "うぇ", "を"]),
    (b"g", ["が", "ぎ", "ぐ", "げ", "ご"]),
    (b"z", ["ざ", "じ", "ず", "ぜ", "ぞ"]),
    (b"d", ["だ", "ぢ", "づ", "で", "ど"]),
    (b"b", ["ば", "び", "ぶ", "べ", "ぼ"]),
    (b"p", ["ぱ", "ぴ", "ぷ", "ぺ", "ぽ"]),
    (b"f", ["ふぁ", "ふぃ", "ふ", "ふぇ", "ふぉ"]),
    (b"j", ["じゃ", "じ", "じゅ", "じぇ", "じょ"]),
    (b"v", ["ゔぁ", "ゔぃ", "ゔ", "ゔぇ", "ゔぉ"]),
    (b"x", ["ぁ", "ぃ", "ぅ", "ぇ", "ぉ"]),
    (b"ky", ["きゃ", "きぃ", "きゅ", "きぇ", "きょ"]),
    (b"sy", ["しゃ", "しぃ", "しゅ", "しぇ", "しょ"]),
    (b"sh", ["しゃ", "し", "しゅ", "しぇ", "しょ"]),
    (b"ty", ["ちゃ", "ちぃ", "ちゅ", "ちぇ", "ちょ"]),
    (b"ch", ["ちゃ", "ち", "ちゅ", "ちぇ", "ちょ"]),
    (b"ts", ["つぁ", "つぃ", "つ", "つぇ", "つぉ"]),
    (b"th", ["てゃ", "てぃ", "てゅ", "てぇ", "てょ"]),
    (b"ny", ["にゃ", "にぃ", "にゅ", "にぇ", "にょ"]),
    (b"hy", ["ひゃ", "ひぃ", "ひゅ", "ひぇ", "ひょ"]),
    (b"my", ["みゃ", "みぃ", "みゅ", "みぇ", "みょ"]),
    (b"ry", ["りゃ", "りぃ", "りゅ", "りぇ", "りょ"]),
    (b"gy", ["ぎゃ", "ぎぃ", "ぎゅ", "ぎぇ", "ぎょ"]),
    (b"zy", ["じゃ", "じぃ", "じゅ", "じぇ", "じょ"]),
    (b"jy", ["じゃ", "じぃ", "じゅ", "じぇ", "じょ"]),
    (b"dy", ["ぢゃ", "ぢぃ", "ぢゅ", "ぢぇ", "ぢょ"]),
    (b"dh", ["でゃ", "でぃ", "でゅ", "でぇ", "でょ"]),
    (b"by", ["びゃ", "びぃ", "びゅ", "びぇ", "びょ"]),
    (b"py", ["ぴゃ", "ぴぃ", "ぴゅ", "ぴぇ", "ぴょ"]),
    (b"xy", ["ゃ", "ぃ", "ゅ", "ぇ", "ょ"]),
    (b"xt", ["", "", "っ", "", ""]),
];

// 打っている途中のローマ字
pub struct Romaji {
    pending: [u8; 3],
    len: usize,
}

impl Romaji {
    pub const fn new() -> Self {
        Self { pending: [0; 3], len: 0 }
    }

    // かなになっていない字
    pub fn pending(&self) -> &[u8] {
        &self.pending[..self.len]
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    // 最後の1字を消す。消す字がなければ false
    pub fn pop(&mut self) -> bool {
        let some = self.len > 0;
        self.len -= some as usize;
        some
    }

    // 英小文字を1つ受け取って、できたかなや矢印を返す（まだできなければ ""）
    pub fn push(&mut self, c: u8) -> &'static str {
        // zl と zx を区別するため、小書きの l を x に置き換える前に判定する。
        if self.pending() == b"z" {
            let arrow = match c {
                b'h' => Some("←"),
                b'j' => Some("↓"),
                b'k' => Some("↑"),
                b'l' => Some("→"),
                _ => None,
            };
            if let Some(arrow) = arrow {
                self.clear();
                return arrow;
            }
        }
        self.pending[self.len] = if c == b'l' { b'x' } else { c }; // la も xa も ぁ
        self.len += 1;
        loop {
            let (head, last) = self.pending().split_at(self.len - 1);
            if let Some(vowel) = b"aiueo".iter().position(|v| *v == last[0]) {
                let kana = TABLE.iter().find(|(key, _)| *key == head).map_or("", |(_, row)| row[vowel]);
                if !kana.is_empty() {
                    self.len = 0;
                    return kana;
                }
            } else if self.pending() == b"nn" {
                self.len = 0;
                return "ん";
            } else if TABLE.iter().any(|(key, _)| key.starts_with(self.pending())) {
                return "";
            }

            // かなにならないので、先頭の字を捨てる。n の次が子音なら ん、同じ子音が続いたら っ
            let first = self.pending[0];
            self.pending.copy_within(1.., 0);
            self.len -= 1;
            if first == b'n' {
                return "ん";
            }
            if self.len > 0 && first == self.pending[0] {
                return "っ";
            }
            if self.len == 0 {
                return "";
            }
        }
    }

    // 打ち終わる。n が残っていたら ん を返す
    pub fn finish(&mut self) -> &'static str {
        let n = self.pending() == b"n";
        self.len = 0;
        if n { "ん" } else { "" }
    }
}
