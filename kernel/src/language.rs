// 言語の設定。USB メモリの system/config/language.ini に書かれたとおりにする（なければ英語）
//
//   language=ja
use crate::{config, fat32::Fat32};

const CONFIG: &[u8] = b"system/config/language.ini";

// 数は、LANGUAGE システムコールでアプリに返す値
#[derive(Clone, Copy, PartialEq)]
pub enum Language {
    English = 0,
    Japanese = 1,
}

static mut CURRENT: Language = Language::English;

pub fn current() -> Language {
    unsafe { CURRENT }
}

// language.ini を読んで、そのとおりの言語にする。ファイルがなかったり、知らない言語だったりしたら None
pub fn apply(fs: &Fat32) -> Option<()> {
    let mut text = [0; 64];
    let language = match config::value(config::read(fs, CONFIG, &mut text)?, b"language")? {
        b"en" => Language::English,
        b"ja" => Language::Japanese,
        _ => return None,
    };
    unsafe { CURRENT = language };
    Some(())
}

// 今の言語の方を返す
pub fn text(en: &'static [u8], ja: &'static [u8]) -> &'static [u8] {
    match current() {
        Language::English => en,
        Language::Japanese => ja,
    }
}
