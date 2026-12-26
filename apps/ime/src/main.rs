#![no_std]
#![no_main]

use core::ops::Range;

use core::cell::Cell;
use kingy::ui::{
    Area, Color, ControlEvent, FocusGroup, Focusable, FontSize, Key, KeyHints, ListRows, SelectableList, Style, TextField,
    TextView, UiEvent, run_idle,
};
use kingy::{apply_ime, config_value, create_dir, exit, read_file, tr, write_file};

kingy::app! {
    type: app,
    permissions: [Read, Write, Settings],
    name: { en: "Japanese Input", ja: "日本語入力" },
    icon: "assets/icon.png",
    small_icon: "assets/small_icon.png",
}

// 切り替えキーの (ime.ini に書く名前, 表示)。カーネルの keyboard.rs と合わせる
const KEYS: [(&str, &str); 5] = [
    ("alt+grave", "Alt+`（Alt+半角/全角）"),
    ("grave", "`（半角/全角）"),
    ("ctrl+space", "Ctrl+Space"),
    ("shift+space", "Shift+Space"),
    ("capslock", "Caps Lock"),
];
const KEY_NAMES: [&str; 5] = [KEYS[0].1, KEYS[1].1, KEYS[2].1, KEYS[3].1, KEYS[4].1];
const CONFIG_DIRS: [&str; 2] = ["system", "system/config"];
const KEY_CONFIG: &str = "system/config/ime.ini";
const WORDS: &str = "system/config/userdict.txt"; // 1行が「よみ 単語」
const MAX_BYTES: usize = 8192; // カーネルが読むのは、ここまで
const MAX_WORDS: usize = 256;
const FIELD_LEN: usize = 96; // 入力欄の長さ（変換の候補として受け取れる長さと同じ）
const SMALL: Style = Style::new().font_size(FontSize::Small);
const LINE: u64 = FontSize::Small.line_height();
const ROW: u64 = LINE + 8; // リストの1行
const MARGIN: u64 = 20;
const WIDTH: u64 = 720;
const KEYS_WIDTH: u64 = 280; // 切り替えキーのリストの幅
const READING_WIDTH: u64 = 240; // よみの入力欄の幅
const GAP: u64 = 16; // よみと単語の入力欄の間
const FOOTER: u64 = 16 + LINE; // メッセージ（上に16空ける）

#[derive(Clone, Copy, Eq, PartialEq)]
enum Focus {
    Key,
    Reading,
    Word,
    Words,
}

// ユーザー辞書のリストで選んでいる行
struct Cursor {
    visible_rows: Cell<Option<ListRows>>,
    selected: usize,
    count: usize,
}

impl Focusable for Cursor {
    fn hit_test(&self, x: u64, y: u64) -> bool {
        self.visible_rows.get().and_then(|rows| rows.row_at(x, y)).is_some()
    }

    fn on_key(&mut self, key: Key) -> Option<ControlEvent> {
        match key {
            Key::Click { x, y } => self.selected = self.visible_rows.get()?.row_at(x, y)?,
            Key::Up if self.selected > 0 => self.selected -= 1,
            Key::Down if self.selected + 1 < self.count => self.selected += 1,
            _ => return None,
        }
        Some(ControlEvent::Changed)
    }
}

struct App<'a> {
    keys: SelectableList<'static>,
    reading: TextField<'a>,
    word: TextField<'a>,
    words: &'a mut [u8], // ユーザー辞書のファイルの中身
    len: usize,
    cursor: Cursor,
    focus: FocusGroup<Focus>,
    message: Option<(&'static str, Color)>,
}

impl<'a> App<'a> {
    fn new(reading: &'a mut [u8], word: &'a mut [u8], words: &'a mut [u8]) -> Self {
        let mut config = [0; 64];
        let len = read_file(KEY_CONFIG, &mut config).unwrap_or(0).min(config.len());
        let name = config_value(core::str::from_utf8(&config[..len]).unwrap_or(""), "toggle");
        let key = KEYS.iter().position(|&(key, _)| Some(key) == name).unwrap_or(0);

        let mut app = Self {
            keys: SelectableList::new(&KEY_NAMES).font_size(FontSize::Small).rows(KEYS.len()).select(key),
            reading: TextField::new(reading).font_size(FontSize::Small),
            word: TextField::new(word).font_size(FontSize::Small),
            words,
            len: 0,
            cursor: Cursor { selected: 0, count: 0, visible_rows: Cell::new(None) },
            focus: FocusGroup::new(Focus::Key),
            message: None,
        };
        app.load();
        app
    }

    // ユーザー辞書を読み込む
    fn load(&mut self) {
        let len = read_file(WORDS, self.words).unwrap_or(0).min(self.words.len());
        self.len = match core::str::from_utf8(&self.words[..len]) {
            Ok(_) => len,
            Err(error) => error.valid_up_to(),
        };
        self.count();
    }

    fn text(&self) -> &str {
        core::str::from_utf8(&self.words[..self.len]).unwrap_or("")
    }

    // 登録してある「よみ 単語」
    fn entries(&self) -> impl Iterator<Item = &str> {
        self.text().lines().map(str::trim).filter(|line| !line.is_empty())
    }

    // 語を数え直して、選んでいる行をその中に収める
    fn count(&mut self) {
        self.cursor.count = self.entries().count();
        self.cursor.selected = self.cursor.selected.min(self.cursor.count.saturating_sub(1));
    }

    // index 番目の語がある範囲（改行も含む）
    fn range(&self, index: usize) -> Option<Range<usize>> {
        let text = self.text();
        let mut end = 0;
        text.split_inclusive('\n')
            .map(|line| {
                let start = end;
                end += line.len();
                start..end
            })
            .filter(|range| !text[range.clone()].trim().is_empty())
            .nth(index)
    }

    fn draw(&self) {
        let focus = self.focus.focused();
        let mut column = KeyHints::above().inset(MARGIN);
        column.width = column.width.min(WIDTH);
        column.height = column.height.saturating_sub(FOOTER);
        let footer = Area { y: column.y + column.height + 16, height: LINE, ..column };

        TextView::new(tr("Japanese Input", "日本語入力"))
            .style(Style::new().color(Color::LightCyan))
            .draw(column.take_top(FontSize::Normal.line_height()));
        column.skip(16);

        label(tr("Key that turns Japanese input on and off", "日本語入力を切り替えるキー"), focus == Focus::Key, column.take_top(LINE));
        column.skip(6);
        let keys = column.take_top(self.keys.height());
        self.keys.draw(Area { width: keys.width.min(KEYS_WIDTH), ..keys }, focus == Focus::Key);
        column.skip(16);

        // 登録する語の入力欄は、左によみ、右に単語
        let split = |row: Area| {
            let left = row.width.min(READING_WIDTH);
            let right = (left + GAP).min(row.width);
            (Area { width: left, ..row }, Area { x: row.x + right, width: row.width - right, ..row })
        };
        let (reading, word) = split(column.take_top(LINE));
        label(tr("User dictionary: reading", "ユーザー辞書のよみ"), focus == Focus::Reading, reading);
        label(tr("Word", "単語"), focus == Focus::Word, word);
        column.skip(6);
        let (reading, word) = split(column.take_top(self.reading.height()));
        self.reading.draw(reading, focus == Focus::Reading);
        self.word.draw(word, focus == Focus::Word);
        column.skip(10);

        let mut items = [""; MAX_WORDS];
        for (item, entry) in items.iter_mut().zip(self.entries()) {
            *item = entry;
        }
        let rows = (column.height.saturating_sub(4) / ROW).max(1) as usize;
        let list = SelectableList::new(&items[..self.cursor.count.min(MAX_WORDS)])
            .font_size(FontSize::Small)
            .rows(rows)
            .select(self.cursor.selected);
        self.cursor.visible_rows.set(Some(list.draw(column, focus == Focus::Words)));

        let (message, color) = self.message.unwrap_or(("", Color::Normal));
        TextView::new(message).style(SMALL.color(color)).draw(footer);

        let choose = ("Up/Down", tr("Choose", "選ぶ"));
        let next = ("Tab", tr("Next", "移動"));
        let quit = ("Esc", tr("Exit", "終了"));
        let keys: &[(&str, &str)] = match focus {
            Focus::Key => &[choose, ("Enter", tr("Apply", "適用")), next, quit],
            Focus::Reading | Focus::Word => &[("Enter", tr("Add", "登録")), next, quit],
            Focus::Words => &[choose, ("Del", tr("Delete", "削除")), next, quit],
        };
        KeyHints::new(keys)
            .actions(&[("Enter", Key::Enter), ("Del", Key::Delete), ("Esc", Key::Escape)])
            .draw();
    }

    fn handle_key(&mut self, key: Key) -> bool {
        let focus = self.focus.focused();
        let composing = self.reading.composing() || self.word.composing(); // 未確定の間の Enter は、確定に使う
        match key {
            Key::Enter if focus == Focus::Reading && !composing => self.focus = FocusGroup::new(Focus::Word),
            Key::Enter if focus == Focus::Word && !composing => self.add(),
            Key::Delete if focus == Focus::Words && self.cursor.count > 0 => self.remove(),
            _ => return self.dispatch(key),
        }
        true
    }

    fn dispatch(&mut self, key: Key) -> bool {
        let event = self.focus.dispatch(
            key,
            &mut [
                (Focus::Key, &mut self.keys),
                (Focus::Reading, &mut self.reading),
                (Focus::Word, &mut self.word),
                (Focus::Words, &mut self.cursor),
            ],
            None,
        );
        match event {
            Some(UiEvent::Control { id: Focus::Key, event: ControlEvent::Selected(index) }) => self.set_key(index),
            Some(UiEvent::Control { id: Focus::Reading | Focus::Word, .. }) => self.message = None,
            Some(UiEvent::DismissRequested) => exit(0),
            _ => {}
        }
        event.is_some()
    }

    // 選んだキーを ime.ini に書いて、システムに反映する
    fn set_key(&mut self, index: usize) {
        let mut config = [0; 32];
        let mut len = 0;
        for part in ["toggle=", KEYS[index].0, "\n"] {
            config[len..len + part.len()].copy_from_slice(part.as_bytes());
            len += part.len();
        }
        self.message = Some(match save(KEY_CONFIG, &config[..len]) {
            Ok(()) => (tr("Applied", "適用しました"), Color::Success),
            Err(message) => (message, Color::Error),
        });
    }

    // 入力欄の語を、ユーザー辞書の最後に足す
    fn add(&mut self) {
        let (reading, word) = (self.reading.value().trim(), self.word.value().trim());
        let newline = self.len > 0 && self.words[self.len - 1] != b'\n'; // 最後の行が改行で終わっていなければ、先に改行する
        let parts = [if newline { "\n" } else { "" }, reading, " ", word, "\n"];
        let size: usize = parts.iter().map(|part| part.len()).sum();
        self.message = Some(if reading.is_empty() || !reading.chars().all(|c| matches!(c, 'ぁ'..='ゖ' | 'ー')) {
            (tr("Enter the reading in hiragana", "よみはひらがなで入力してください"), Color::Error)
        } else if word.is_empty() {
            (tr("Enter a word", "単語を入力してください"), Color::Error)
        } else if self.len + size > self.words.len() || self.cursor.count == MAX_WORDS {
            (tr("The user dictionary is full", "ユーザー辞書がいっぱいです"), Color::Error)
        } else {
            for part in parts {
                self.words[self.len..self.len + part.len()].copy_from_slice(part.as_bytes());
                self.len += part.len();
            }
            self.reading.set_value("");
            self.word.set_value("");
            self.focus = FocusGroup::new(Focus::Reading);
            self.cursor.selected = usize::MAX; // 足した語を選ぶ
            self.save_words((tr("Added", "登録しました"), Color::Success))
        });
    }

    // 選んでいる語を、ユーザー辞書から消す
    fn remove(&mut self) {
        let Some(range) = self.range(self.cursor.selected) else {
            return;
        };
        self.words.copy_within(range.end..self.len, range.start);
        self.len -= range.len();
        self.message = Some(self.save_words((tr("Deleted", "削除しました"), Color::Success)));
    }

    // ユーザー辞書をファイルに書いて、システムに反映する。書けなかったら、ファイルの中身に戻す
    fn save_words(&mut self, done: (&'static str, Color)) -> (&'static str, Color) {
        let result = save(WORDS, &self.words[..self.len]);
        if result.is_err() {
            self.load();
        }
        self.count();
        result.map_or_else(|message| (message, Color::Error), |()| done)
    }
}

fn label(text: &str, focused: bool, area: Area) {
    let color = if focused { Color::LightCyan } else { Color::Muted };
    TextView::new(text).style(SMALL.color(color)).draw(area);
}

// 設定のファイルを書いて、システムに読み直させる
fn save(path: &str, data: &[u8]) -> Result<(), &'static str> {
    for dir in CONFIG_DIRS {
        create_dir(dir); // すでにあれば何も起きない
    }
    write_file(path, data).ok_or(tr("Could not save", "保存できませんでした"))?;
    apply_ime();
    Ok(())
}

#[unsafe(no_mangle)]
fn main() {
    let (mut reading, mut word, mut words) = ([0; FIELD_LEN], [0; FIELD_LEN], [0; MAX_BYTES]);
    let mut app = App::new(&mut reading, &mut word, &mut words);
    run_idle(&mut app, App::handle_key, |app| app.reading.idle() | app.word.idle(), App::draw);
}
