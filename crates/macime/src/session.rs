// 入力先ごとの状態。Kingy の入力欄の代わりに、カーソルの手前の文字と未確定の文字列をバッファに持つ。
use crate::ime::{self, Ime};
use crate::keyboard::Key;
use crate::{dictionary, system};
use std::ops::Range;

const BUFFER: usize = 4096;
const CONTEXT: usize = 1024; // 手前の文字を覚えておくバイト数

pub struct Session {
    ime: Ime,
    buffer: [u8; BUFFER], // 手前の文字、最後の操作で確定した文字、未確定の文字列の順
    len: usize,
    context: usize, // 手前の文字の長さ
}

fn lookup(reading: &[u8], index: usize, word: &mut [u8]) -> Option<usize> {
    let found = dictionary::lookup(reading, index).filter(|found| found.len() <= word.len())?;
    word[..found.len()].copy_from_slice(found);
    Some(found.len())
}

fn convert(context: &[u8], reading: &[u8], after: &[u8], request: u64, out: &mut [u8]) -> Option<usize> {
    if reading.is_empty() || reading.len() > ime::protocol::MAX_READING {
        return None;
    }
    dictionary::convert(context, reading, after, request, out)
}

// mac/engine.h のキーの番号
pub fn key(code: u32) -> Option<Key> {
    Some(match code {
        0x20..=0x7E => Key::Character(code as u8),
        0x100 => Key::Enter,
        0x101 => Key::Backspace,
        0x102 => Key::Delete,
        0x103 => Key::Tab,
        0x104 => Key::BackTab,
        0x105 => Key::Escape,
        0x106 => Key::Up,
        0x107 => Key::Down,
        0x108 => Key::Left,
        0x109 => Key::Right,
        0x10A => Key::ShiftLeft,
        0x10B => Key::ShiftRight,
        0x10C => Key::Home,
        0x10D => Key::End,
        0x10E => Key::PageUp,
        0x10F => Key::PageDown,
        0x110 => Key::F6,
        0x111 => Key::F7,
        0x112 => Key::F8,
        0x113 => Key::F9,
        0x114 => Key::F10,
        _ => return None,
    })
}

impl Session {
    pub fn new() -> Self {
        Self {
            ime: Ime::new(lookup, convert, dictionary::prepare, dictionary::ready),
            buffer: [0; BUFFER],
            len: 0,
            context: 0,
        }
    }

    fn slice(&self, range: Range<usize>) -> &str {
        str::from_utf8(&self.buffer[range]).unwrap_or_default()
    }

    fn start(&self) -> usize {
        self.len - self.ime.shown()
    }

    pub fn committed(&self) -> &str {
        self.slice(self.context..self.start())
    }

    pub fn composition(&self) -> &str {
        self.slice(self.start()..self.len)
    }

    // 選んでいる文節（composition の中のバイト位置）
    pub fn selected(&self) -> Range<usize> {
        self.ime.selected().unwrap_or(0..0)
    }

    pub fn candidates(&self) -> impl Iterator<Item = (&str, bool)> {
        self.ime.candidates().rows()
    }

    // 入力先にある、カーソルの手前の文字。覚えている文字の続きでなければ、確定した語につながない
    pub fn set_context(&mut self, text: &str) {
        if self.ime.shown() > 0 {
            return;
        }
        let known = &self.buffer[..self.len];
        let common = known.len().min(text.len());
        if known[known.len() - common..] != text.as_bytes()[text.len() - common..] {
            self.ime.reset();
        }
        let mut from = text.len().saturating_sub(CONTEXT);
        while !text.is_char_boundary(from) {
            from += 1;
        }
        self.len = text.len() - from;
        self.context = self.len;
        self.buffer[..self.len].copy_from_slice(&text.as_bytes()[from..]);
    }

    // 入力先が変わった
    pub fn reset(&mut self) {
        self.ime.reset();
        self.len = 0;
        self.context = 0;
    }

    // 前の操作で確定した文字を手前の文字に移し、古い文字を捨てる
    fn settle(&mut self) {
        self.context = self.start();
        if self.context > CONTEXT {
            let mut from = self.context - CONTEXT;
            while self.buffer[from] & 0xC0 == 0x80 {
                from += 1;
            }
            self.buffer.copy_within(from..self.len, 0);
            self.len -= from;
            self.context -= from;
        }
    }

    // false なら、入力先がそのキーを扱う
    pub fn key(&mut self, key: Key, numpad: bool) -> bool {
        self.settle();
        let mut cursor = self.len;
        if !ime::on() {
            self.ime.handle_key(Key::Kana(Some(true)), false, &mut self.buffer, &mut self.len, &mut cursor);
        }
        let handled = self.ime.handle_key(key, numpad, &mut self.buffer, &mut self.len, &mut cursor);
        if !handled {
            // カーソルの手前がどう変わるか分からない
            self.len = 0;
            self.context = 0;
        }
        handled
    }

    pub fn commit(&mut self) {
        self.settle();
        if self.ime.shown() > 0 {
            self.key(Key::Enter, false);
        }
    }

    // キーを待つ間に呼ぶ。計算が残っているかと、候補の一覧が変わったか
    pub fn idle(&mut self) -> (bool, bool) {
        self.context = self.start();
        let more = system::idle();
        let changed = self.ime.idle(&self.buffer, self.len, self.len);
        (more || changed || self.ime.pending(), changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::Once;

    fn session() -> Session {
        static OPEN: Once = Once::new();
        OPEN.call_once(|| {
            let build = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build");
            assert!(system::open(&build, PathBuf::from("/nonexistent")), "build/sentdict.bin と build/lm.bin がない");
        });
        Session::new()
    }

    // 入力先の代わり。確定した文字を受け取り、扱われなかった文字キーは自分で入れる
    fn press(session: &mut Session, field: &mut String, code: u32) {
        let handled = session.key(key(code).unwrap(), false);
        field.push_str(session.committed());
        match code {
            0x20..=0x7E if !handled => field.push(code as u8 as char),
            _ => {}
        }
        while session.idle().0 {}
    }

    fn typed(session: &mut Session, field: &mut String, text: &str) {
        text.bytes().for_each(|c| press(session, field, c.into()));
    }

    const ENTER: u32 = 0x100;

    #[test]
    #[ignore = "build/sentdict.bin と build/lm.bin を使う（./macime.sh check）"]
    fn engine() {
        // dictionary.rs は状態を一つしか持たないので、順に確かめる
        converts();
        candidates();
        clause();
        cancels();
        context();
        long();
    }

    fn converts() {
        // webapps/memo/test.json と同じ文
        for (romaji, expected) in [
            ("tijinnnoai", "痴人の愛"),
            ("takaku", "高く"),
            ("jikikouteinihakarenomusukodearu", "次期皇帝には彼の息子である"),
        ] {
            let (mut session, mut field) = (session(), String::new());
            typed(&mut session, &mut field, romaji);
            assert_eq!(field, "");
            press(&mut session, &mut field, b' '.into());
            assert_eq!((field.as_str(), session.composition()), ("", expected));
            press(&mut session, &mut field, ENTER);
            assert_eq!((field.as_str(), session.composition()), (expected, ""));
        }
    }

    fn candidates() {
        let (mut session, mut field) = (session(), String::new());
        typed(&mut session, &mut field, "[ ");
        let words: Vec<_> = session.candidates().map(|(word, _)| word.to_string()).collect();
        assert_eq!(words, ["「", "【", "『", "（", "［"]);
        typed(&mut session, &mut field, "2");
        assert_eq!(session.composition(), "【");
        press(&mut session, &mut field, ENTER);
        assert_eq!(field, "【");
        assert_eq!(session.candidates().count(), 0);
    }

    fn clause() {
        let (mut session, mut field) = (session(), String::new());
        typed(&mut session, &mut field, "kyouhaiitenkidesune ");
        let first = session.selected();
        assert_eq!(first.start, 0);
        press(&mut session, &mut field, 0x109);
        assert_eq!(session.selected().start, first.end);
        assert!(session.composition().is_char_boundary(first.end));
    }

    fn cancels() {
        let (mut session, mut field) = (session(), String::new());
        typed(&mut session, &mut field, "kanji ");
        press(&mut session, &mut field, 0x105);
        assert_eq!(session.composition(), "かんじ");
        press(&mut session, &mut field, 0x105);
        assert_eq!((field.as_str(), session.composition()), ("", ""));
        assert!(!session.key(key(ENTER).unwrap(), false));
        typed(&mut session, &mut field, "kan");
        assert_eq!(session.composition(), "かn");
        session.commit();
        assert_eq!(session.committed(), "かん");
    }

    fn context() {
        // 手前の文字で、同音異義語が変わる（crates/imeeval/cases.tsv）
        for (before, expected) in [("川にかかる", "橋"), ("料理を食べるための", "箸")] {
            let (mut session, mut field) = (session(), String::new());
            session.set_context(before);
            typed(&mut session, &mut field, "hasi ");
            assert_eq!(session.composition(), expected);
            press(&mut session, &mut field, ENTER);
            assert_eq!(field, expected);
        }
    }

    // 続けて打っても、確定した文字が欠けたり重なったりしない
    fn long() {
        let (mut session, mut field) = (session(), String::new());
        for _ in 0..200 {
            typed(&mut session, &mut field, "tijinnnoai ");
            press(&mut session, &mut field, ENTER);
        }
        assert_eq!(field, "痴人の愛".repeat(200));
    }
}
