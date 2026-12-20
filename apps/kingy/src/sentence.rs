// 圧縮トライから接頭辞を引き、Viterbi で読み全体を変換する。
use crate::ime::protocol::{
    ALTERNATIVE, HEADER, MAX_READING, MAX_TEXT, MAX_TOKENS,
};
use core::mem::MaybeUninit;

const NEUTRAL: u16 = u16::MAX;
const AT_POSITION: usize = 64;
const MAX_CLASSES: usize = 4096;
const MAX_ALTERNATIVES: usize = 64;

fn u16_at(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn u24_at(bytes: &[u8]) -> usize {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], 0]) as usize
}

pub struct Dictionary<'a> {
    trie: &'a [u8],
    words: &'a [u8],
    index: &'a [u8],
    tiles: &'a [u8],
    tile_columns: usize,
    columns: usize,
    rows: usize,
    noun_left: u16,
    noun_right: u16,
}

impl<'a> Dictionary<'a> {
    pub fn open(data: &'a [u8]) -> Option<Self> {
        let header = data.get(..24)?;
        if &header[..4] != b"KIM3" {
            return None;
        }
        let size = |start| u32::from_le_bytes(header[start..start + 4].try_into().unwrap()) as usize;
        let (trie, data) = data[24..].split_at_checked(size(4))?;
        let (words, costs) = data.split_at_checked(size(8))?;
        let columns = u16_at(&header[16..]) as usize;
        let rows = u16_at(&header[18..]) as usize;
        let noun_left = u16_at(&header[20..]);
        let noun_right = u16_at(&header[22..]);
        if columns == 0 || rows == 0 || columns > MAX_CLASSES || rows > MAX_CLASSES
            || noun_left as usize >= columns || noun_right as usize >= rows
            || costs.len() != size(12)
        {
            return None;
        }
        let tile_columns = columns.div_ceil(2);
        let (index, tiles) = costs.split_at_checked(3 * rows.div_ceil(4) * tile_columns)?;
        if tiles.is_empty() || !tiles.len().is_multiple_of(16) {
            return None;
        }
        Some(Self { trie, words, index, tiles, tile_columns, columns, rows, noun_left, noun_right })
    }

    fn cost(&self, previous: u16, next: u16) -> i32 {
        if previous == NEUTRAL || next == NEUTRAL {
            return 0;
        }
        let previous = previous as usize;
        let next = next as usize;
        let index = 3 * (previous / 4 * self.tile_columns + next / 2);
        let tile = u24_at(&self.index[index..]);
        let offset = 16 * tile + 2 * (previous % 4 * 2 + next % 2);
        self.tiles.get(offset..offset + 2).map_or(30000, |bytes| u16_at(bytes) as i16 as i32)
    }

    fn prefixes(&self, reading: &[u8], mut emit: impl FnMut(usize, Token)) {
        let mut matched = 0;
        let mut offset = 0;
        while let Some(node) = self.trie.get(offset..).filter(|node| node.len() >= 3) {
            let prefix = node[0] as usize;
            let token_end = 3 + prefix + 10 * node[1] as usize;
            let node_end = token_end + 4 * node[2] as usize;
            let Some(node) = node.get(..node_end) else { break };
            if !reading[matched..].starts_with(&node[3..3 + prefix]) {
                break;
            }
            matched += prefix;
            for entry in node[3 + prefix..token_end].chunks_exact(10) {
                let word = u24_at(entry);
                let left = u16_at(&entry[3..]);
                let right = u16_at(&entry[5..]);
                if (left as usize) < self.columns && (right as usize) < self.rows
                    && let Some(&len) = self.words.get(word)
                    && len > 0 && self.words.get(word + 1..word + 1 + len as usize).is_some()
                {
                    emit(matched, Token {
                        word: (word + 1) as u32,
                        len,
                        left,
                        right,
                        cost: u16_at(&entry[7..]) as i16,
                        attach: entry[9] != 0,
                        source: Source::Dictionary,
                    });
                }
            }
            let Some(&label) = reading.get(matched) else { break };
            let children = &node[token_end..];
            let mut range = 0..children.len() / 4;
            while range.start < range.end {
                let mid = (range.start + range.end) / 2;
                if children[mid * 4] < label {
                    range.start = mid + 1;
                } else {
                    range.end = mid;
                }
            }
            let Some(child) = children.get(range.start * 4..).filter(|child| child.first() == Some(&label)) else {
                break;
            };
            // Children always follow their parents in the file.
            let child = u24_at(&child[1..]);
            if child <= offset {
                break;
            }
            offset = child;
            matched += 1;
        }
    }
}

#[derive(Clone, Copy)]
enum Source {
    Dictionary,
    User,
    Reading,
}

#[derive(Clone, Copy)]
struct Token {
    word: u32,
    left: u16,
    right: u16,
    cost: i16,
    len: u8,
    attach: bool,
    source: Source,
}

impl Token {
    fn neutral(source: Source, word: usize, len: usize, cost: i16, attach: bool) -> Self {
        Self { word: word as u32, len: len as u8, cost, attach, source, left: NEUTRAL, right: NEUTRAL }
    }

    fn leading_cost(self) -> i32 {
        // 文頭に助詞や助動詞が単独で出るのを抑える。
        if self.attach && self.left != NEUTRAL { 3500 } else { 0 }
    }

    fn text<'a>(self, dictionary: &Dictionary<'a>, user: &'a [u8], reading: &'a [u8]) -> &'a [u8] {
        let start = self.word as usize;
        let bytes = match self.source {
            Source::Dictionary => dictionary.words,
            Source::User => user,
            Source::Reading => reading,
        };
        &bytes[start..start + self.len as usize]
    }
}

fn user_tokens(dictionary: &Dictionary<'_>, user: &[u8], reading: &[u8], mut emit: impl FnMut(usize, Token)) {
    for line in user.split(|&c| c == b'\n') {
        let Some(space) = line.iter().position(|&c| c == b' ') else { continue };
        let word = line[space + 1..].trim_ascii();
        if space > 0 && reading.starts_with(&line[..space]) && !word.is_empty()
            && word.len() <= 96 && core::str::from_utf8(word).is_ok()
        {
            let offset = word.as_ptr() as usize - user.as_ptr() as usize;
            emit(space, Token {
                left: dictionary.noun_left,
                right: dictionary.noun_right,
                ..Token::neutral(Source::User, offset, word.len(), -6000, false)
            });
        }
    }
}

#[derive(Clone, Copy)]
struct State {
    score: i32,
    token: Token,
    previous: u16,
}

struct Row {
    states: [MaybeUninit<State>; AT_POSITION],
    count: usize,
    worst: usize,
}

impl Row {
    fn states(&self) -> &[State] {
        // The first count entries have been written.
        unsafe { core::slice::from_raw_parts(self.states.as_ptr().cast(), self.count) }
    }

    fn offer(&mut self, state: State) {
        let index = if let Some(index) = self.states().iter().position(|s| s.token.right == state.token.right) {
            index
        } else if self.count < AT_POSITION {
            let index = self.count;
            self.count += 1;
            self.states[index].write(state);
            if index == 0 || state.score > self.states()[self.worst].score {
                self.worst = index;
            }
            return;
        } else {
            self.worst
        };
        if state.score < self.states()[index].score {
            self.states[index].write(state);
            if index == self.worst {
                self.worst = self.states().iter().enumerate().max_by_key(|&(_, s)| s.score).unwrap().0;
            }
        }
    }
}

// Reused while interrupts are disabled. Valid with every byte zero.
pub struct Scratch {
    rows: [Row; MAX_TOKENS + 1],
    predecessors: [Predecessor; MAX_CLASSES],
}

#[derive(Clone, Copy)]
struct Predecessor {
    score: i32,
    slot: u8,
    at: u8,
}

fn write_token(out: &mut [u8], after: usize, token: Token, word: &[u8]) -> Option<usize> {
    let size = HEADER + word.len();
    let out = out.get_mut(..size)?;
    out[0] = after as u8;
    out[1..3].copy_from_slice(&token.left.to_le_bytes());
    out[3..5].copy_from_slice(&token.right.to_le_bytes());
    out[5] = u8::from(token.attach);
    out[6] = word.len() as u8;
    out[HEADER..].copy_from_slice(word);
    Some(size)
}

pub fn convert(
    dictionary: &Dictionary<'_>,
    user: &[u8],
    reading: &[u8],
    request: u64,
    out: &mut [u8],
    scratch: &mut Scratch,
) -> Option<usize> {
    let text = core::str::from_utf8(reading).ok()?;
    if reading.is_empty() || reading.len() > MAX_READING {
        return None;
    }
    let mut offsets = [0; MAX_TOKENS + 1];
    let mut positions = [u8::MAX; MAX_READING + 1];
    let mut end = 0;
    for (offset, ch) in text.char_indices() {
        if end == MAX_TOKENS || ch.is_control() {
            return None;
        }
        offsets[end] = offset;
        positions[offset] = end as u8;
        end += 1;
    }
    offsets[end] = reading.len();
    positions[reading.len()] = end as u8;
    let previous = request as u16;
    if previous != NEUTRAL && previous as usize >= dictionary.rows {
        return None;
    }
    let boundary = ((request >> 16) as u32) as usize;
    let boundary_pos = *positions.get(boundary)? as usize;
    if (request != 0 && boundary == 0) || boundary_pos > end {
        return None;
    }
    for row in &mut scratch.rows[..=end] {
        row.count = 0;
        row.worst = 0;
    }
    for entry in &mut scratch.predecessors[..dictionary.columns] {
        entry.at = 0;
    }
    let bos = Token { right: previous, ..Token::neutral(Source::Reading, 0, 0, 0, false) };
    scratch.rows[0].offer(State { token: bos, score: 0, previous: 0 });

    for pos in 0..end {
        let (done, future) = scratch.rows.split_at_mut(pos + 1);
        let previous = done[pos].states();
        let offset = offsets[pos];
        let tail_end = if offset < boundary { boundary } else { reading.len() };
        let tail = &reading[offset..tail_end];
        let mut emit = |bytes: usize, token: Token| {
            let stop = positions[offset + bytes] as usize;
            if stop <= pos || stop > end || previous.is_empty() {
                return;
            }
            let best = |left| {
                let (slot, score) = previous.iter().enumerate()
                    .map(|(slot, state)| (slot, state.score + dictionary.cost(state.token.right, left)))
                    .min_by_key(|&(_, score)| score).unwrap();
                Predecessor { slot: slot as u8, score, at: pos as u8 + 1 }
            };
            let best = if token.left == NEUTRAL {
                best(NEUTRAL)
            } else {
                let cached = &mut scratch.predecessors[token.left as usize];
                if cached.at != pos as u8 + 1 {
                    *cached = best(token.left);
                }
                *cached
            };
            let initial = if pos == 0 && request as u16 == 0 { token.leading_cost() } else { 0 };
            future[stop - pos - 1].offer(State {
                score: best.score + i32::from(token.cost) + initial,
                token,
                previous: (pos * AT_POSITION + best.slot as usize) as u16,
            });
        };
        user_tokens(dictionary, user, tail, &mut emit);
        dictionary.prefixes(tail, &mut emit);
        let bytes = offsets[pos + 1] - offset;
        let punctuation = matches!(&reading[offset..offset + bytes], b"\xe3\x80\x81" | b"\xe3\x80\x82" | b"\xef\xbc\x81" | b"\xef\xbc\x9f");
        emit(bytes, Token::neutral(Source::Reading, offset, bytes, if punctuation { 0 } else { 16000 }, punctuation));
    }

    let (mut slot, _) = scratch.rows[end].states().iter().enumerate()
        .min_by_key(|&(_, state)| state.score + dictionary.cost(state.token.right, 0))?;
    let mut path = [(0, 0); MAX_TOKENS];
    let mut start = path.len();
    let mut pos = end;
    while pos != 0 {
        start -= 1;
        path[start] = (pos, slot);
        let previous = scratch.rows[pos].states()[slot].previous as usize;
        pos = previous / AT_POSITION;
        slot = previous % AT_POSITION;
    }

    let mut used = 0;
    let mut text_len = 0;
    let mut path = path[start..].iter().copied().peekable();
    let mut from = 0;
    while let Some((mut pos, slot)) = path.next() {
        let mut token = scratch.rows[pos].states()[slot].token;
        if matches!(token.source, Source::Reading) && !token.attach {
            while let Some(&(next_pos, next_slot)) = path.peek() {
                let next = scratch.rows[next_pos].states()[next_slot].token;
                if pos == boundary_pos || !matches!(next.source, Source::Reading) || next.attach {
                    break;
                }
                token.len += next.len;
                pos = next_pos;
                path.next();
            }
        }
        if boundary != 0 {
            token.attach = from != 0 && (from < boundary_pos || from > boundary_pos && token.attach);
        }
        from = pos;
        let word = token.text(dictionary, user, reading);
        text_len += word.len();
        if text_len > MAX_TEXT {
            return None;
        }
        used += write_token(&mut out[used..], offsets[pos], token, word)?;
    }
    Some(used)
}

pub fn candidate(
    dictionary: &Dictionary<'_>, user: &[u8], reading: &[u8], request: u64, out: &mut [u8],
) -> Option<usize> {
    let kana = core::str::from_utf8(reading).ok()?;
    if request >> 48 != ALTERNATIVE >> 48 || reading.is_empty() || reading.len() > MAX_READING {
        return None;
    }
    let previous = request as u16;
    let next = (request >> 16) as u16;
    let rank = (request >> 32) as u16 as usize;
    if (previous != NEUTRAL && previous as usize >= dictionary.rows)
        || (next != NEUTRAL && next as usize >= dictionary.columns)
    {
        return None;
    }

    let mut choices = [None; MAX_ALTERNATIVES];
    let mut count = 0;
    let mut emit = |end, token: Token| {
        if end != reading.len() {
            return;
        }
        let word = token.text(dictionary, user, reading);
        let initial = if previous == 0 { token.leading_cost() } else { 0 };
        let score = i32::from(token.cost) + dictionary.cost(previous, token.left) + dictionary.cost(token.right, next) + initial;
        let prior = choices[..count].iter().position(|choice: &Option<(i32, Token)>| {
            choice.unwrap().1.text(dictionary, user, reading) == word
        });
        if let Some(prior) = prior {
            if choices[prior].unwrap().0 <= score {
                return;
            }
            choices.copy_within(prior + 1..count, prior);
            count -= 1;
        }
        let index = choices[..count].partition_point(|choice| choice.unwrap().0 <= score);
        if index < choices.len() {
            count = (count + 1).min(choices.len());
            choices.copy_within(index..count - 1, index + 1);
            choices[index] = Some((score, token));
        }
    };
    user_tokens(dictionary, user, reading, &mut emit);
    dictionary.prefixes(reading, &mut emit);
    if let Some((_, token)) = choices.get(rank).copied().flatten() {
        return write_token(out, reading.len(), token, token.text(dictionary, user, reading));
    }
    let neutral = Token::neutral(Source::Reading, 0, reading.len(), 0, false);
    let mut katakana = [0; MAX_READING];
    let mut len = 0;
    for ch in kana.chars() {
        let ch = if ('ぁ'..='ゖ').contains(&ch) { char::from_u32(ch as u32 + 0x60).unwrap_or(ch) } else { ch };
        len += ch.encode_utf8(&mut katakana[len..]).len();
    }
    let mut index = count;
    let kana_choices = if count == 0 { [reading, &katakana[..len]] } else { [&katakana[..len], reading] };
    for (i, word) in kana_choices.into_iter().enumerate() {
        if (i == 1 && word == kana_choices[0])
            || choices[..count].iter().any(|choice| choice.unwrap().1.text(dictionary, user, reading) == word)
        {
            continue;
        }
        if rank == index {
            return write_token(out, reading.len(), neutral, word);
        }
        index += 1;
    }
    None
}
