// DICTIONARY の文章変換で共有する形式。
pub const MAX_READING: usize = 192;
pub const MAX_TOKENS: usize = 64;
pub const MAX_TEXT: usize = 384;
pub const HEADER: usize = 7;
pub const PACKET: usize = MAX_TEXT + MAX_TOKENS * HEADER;
pub const ALTERNATIVE: u64 = 1 << 48;
pub const RESIZE: u64 = 2 << 48;
pub const UNKNOWN: u16 = u16::MAX; // 前後の語の品詞が分からない
pub const AHEAD: usize = 3; // 変換の前に伝えておける読みの数

// 文を変換する。previous は手前の語の右の品詞（0 は文頭）。
pub fn sentence(previous: u16) -> u64 {
    u64::from(previous)
}

pub fn alternative(previous: u16, next: u16, rank: u16) -> u64 {
    ALTERNATIVE | u64::from(previous) | (u64::from(next) << 16) | (u64::from(rank) << 32)
}

// 先頭文節の終わりを、再変換する読みの先頭からのバイト数で指定する。
pub fn resize(previous: u16, boundary: u8) -> u64 {
    RESIZE | u64::from(previous) | (u64::from(boundary) << 16)
}
