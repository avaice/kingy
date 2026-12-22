// 日本語入力。ローマ字をかなにして、Space で文章を変換する
//
//   kanji + Space  → 漢字
//   Shift+英字     → 確定するまで、英字のまま打つ
//
// 左右で文節、Shift+左右で文節の長さ、Space・上下または候補の番号で候補を選ぶ。
// F6 ひらがな、F7 カタカナ、F8 半角カナ、F9 全角英数、F10 半角英数（F9・F10 は押すたびに大文字・小文字が変わる）
// 未確定の文字列は入力欄のバッファのカーソルの手前に入れておき、キーのたびに書き換える

use core::sync::atomic::{AtomicBool, Ordering::Relaxed};

use crate::{keyboard::Key, romaji::Romaji};

#[path = "ime_protocol.rs"]
pub(crate) mod protocol;
use protocol::{HEADER, MAX_TOKENS, MAX_TEXT, PACKET};

static ON: AtomicBool = AtomicBool::new(false); // 日本語を打っている（どの入力欄でも同じ）

// 日本語を打っているか
pub fn on() -> bool {
    ON.load(Relaxed)
}

// 辞書から、よみの index 番目の候補を word に写して、その長さを返す。なければ None
type Lookup = fn(reading: &[u8], index: usize, word: &mut [u8]) -> Option<usize>;

// 文を変換する。context は reading の手前にある文字、after は、語の候補を選ぶときの、その語のあとに続く文字
type Convert = fn(context: &[u8], reading: &[u8], after: &[u8], request: u64, out: &mut [u8]) -> Option<usize>;

// これから変換しそうな読みを、変換しそうな順に伝える（変換の前に、計算を進めておける）。
// index は 0 から protocol::AHEAD - 1 まで。0 を伝えると、前に伝えた分は捨てられる。空の読みは、何も計算しない
type Prepare = fn(index: usize, context: &[u8], reading: &[u8], after: &[u8], request: u64);

// Prepare の index 0 で伝えた計算が終わっているか（終わっていれば、その変換はすぐに返る）
type Ready = fn() -> bool;

const READING: usize = protocol::MAX_READING;
const WORD: usize = READING;
const RAW: usize = READING;

#[derive(Clone, Copy)]
struct Token {
    reading_end: u8,
    text_end: u16,
    left: u16,
    right: u16,
    attach: bool,
}

impl Token {
    const EMPTY: Self = Self { reading_end: 0, text_end: 0, left: 0, right: 0, attach: false };

    fn read(packet: &[u8]) -> Option<(Self, &[u8])> {
        let header = packet.get(..HEADER)?;
        let word = packet.get(HEADER..HEADER + header[6] as usize)?;
        if word.is_empty() || core::str::from_utf8(word).is_err() {
            return None;
        }
        Some((Self {
            reading_end: header[0],
            text_end: 0,
            left: u16::from_le_bytes([header[1], header[2]]),
            right: u16::from_le_bytes([header[3], header[4]]),
            attach: header[5] != 0,
        }, word))
    }
}

const ROWS: usize = 5;

// 描画のたびに辞書を引かず、キーを処理した時点の候補を表示する。
#[derive(Clone, Copy)]
pub struct Candidates {
    words: [[u8; MAX_TEXT]; ROWS],
    lengths: [usize; ROWS],
    tokens: [Token; ROWS],
    count: usize,
    current: usize,
}

impl Candidates {
    const EMPTY: Self = Self { words: [[0; MAX_TEXT]; ROWS], lengths: [0; ROWS], tokens: [Token::EMPTY; ROWS], count: 0, current: 0 };

    pub fn rows(&self) -> impl ExactSizeIterator<Item = (&str, bool)> {
        (0..self.count).map(|i| (core::str::from_utf8(&self.words[i][..self.lengths[i]]).unwrap_or(""), i == self.current))
    }

    fn push(&mut self, word: &[u8], token: Token, current: bool) {
        if current {
            self.current = self.count;
        }
        self.tokens[self.count] = token;
        self.words[self.count][..word.len()].copy_from_slice(word);
        self.lengths[self.count] = word.len();
        self.count += 1;
    }
}

pub struct Ime {
    candidates: Candidates,
    first: [u8; MAX_TEXT], // 文の変換で選んだ表記。辞書の候補にない場合も先頭に残す
    first_len: usize,
    first_token: Token,
    page: usize,
    next_rank: u16,
    more: bool, // 今のページの候補を、まだ全部は作っていない（続きは、キーを待つ間に idle が作る）
    lookup: Lookup,
    convert_sentence: Convert,
    prepare: Prepare,
    ready: Ready,
    sentence: [u8; MAX_TEXT],
    tokens: [Token; MAX_TOKENS],
    token_count: usize,
    active: usize,
    reading: [u8; READING], // 打ったかな（送りがなも含む）
    reading_len: usize,
    latin: bool, // Shift+英字から後は、英字のまま入れる
    romaji: Romaji,
    converting: bool,
    word: [u8; WORD], // 変換中の候補
    word_len: usize,
    index: usize, // 何番目の候補か
    count: usize, // 辞書にある候補の数（最後まで見るまでは usize::MAX）
    shown: usize, // 入力欄に入れてある未確定の文字列の長さ
    raw: [u8; RAW], // 打った字そのまま（F9・F10 用）
    raw_at: [u8; RAW], // その字までで、かながどこまでできていたか
    raw_len: usize,
    raw_done: usize, // raw_at を付けた字の数
    form: Option<(Key, u8)>, // F6〜F10 で選んだ字の種類と、大文字・小文字の段
    context: u16, // 変換している文の手前の語の、右の品詞（0 は文頭）
    committed: u16, // 確定した直後に続けて打つ文の context（確定のあとに入力欄がキーを受け取ったら 0）
}

impl Ime {
    pub const fn new(lookup: Lookup, convert_sentence: Convert, prepare: Prepare, ready: Ready) -> Self {
        Self {
            candidates: Candidates::EMPTY,
            first: [0; MAX_TEXT],
            first_len: 0,
            first_token: Token::EMPTY,
            page: 0,
            next_rank: 0,
            more: false,
            lookup,
            convert_sentence,
            prepare,
            ready,
            sentence: [0; MAX_TEXT],
            tokens: [Token::EMPTY; MAX_TOKENS],
            token_count: 0,
            active: 0,
            reading: [0; READING],
            reading_len: 0,
            latin: false,
            romaji: Romaji::new(),
            converting: false,
            word: [0; WORD],
            word_len: 0,
            index: 0,
            count: 0,
            shown: 0,
            raw: [0; RAW],
            raw_at: [0; RAW],
            raw_len: 0,
            raw_done: 0,
            form: None,
            context: 0,
            committed: 0,
        }
    }

    // カーソルの手前にある未確定の文字列の長さ
    pub fn shown(&self) -> usize {
        self.shown
    }

    // 表示している未確定文字列内の、選択中の文節。
    pub fn selected(&self) -> Option<core::ops::Range<usize>> {
        if self.token_count == 0 && self.candidates.count != 0 {
            return Some(0..self.shown);
        }
        (self.token_count != 0).then(|| {
            let start = self.before(self.active).text_end as usize;
            let end = self.tokens[self.segment_end() - 1].text_end as usize;
            start.min(self.shown)..end.min(self.shown)
        })
    }

    // 未確定の文字列を、入力欄に残したまま手放す（入力欄の中身を入れ替えるときに呼ぶ）
    pub fn reset(&mut self) {
        self.clear();
        self.committed = 0;
    }

    pub fn candidates(&self) -> &Candidates {
        &self.candidates
    }

    // 候補の一覧を作っている途中（キーを待つ間に idle を呼ぶ）
    pub fn pending(&self) -> bool {
        self.more
    }

    // キーを待つ間に呼ぶ。候補の一覧の続きを、計算が済んだ分だけ足す。一覧が変わったら true（描き直す）。
    // buffer・len・cursor は、handle_key に渡すものと同じ
    pub fn idle(&mut self, buffer: &[u8], len: usize, cursor: usize) -> bool {
        if !self.more || !(self.ready)() {
            return false;
        }
        let count = self.candidates.count;
        let left = &buffer[..cursor];
        self.step(left, buffer.len() - len + self.shown, &mut 0);
        // step の変換は、待っている先読みを取り消す。候補が尽きたときも伝え直す
        self.look_ahead(left);
        self.candidates.count != count
    }

    fn clear(&mut self) {
        self.candidates.count = 0;
        self.more = false;
        self.reading_len = 0;
        self.latin = false;
        self.romaji.clear();
        self.converting = false;
        self.token_count = 0;
        self.shown = 0;
        self.raw_len = 0;
        self.raw_done = 0;
        self.form = None;
    }

    fn composing(&self) -> bool {
        self.converting || self.reading_len > 0 || !self.romaji.pending().is_empty()
    }

    // 入力欄より先にキーを受け取る。true を返したら、入力欄はそのキーを扱わない。
    // numpad は、テンキーのキー（記号を日本語の記号にせず、半角のまま入れる）
    pub fn handle_key(&mut self, key: Key, numpad: bool, buffer: &mut [u8], len: &mut usize, cursor: &mut usize) -> bool {
        let handled = self.take_key(key, numpad, buffer, len, cursor);
        if !handled {
            self.committed = 0;
        }
        handled
    }

    fn take_key(&mut self, key: Key, numpad: bool, buffer: &mut [u8], len: &mut usize, cursor: &mut usize) -> bool {
        if let Key::Kana(on) = key {
            ON.store(on.unwrap_or(!self::on()), Relaxed);
            self.commit(buffer, len, cursor);
            return true;
        }
        if !on() {
            return false;
        }
        let capacity = buffer.len() - *len + self.shown;
        // 表示中の行番号は、その画面を作ったときの候補に対応する。
        if self.candidates.count > 0 {
            let row = self.candidates.current;
            // 一覧を作っている途中なら、選ぶ行までを先に作る
            let need = match key {
                Key::Character(c @ b'1'..=b'9') if usize::from(c - b'0') <= ROWS => usize::from(c - b'0'),
                Key::Character(b' ') | Key::Down => row + 2,
                _ => 0,
            };
            self.fill(&buffer[..*cursor], capacity, need, 0);
            let target = match key {
                Key::Character(c @ b'1'..=b'9') if usize::from(c - b'1') < self.candidates.count => Some((c - b'1') as usize),
                Key::Character(b' ') | Key::Down if row + 1 < self.candidates.count => Some(row + 1),
                Key::Up if row > 0 => Some(row - 1),
                Key::Up if self.token_count != 0 && self.page == 0 => return true,
                _ => None,
            };
            if let Some(i) = target {
                if i < self.candidates.count && i != row {
                    self.select_row(i, capacity);
                    self.show(buffer, len, cursor);
                    self.look_ahead(&buffer[..*cursor]);
                }
                return true;
            }
        }
        match key {
            Key::Character(c) if c.is_ascii_alphabetic() => {
                if self.converting || self.reading_len + 6 > READING {
                    self.commit(buffer, len, cursor);
                }
                if c.is_ascii_uppercase() && !self.latin {
                    self.finish_romaji();
                    self.latin = true;
                }
                if self.latin {
                    self.push_kana(ascii(&c));
                } else {
                    let kana = self.romaji.push(c.to_ascii_lowercase());
                    self.push_kana(kana);
                }
                self.push_raw(c);
            }
            // 記号や数字も、未確定の文字列に入れる
            Key::Character(c @ 0x21..=0x7E) => {
                if self.converting || self.reading_len + 6 > READING {
                    self.commit(buffer, len, cursor);
                }
                self.finish_romaji();
                match symbol(c).filter(|_| !self.latin && !numpad) {
                    Some(symbol) => self.push_kana(symbol),
                    None => self.push_kana(ascii(&c)),
                }
                self.push_raw(c);
            }
            Key::F6 | Key::F7 | Key::F8 | Key::F9 | Key::F10 if self.composing() => self.change_form(key),
            Key::Character(b' ') if self.form.is_some() => {
                self.form = None;
                self.converting = false;
                if !self.start_sentence(&buffer[..*cursor - self.shown], capacity) {
                    self.convert(0);
                }
            }
            Key::Up | Key::Down if self.form.is_some() => {}
            Key::ShiftLeft | Key::ShiftRight if self.token_count != 0 => {
                if let Some(request) = self.resize(key == Key::ShiftRight) {
                    let context = self.context(&buffer[..*cursor], self.before(self.active).text_end as usize);
                    self.replace_sentence(self.active, context, request, capacity);
                }
            }
            Key::Left if self.token_count != 0 => {
                if self.active > 0 {
                    self.active -= 1;
                    while self.active > 0 && self.tokens[self.active].attach {
                        self.active -= 1;
                    }
                }
            }
            Key::Right if self.token_count != 0 => {
                let next = self.segment_end();
                if next < self.token_count {
                    self.active = next;
                }
            }
            Key::Character(b' ') | Key::Down | Key::Up if self.token_count != 0 => {
                // 前のページは最後の行を選ぶので全部作る。次のページは、選ぶ先頭の行だけを先に作る
                let (page, need) = if key == Key::Up { (self.page.saturating_sub(1), ROWS) } else { (self.page + 1, 1) };
                self.load_page(page, &buffer[..*cursor], capacity, need);
                if self.candidates.count == 0 {
                    self.load_page(0, &buffer[..*cursor], capacity, need);
                }
                let i = if key == Key::Up { self.candidates.count - 1 } else { 0 };
                self.select_row(i, capacity);
                self.show(buffer, len, cursor);
                self.look_ahead(&buffer[..*cursor]);
                return true;
            }
            Key::Character(b' ') | Key::Down if self.converting => self.convert(self.index + 1),
            Key::Up if self.converting => self.convert(self.index.saturating_sub(1)),
            Key::Character(b' ') if self.composing() => {
                self.finish_romaji();
                if !self.start_sentence(&buffer[..*cursor - self.shown], capacity) {
                    self.convert(0);
                }
            }
            Key::Character(c) => {
                if !self.composing() {
                    return false;
                }
                self.commit(buffer, len, cursor);
                insert(buffer, len, cursor, &[c]);
            }
            Key::Enter if self.composing() => self.commit(buffer, len, cursor),
            // 変換をやめて、かなに戻す
            Key::Escape | Key::Backspace if self.converting => {
                self.converting = false;
                self.token_count = 0;
                self.form = None;
            }
            Key::Escape if self.composing() => {
                self.reading_len = 0;
                self.latin = false;
                self.romaji.clear();
                self.raw_len = 0;
                self.raw_done = 0;
            }
            Key::Backspace if self.composing() => {
                if self.romaji.pop() {
                    self.raw_len -= (self.raw_len > self.raw_done) as usize;
                } else {
                    let reading = core::str::from_utf8(&self.reading[..self.reading_len]).unwrap_or_default();
                    self.reading_len -= reading.chars().next_back().map_or(0, char::len_utf8);
                    while self.raw_len > 0 && self.raw_at[self.raw_len - 1] as usize > self.reading_len {
                        self.raw_len -= 1;
                    }
                    self.raw_done = self.raw_len;
                }
                self.latin &= self.composing();
            }
            _ => return self.composing(), // 未確定の間は、カーソルを動かしたりしない
        }
        self.show(buffer, len, cursor);
        self.update_candidates(&buffer[..*cursor], capacity);
        self.look_ahead(&buffer[..*cursor]);
        true
    }

    // 入力欄の、未確定の文字列の at バイト目より手前にある文字。left は、カーソルの手前の全部
    fn context<'a>(&self, left: &'a [u8], at: usize) -> &'a [u8] {
        &left[..left.len() - self.shown + at.min(self.shown)]
    }

    // 次に変換しそうなものを伝える。打っている間は文の変換。
    // 変換中は、選んでいる語の次の候補と、選んでいる文節を一字伸ばす・縮める変換
    fn look_ahead(&self, left: &[u8]) {
        if self.token_count != 0 {
            let selected = self.tokens[self.active];
            let before = self.before(self.active);
            let context = self.context(left, before.text_end as usize);
            let word = &self.reading[before.reading_end as usize..selected.reading_end as usize];
            let dict_rank = self.next_rank.saturating_sub(symbol_choices(word).len() as u16);
            (self.prepare)(
                0,
                context,
                word,
                &self.sentence[selected.text_end as usize..self.before(self.token_count).text_end as usize],
                protocol::alternative(before.right, self.next(self.active), dict_rank),
            );
            let reading = &self.reading[before.reading_end as usize..self.reading_len];
            for (index, request) in [true, false].into_iter().filter_map(|grow| self.resize(grow)).enumerate() {
                (self.prepare)(index + 1, context, reading, &[], request);
            }
        } else {
            let reading = if self.converting { &[][..] } else { &self.reading[..self.reading_len] };
            (self.prepare)(0, self.context(left, 0), reading, &[], protocol::sentence(self.committed));
        }
    }

    // index 番目の語に続く語の、左の品詞（文末は 0）
    fn next(&self, index: usize) -> u16 {
        if index + 1 == self.token_count { 0 } else { self.tokens[index + 1].left }
    }

    // ローマ字を打ち終える（n が残っていたら ん にし、ほかはローマ字のまま残す）
    fn finish_romaji(&mut self) {
        let mut pending = [0; 3];
        let rest = &mut pending[..self.romaji.pending().len()];
        rest.copy_from_slice(self.romaji.pending());
        let kana = self.romaji.finish();
        if kana.is_empty() {
            self.push_kana(core::str::from_utf8(rest).unwrap_or_default());
        } else {
            self.push_kana(kana);
        }
        self.mark_raw();
    }

    fn push_raw(&mut self, c: u8) {
        if self.raw_len < RAW {
            self.raw[self.raw_len] = c;
            self.raw_len += 1;
        }
        if self.romaji.pending().is_empty() {
            self.mark_raw();
        }
    }

    // かなになった字に、かなの終わりの位置を付ける
    fn mark_raw(&mut self) {
        self.raw_at[self.raw_done..self.raw_len].fill(self.reading_len as u8);
        self.raw_done = self.raw_len;
    }

    // F6〜F10。読み全体を、その字の種類にする
    #[inline(never)]
    fn change_form(&mut self, key: Key) {
        self.finish_romaji();
        let case = match self.form {
            Some((form, case)) if form == key => (case + 1) % 3,
            _ => 0,
        };
        self.token_count = 0;
        self.converting = true;
        self.form = Some((key, case));
        let kana = core::str::from_utf8(&self.reading[..self.reading_len]).unwrap_or_default();
        let mut out = Writer { buffer: &mut self.word, len: 0 };
        match key {
            Key::F9 | Key::F10 => {
                let raw = &self.raw[..self.raw_len];
                // 打った字が分からなくなったところ（消したかなの後）は、かなのまま
                let covered = self.raw_len.checked_sub(1).map_or(0, |last| self.raw_at[last] as usize);
                let rest = kana.get(covered..).unwrap_or_default();
                for (i, &c) in raw.iter().enumerate() {
                    let c = match case {
                        1 => c.to_ascii_uppercase(),
                        2 if i == 0 || !raw[i - 1].is_ascii_alphabetic() => c.to_ascii_uppercase(),
                        _ => c.to_ascii_lowercase(),
                    };
                    if key == Key::F10 {
                        out.push(c as char);
                    } else {
                        out.push(char::from_u32(c as u32 + 0xFEE0).unwrap_or(c as char));
                    }
                }
                rest.chars().for_each(|c| out.push(c));
            }
            Key::F8 => {
                for c in kana.chars() {
                    if !half_kana(c, &mut out) {
                        out.push(c);
                    }
                }
            }
            _ => {
                for c in kana.chars() {
                    out.push(if key == Key::F7 { katakana(c) } else { c });
                }
            }
        }
        self.word_len = out.len;
    }

    fn push_kana(&mut self, kana: &str) {
        if self.reading_len + kana.len() <= READING {
            self.reading[self.reading_len..self.reading_len + kana.len()].copy_from_slice(kana.as_bytes());
            self.reading_len += kana.len();
        }
    }

    fn before(&self, index: usize) -> Token {
        if index == 0 { Token { right: self.context, ..Token::EMPTY } } else { self.tokens[index - 1] }
    }

    fn segment_end(&self) -> usize {
        let mut end = self.active + 1;
        while end < self.token_count && self.tokens[end].attach {
            end += 1;
        }
        end
    }

    // context は、未確定の文字列の手前にある文字
    fn start_sentence(&mut self, context: &[u8], capacity: usize) -> bool {
        self.context = self.committed;
        if !self.replace_sentence(0, context, protocol::sentence(self.context), capacity) {
            return false;
        }
        self.active = 0;
        self.converting = true;
        true
    }

    // 選んでいる文節の終わりを一字動かす要求。動かせなければ None
    fn resize(&self, grow: bool) -> Option<u64> {
        let previous = self.before(self.active);
        let start = previous.reading_end as usize;
        let end = self.tokens[self.segment_end() - 1].reading_end as usize;
        let reading = &self.reading[..self.reading_len];
        let boundary = if grow {
            if end == reading.len() {
                return None;
            }
            let mut next = end + 1;
            while reading.get(next).is_some_and(|byte| byte & 0xC0 == 0x80) {
                next += 1;
            }
            next
        } else {
            let mut next = end - 1;
            while reading[next] & 0xC0 == 0x80 {
                next -= 1;
            }
            if next == start {
                return None;
            }
            next
        };
        Some(protocol::resize(previous.right, (boundary - start) as u8))
    }

    // 指定した文節より前を残し、読みから変換し直した部分だけを置き換える。
    fn replace_sentence(&mut self, index: usize, context: &[u8], request: u64, capacity: usize) -> bool {
        let mut packet = [0; PACKET];
        let mut tokens = [Token::EMPTY; MAX_TOKENS];
        let mut text = [0; MAX_TEXT];
        let prefix = self.before(index);
        let reading_start = prefix.reading_end as usize;
        let text_start = prefix.text_end as usize;
        let reading = &self.reading[reading_start..self.reading_len];
        let Some(mut records) = (self.convert_sentence)(context, reading, &[], request, &mut packet).and_then(|n| packet.get(..n)) else {
            return false;
        };
        let (mut count, mut used, mut before) = (0, 0, 0);
        while !records.is_empty() {
            let Some((mut token, word)) = Token::read(records) else { return false };
            let end = token.reading_end as usize;
            if index + count == MAX_TOKENS || end <= before || end > reading.len()
                || reading.get(end).is_some_and(|byte| byte & 0xC0 == 0x80)
                || text_start + used + word.len() > self.sentence.len().min(capacity)
            {
                return false;
            }
            text[used..used + word.len()].copy_from_slice(word);
            used += word.len();
            // 句読点も左右キーで単独で選べるようにする。長音は語の一部として残す。
            if token.attach {
                let part = &reading[before..end];
                if part != "ー".as_bytes() && !punctuation(part).is_empty() {
                    token.attach = false;
                }
            }
            token.reading_end += prefix.reading_end;
            token.text_end = (text_start + used) as u16;
            tokens[count] = token;
            count += 1;
            before = end;
            records = &records[HEADER + word.len()..];
        }
        if count == 0 || before != reading.len() {
            return false;
        }
        // 手で区切った文節は、内部で何語に分かれていても一つの読みで候補を引く。
        // 文脈に使う品詞は先頭の左と末尾の右を残す。
        let boundary = if request >> 48 == protocol::RESIZE >> 48 {
            Some(prefix.reading_end + (request >> 16) as u8)
        } else if !named_symbols(reading).is_empty() {
            // 「さんてんりーだー」なども、記号の名前だけを打ったときは全体で引く。
            Some(self.reading_len as u8)
        } else {
            None
        };
        if let Some(boundary) = boundary {
            let Some(last) = tokens[..count].iter().position(|t| t.reading_end == boundary) else { return false };
            tokens[last].left = tokens[0].left;
            tokens[last].attach = false;
            tokens.copy_within(last..count, 0);
            count -= last;
        }
        self.sentence[text_start..text_start + used].copy_from_slice(&text[..used]);
        self.tokens[index..index + count].copy_from_slice(&tokens[..count]);
        self.token_count = index + count;
        true
    }

    fn alternative<'a>(&self, left: &[u8], rank: u16, packet: &'a mut [u8]) -> Option<(Token, &'a [u8])> {
        let before = self.before(self.active);
        let selected = self.tokens[self.active];
        let reading = &self.reading[before.reading_end as usize..selected.reading_end as usize];
        let context = self.context(left, before.text_end as usize);
        let after = &self.sentence[selected.text_end as usize..self.before(self.token_count).text_end as usize];
        let request = protocol::alternative(before.right, self.next(self.active), rank);
        let n = (self.convert_sentence)(context, reading, after, request, packet)?;
        Token::read(packet.get(..n)?)
    }

    fn update_candidates(&mut self, left: &[u8], capacity: usize) {
        self.candidates.count = 0;
        self.more = false;
        if self.token_count == 0 {
            if self.converting && self.form.is_none() {
                let start = self.index / ROWS * ROWS;
                for i in start..start + ROWS {
                    let Some((word, len)) = self.lookup_word(i) else { break };
                    self.candidates.push(&word[..len], Token::EMPTY, i == self.index);
                }
            }
            return;
        }
        self.first_token = self.tokens[self.active];
        let start = self.before(self.active).text_end as usize;
        let end = self.first_token.text_end as usize;
        self.first_len = end - start;
        self.first[..self.first_len].copy_from_slice(&self.sentence[start..end]);
        // 変換の結果を先に出す。ほかの候補は言語モデルの計算が要るので、キーを待つ間に足す
        self.load_page(0, left, capacity, 1);
    }

    // page ページ目の候補を、上から need 行まで作る（続きは idle が作る）。
    // 先頭のページでも次のページでもなければ、手前のページの分を数えて飛ばすので、全部作る
    fn load_page(&mut self, page: usize, left: &[u8], capacity: usize, need: usize) {
        self.candidates.count = 0;
        let (mut need, mut skip) = (need, 0);
        if page == 0 {
            self.next_rank = 0;
            self.candidates.push(&self.first[..self.first_len], self.first_token, true);
        } else if page != self.page + 1 {
            self.next_rank = 0;
            (need, skip) = (ROWS, page * ROWS - 1);
        }
        self.page = page;
        self.more = true;
        self.fill(left, capacity, need, skip);
    }

    // 今のページの候補を、need 行まで作る。計算の要らない候補（記号）は、続けて全部足す
    fn fill(&mut self, left: &[u8], capacity: usize, need: usize, mut skip: usize) {
        while self.more && (self.candidates.count < need.min(ROWS) || (self.next_rank as usize) < self.symbols().len()) {
            self.step(left, capacity, &mut skip);
        }
    }

    // 選んでいる語の読みが記号なら、その候補
    fn symbols(&self) -> &'static [&'static str] {
        let from = self.before(self.active).reading_end as usize;
        symbol_choices(&self.reading[from..self.tokens[self.active].reading_end as usize])
    }

    // 今のページに、次の順位の候補を足す。候補が尽きるか、ページが埋まったら、more を false にする。
    // 先頭の表記と重複する候補や入力欄に収まらない候補は、ページを数えるときにも飛ばす。
    fn step(&mut self, left: &[u8], capacity: usize, skip: &mut usize) {
        let start = self.before(self.active).text_end as usize;
        let end = self.tokens[self.active].text_end as usize;
        let room = capacity.min(MAX_TEXT) - (self.shown - (end - start));
        let symbols = self.symbols();
        let rank = self.next_rank as usize;
        let mut packet = [0; HEADER + READING];
        // 記号は固定順で出し、その後ろに辞書の候補を重複なしで続ける。
        let (token, word) = if let Some(symbol) = symbols.get(rank) {
            (self.first_token, symbol.as_bytes())
        } else {
            let Some(found) = self.alternative(left, (rank - symbols.len()) as u16, &mut packet) else {
                self.more = false;
                return;
            };
            if symbols.iter().any(|s| s.as_bytes() == found.1) {
                self.next_rank += 1;
                return;
            }
            found
        };
        self.next_rank += 1;
        if word == &self.first[..self.first_len] || word.len() > room {
            return;
        }
        if *skip > 0 {
            *skip -= 1;
            return;
        }
        self.candidates.push(word, token, false);
        self.more = self.candidates.count < ROWS;
    }

    fn select_row(&mut self, i: usize, capacity: usize) {
        if self.token_count == 0 {
            self.convert(self.index / ROWS * ROWS + i);
        } else {
            let token = self.candidates.tokens[i];
            let word = self.candidates.words[i];
            if !self.replace_word(token, &word[..self.candidates.lengths[i]], capacity) {
                return;
            }
        }
        self.candidates.current = i;
    }

    fn replace_word(&mut self, mut token: Token, word: &[u8], capacity: usize) -> bool {
        let index = self.active;
        let selected = self.tokens[index];
        let before = self.before(index);
        let start = before.text_end as usize;
        let end = selected.text_end as usize;
        let old_len = self.before(self.token_count).text_end as usize;
        let new_len = old_len - (end - start) + word.len();
        if new_len > self.sentence.len().min(capacity) {
            return false;
        }
        self.sentence.copy_within(end..old_len, start + word.len());
        self.sentence[start..start + word.len()].copy_from_slice(word);
        for token in &mut self.tokens[index + 1..self.token_count] {
            token.text_end = (token.text_end as usize - (end - start) + word.len()) as u16;
        }
        token.reading_end = selected.reading_end;
        token.text_end = (start + word.len()) as u16;
        token.attach = selected.attach;
        self.tokens[index] = token;
        true
    }

    // index 番目の候補にする。辞書の候補が尽きたら、カタカナ、ひらがなの順に出して、最初に戻る
    fn convert(&mut self, index: usize) {
        if !self.converting {
            self.converting = true;
            self.count = usize::MAX;
        }
        if let Some((word, len)) = self.lookup_word(index) {
            self.word = word;
            self.word_len = len;
            self.index = index;
        } else if index != 0 {
            self.convert(0);
        }
    }

    fn lookup_word(&mut self, index: usize) -> Option<([u8; WORD], usize)> {
        let reading = &self.reading[..self.reading_len];
        let mut word = [0; WORD];
        let symbols = punctuation(reading);
        if !symbols.is_empty() {
            let symbol = symbols.get(index)?;
            word[..symbol.len()].copy_from_slice(symbol.as_bytes());
            return Some((word, symbol.len()));
        }
        if index < self.count {
            if let Some(len) = (self.lookup)(reading, index, &mut word) {
                return Some((word, len));
            }
            self.count = index;
        }
        let extra = index - self.count;
        let symbols = named_symbols(reading);
        if let Some(symbol) = symbols.get(extra) {
            word[..symbol.len()].copy_from_slice(symbol.as_bytes());
            return Some((word, symbol.len()));
        }
        match extra - symbols.len() {
            0 => {
                let mut len = 0;
                for c in core::str::from_utf8(reading).ok()?.chars() {
                    len += katakana(c).encode_utf8(&mut word[len..]).len();
                }
                Some((word, len))
            }
            1 => {
                word[..reading.len()].copy_from_slice(reading);
                Some((word, reading.len()))
            }
            _ => None,
        }
    }

    // 入力欄にある未確定の文字列を、今の内容に書き換える
    fn show(&mut self, buffer: &mut [u8], len: &mut usize, cursor: &mut usize) {
        buffer.copy_within(*cursor..*len, *cursor - self.shown);
        *cursor -= self.shown;
        *len -= self.shown;
        let parts = if self.token_count != 0 {
            [&self.sentence[..self.before(self.token_count).text_end as usize], &[][..]]
        } else if self.converting {
            [&self.word[..self.word_len], &[][..]]
        } else {
            [&self.reading[..self.reading_len], self.romaji.pending()]
        };
        let start = *cursor;
        for part in parts {
            if insert(buffer, len, cursor, part) < part.len() {
                break;
            }
        }
        self.shown = *cursor - start;
        if self.shown == 0 {
            self.clear(); // バッファがいっぱいで入らなかったら、打ったかなも捨てる
        }
    }

    fn commit(&mut self, buffer: &mut [u8], len: &mut usize, cursor: &mut usize) {
        self.finish_romaji();
        self.show(buffer, len, cursor);
        // 続けて打つ文は、確定した末尾の語につなぐ。文を終えたあとは、文頭から。
        let text = core::str::from_utf8(&buffer[*cursor - self.shown..*cursor]).unwrap_or_default();
        self.committed = match (text.chars().next_back(), self.token_count) {
            (None, _) => self.committed,
            (Some('。' | '！' | '？'), _) => 0,
            (Some(_), 0) => protocol::UNKNOWN,
            (Some(_), count) => self.tokens[count - 1].right,
        };
        self.clear();
    }
}

// 日本語を打っているときの記号
fn symbol(c: u8) -> Option<&'static str> {
    Some(match c {
        b',' => "、",
        b'.' => "。",
        b'[' => "「",
        b']' => "」",
        b'/' => "・",
        b'?' => "？",
        b'!' => "！",
        b'~' => "〜",
        b'-' => "ー",
        _ => return None,
    })
}

// 先頭は入力した記号。対応する開き括弧と閉じ括弧は同じ番号にする。
fn punctuation(reading: &[u8]) -> &'static [&'static str] {
    match core::str::from_utf8(reading).unwrap_or_default() {
        "「" => &["「", "【", "『", "（", "［", "〈", "《", "〔", "｛", "“", "["],
        "」" => &["」", "】", "』", "）", "］", "〉", "》", "〕", "｝", "”", "]"],
        "\"" => &["\"", "“", "”", "「", "」"],
        "'" => &["'", "‘", "’", "′"],
        "(" => &["(", "（", "「", "【", "『"],
        ")" => &[")", "）", "」", "】", "』"],
        "、" => &["、", "，", ",", "・", "；"],
        "。" => &["。", "．", ".", "…", "‥", "……"],
        "・" => &["・", "／", "/", "｜", "|", "…", "※"],
        "ー" => &["ー", "−", "-", "―", "‐", "─", "→", "←"],
        "〜" => &["〜", "~", "−", "―"],
        "！" => &["！", "!", "！？", "！！"],
        "？" => &["？", "?", "？！", "？？"],
        ":" => &[":", "：", "；", "・", "…"],
        ";" => &[";", "；", "：", "、"],
        "_" => &["_", "＿", "─", "―"],
        "\\" => &["\\", "￥", "／", "/"],
        "|" => &["|", "｜", "／", "・", "│"],
        "<" => &["<", "＜", "〈", "《", "≦", "←"],
        ">" => &[">", "＞", "〉", "》", "≧", "→"],
        "=" => &["=", "＝", "≠", "≒", "⇒"],
        "+" => &["+", "＋", "±", "×", "÷"],
        "*" => &["*", "＊", "※", "×", "★", "☆"],
        _ => &[],
    }
}

fn symbol_choices(reading: &[u8]) -> &'static [&'static str] {
    let names = named_symbols(reading);
    if names.is_empty() { punctuation(reading) } else { names }
}

fn named_symbols(reading: &[u8]) -> &'static [&'static str] {
    match core::str::from_utf8(reading).unwrap_or_default() {
        "かっこ" => &["（）", "「」", "【】", "『』", "［］", "〈〉", "《》", "〔〕", "｛｝", "()"],
        "やじるし" => &["→", "←", "↑", "↓", "⇒", "⇔"],
        "きごう" => &["※", "○", "●", "◎", "△", "▲", "□", "■", "◇", "◆", "☆", "★", "♪", "〒"],
        "さんてんりーだー" => &["…", "……", "‥"],
        "くてん" => &["。", "．", "."],
        "とうてん" => &["、", "，", ","],
        "すらっしゅ" => &["／", "/"],
        "はいふん" => &["‐", "-", "−", "―"],
        "なかぐろ" => &["・"],
        "こめじるし" => &["※"],
        "ほし" => &["☆", "★"],
        "まる" => &["○", "●", "◎", "。"],
        _ => &[],
    }
}

fn ascii(c: &u8) -> &str {
    core::str::from_utf8(core::slice::from_ref(c)).unwrap_or_default()
}

fn katakana(c: char) -> char {
    if ('ぁ'..='ゖ').contains(&c) { char::from_u32(c as u32 + 0x60).unwrap_or(c) } else { c }
}

// ぁ〜ゔ の半角カナ（U+FF60 からの位置。0x40 は濁点、0x80 は半濁点が付く）
const HALF_KANA: [u8; 84] = [
    0x07, 0x11, 0x08, 0x12, 0x09, 0x13, 0x0A, 0x14, 0x0B, 0x15, 0x16, 0x56,
    0x17, 0x57, 0x18, 0x58, 0x19, 0x59, 0x1A, 0x5A, 0x1B, 0x5B, 0x1C, 0x5C,
    0x1D, 0x5D, 0x1E, 0x5E, 0x1F, 0x5F, 0x20, 0x60, 0x21, 0x61, 0x0F, 0x22,
    0x62, 0x23, 0x63, 0x24, 0x64, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x6A,
    0xAA, 0x2B, 0x6B, 0xAB, 0x2C, 0x6C, 0xAC, 0x2D, 0x6D, 0xAD, 0x2E, 0x6E,
    0xAE, 0x2F, 0x30, 0x31, 0x32, 0x33, 0x0C, 0x34, 0x0D, 0x35, 0x0E, 0x36,
    0x37, 0x38, 0x39, 0x3A, 0x3B, 0x3C, 0x3C, 0x12, 0x14, 0x06, 0x3D, 0x53,
];

fn half_kana(c: char, out: &mut Writer) -> bool {
    let code = match c {
        'ぁ'..='ゔ' => HALF_KANA[c as usize - 'ぁ' as usize],
        '。' => 0x01,
        '「' => 0x02,
        '」' => 0x03,
        '、' => 0x04,
        '・' => 0x05,
        'ー' => 0x10,
        _ => return false,
    };
    let half = |offset: u8| char::from_u32(0xFF60 + offset as u32).unwrap_or(c);
    out.push(half(code & 0x3F));
    match code >> 6 {
        1 => out.push(half(0x3E)),
        2 => out.push(half(0x3F)),
        _ => {}
    }
    true
}

// 入るだけ字を書く
struct Writer<'a> {
    buffer: &'a mut [u8],
    len: usize,
}

impl Writer<'_> {
    fn push(&mut self, c: char) {
        if self.len + c.len_utf8() <= self.buffer.len() {
            self.len += c.encode_utf8(&mut self.buffer[self.len..]).len();
        }
    }
}

// カーソルの位置に、入るだけ（文字の途中では切らずに）入れる。入れた長さを返す
fn insert(buffer: &mut [u8], len: &mut usize, cursor: &mut usize, text: &[u8]) -> usize {
    let mut fit = text.len().min(buffer.len() - *len);
    while fit < text.len() && text[fit] & 0xC0 == 0x80 {
        fit -= 1;
    }
    buffer.copy_within(*cursor..*len, *cursor + fit);
    buffer[*cursor..*cursor + fit].copy_from_slice(&text[..fit]);
    *cursor += fit;
    *len += fit;
    fit
}
