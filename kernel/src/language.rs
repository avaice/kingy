// 言語。シェルが設定を読んで SET_LANGUAGE で渡す（渡されるまでは英語）

// 数は、LANGUAGE・SET_LANGUAGE システムコールでやり取りする値
#[derive(Clone, Copy, PartialEq)]
pub enum Language {
    English = 0,
    Japanese = 1,
}

static mut CURRENT: Language = Language::English;

pub fn current() -> Language {
    unsafe { CURRENT }
}

// 知らない数なら None
pub fn set(value: u64) -> Option<()> {
    let language = match value {
        0 => Language::English,
        1 => Language::Japanese,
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
