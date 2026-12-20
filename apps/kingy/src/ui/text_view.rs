use super::{Area, Style, draw_line, measure};

// 行の先頭に置かない文字
const NO_LINE_START: &str = "、。，．・！？）」』】ぁぃぅぇぉっゃゅょァィゥェォッャュョー";

/// 改行を保ち、指定範囲に合わせて折り返すテキストです。
pub struct TextView<'a> {
    bytes: &'a [u8],
    style: Style,
    skip: usize,
}

impl<'a> TextView<'a> {
    pub const fn new(text: &'a str) -> Self {
        Self::from_bytes(text.as_bytes())
    }

    pub const fn from_bytes(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            style: Style::new(),
            skip: 0,
        }
    }

    pub const fn style(mut self, style: Style) -> Self {
        self.style = style;
        self
    }

    /// 折り返した後の、先頭の rows 行を描かずに飛ばします（スクロール）。
    pub const fn skip(mut self, rows: usize) -> Self {
        self.skip = rows;
        self
    }

    /// 幅 width で折り返すと何行になるかを返します。
    pub fn rows(&self, width: u64) -> usize {
        let mut rows = 0;
        self.each_row(width, |_| {
            rows += 1;
            true
        });
        rows
    }

    /// areaに入る行だけを描きます。
    pub fn draw(&self, area: Area) {
        let line_height = self.style.font_size.line_height();
        let mut y = area.y;
        let bottom = y.saturating_add(area.height);
        let mut skip = self.skip;
        self.each_row(area.width, |row| {
            if skip > 0 {
                skip -= 1;
                return true;
            }
            if bottom - y < line_height {
                return false;
            }
            draw_line(row, self.style, area.x, y, area.width);
            y += line_height;
            true
        });
    }

    /// 幅 width で折り返した行を上から順に渡します。row が false を返すとそこで終了します。
    pub fn each_row(&self, width: u64, mut row: impl FnMut(&[u8]) -> bool) {
        if width == 0 {
            return;
        }
        for line in self.bytes.split(|&byte| byte == b'\n') {
            let mut remaining = line.strip_suffix(b"\r").unwrap_or(line);
            loop {
                let (fitted, _) = measure(remaining, width, self.style.font_size);
                let len = wrap_point(remaining, fitted);
                if !row(&remaining[..len]) {
                    return;
                }
                if remaining.is_empty() {
                    break;
                }
                // 文字ひとつ分の幅がないときも、次の文字から描画を続けます。
                let consumed = if len == 0 { first_char_len(remaining) } else { len };
                remaining = &remaining[consumed..];
                if remaining.is_empty() {
                    break;
                }
            }
        }
    }
}

// fitted バイトまで入る行を、どこで折り返すか。
// 英単語の途中では切らず、行の先頭に置かない文字は前の文字と一緒に次の行へ送る
fn wrap_point(line: &[u8], fitted: usize) -> usize {
    let (head, rest) = line.split_at(fitted);
    let Some(mut next) = first_char(rest) else {
        return fitted;
    };
    if next.is_ascii_graphic() && head.last().is_some_and(u8::is_ascii_graphic) {
        return head.iter().rposition(|&byte| byte == b' ').map_or(fitted, |space| space + 1);
    }
    let mut len = fitted;
    while NO_LINE_START.contains(next) {
        let Some(last) = last_char(&line[..len]).filter(|last| last.len_utf8() < len) else {
            return fitted;
        };
        len -= last.len_utf8();
        next = last;
    }
    len
}

fn first_char(bytes: &[u8]) -> Option<char> {
    bytes.utf8_chunks().next()?.valid().chars().next()
}

fn last_char(bytes: &[u8]) -> Option<char> {
    let chunk = bytes.utf8_chunks().last()?;
    if chunk.invalid().is_empty() { chunk.valid().chars().next_back() } else { None }
}

fn first_char_len(bytes: &[u8]) -> usize {
    let chunk = bytes.utf8_chunks().next().unwrap();
    chunk.valid().chars().next().map_or(chunk.invalid().len(), char::len_utf8)
}
