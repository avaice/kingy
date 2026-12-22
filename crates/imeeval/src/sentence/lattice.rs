// convert が読みの各位置から伸ばす辺を、同じ規則で取り出す。
use super::{Dictionary, Source, Token, user_tokens};

pub struct Edge {
    pub end: usize, // 辺が終わる位置（文字数）
    pub text: Vec<u8>,
    pub left: u16,
    pub right: u16,
    pub cost: i32,
    pub leading: i32, // 文頭に置いたときに足すコスト
}

pub fn edges(dictionary: &Dictionary<'_>, user: &[u8], reading: &str) -> Vec<Vec<Edge>> {
    let bytes = reading.as_bytes();
    let offsets: Vec<usize> = reading.char_indices().map(|(offset, _)| offset).chain([bytes.len()]).collect();
    let mut all = Vec::new();
    for pos in 0..offsets.len() - 1 {
        let offset = offsets[pos];
        let mut out = Vec::new();
        let mut emit = |len: usize, token: Token| {
            if let Ok(end) = offsets.binary_search(&(offset + len)) && end > pos {
                out.push(Edge {
                    end,
                    text: token.text(dictionary, user, bytes).to_vec(),
                    left: token.left,
                    right: token.right,
                    cost: i32::from(token.cost),
                    leading: token.leading_cost(),
                });
            }
        };
        user_tokens(dictionary, user, &bytes[offset..], &mut emit);
        dictionary.prefixes(&bytes[offset..], &mut emit);
        let len = offsets[pos + 1] - offset;
        let punctuation = matches!(&bytes[offset..offset + len], b"\xe3\x80\x81" | b"\xe3\x80\x82" | b"\xef\xbc\x81" | b"\xef\xbc\x9f");
        emit(len, Token::neutral(Source::Reading, offset, len, if punctuation { 0 } else { 16000 }, punctuation));
        all.push(out);
    }
    all
}

pub fn connection(dictionary: &Dictionary<'_>, right: u16, left: u16) -> i32 {
    dictionary.cost(right, left)
}
