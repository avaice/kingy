// 簡潔なトライから接頭辞を引き、Viterbi で読み全体を変換する。
use crate::ime::protocol::{
    ALTERNATIVE, HEADER, MAX_READING, MAX_TEXT, MAX_TOKENS, PACKET, RESIZE, UNKNOWN,
};
use core::mem::MaybeUninit;

const AT_POSITION: usize = 64;
const MAX_CLASSES: usize = 4096;
const MAX_ALTERNATIVES: usize = 64;
const KEEP: usize = 8192; // 上位の経路を探すために覚える語の数
const STEPS: usize = 2048; // 文末から戻る途中の経路の数
const SEEN: usize = 2 * STEPS;
const RESULTS: usize = 32; // 上位の経路として返す数
const MARGIN: i32 = 12000; // 最小のコストからこれより離れた経路は探さない
const MAX_WORD: usize = 96; // 読みと表記のバイト数の上限（tools/bake_sentence_dict.py と同じ）
const PUNCTUATION: &str = "ー、。！？・「」『』（）…〜"; // 読みの符号は、ひらがなが 1〜86、続けてこの並び

fn u16_at(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn u32_at(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

// ビット列。256 ビットごとに、そこまでの 1 の数が付いている。
#[derive(Clone, Copy)]
struct Bits<'a> {
    len: usize,
    words: &'a [u8],
    ranks: &'a [u8],
}

impl<'a> Bits<'a> {
    fn open(section: &'a [u8]) -> Option<Self> {
        let len = u32_at(section.get(..4)?) as usize;
        let (words, ranks) = section[4..].split_at_checked(4 * len.div_ceil(32))?;
        (ranks.len() >= 4 * (len.div_ceil(32) / 8 + 1)).then_some(Self { len, words, ranks })
    }

    fn word(&self, index: usize) -> u32 {
        self.words.get(4 * index..4 * index + 4).map_or(0, u32_at)
    }

    fn get(&self, index: usize) -> bool {
        index < self.len && self.word(index / 32) >> (index % 32) & 1 != 0
    }

    // index より前にある 1 の数。
    fn rank(&self, index: usize) -> usize {
        let block = index / 256;
        let mut count = self.ranks.get(4 * block..4 * block + 4).map_or(0, u32_at) as usize;
        for word in block * 8..index / 32 {
            count += self.word(word).count_ones() as usize;
        }
        count + (self.word(index / 32) & ((1 << (index % 32)) - 1)).count_ones() as usize
    }

    // index から続く 1 の数。
    fn run(&self, start: usize) -> usize {
        let mut index = start;
        loop {
            let room = 32 - index % 32;
            let ones = (!(self.word(index / 32) >> (index % 32))).trailing_zeros() as usize;
            index += ones;
            if ones < room {
                return index - start;
            }
        }
    }

    // 値が one のビットのうち、k 番目（0 から数える）の位置。
    fn select(&self, one: bool, k: usize) -> Option<usize> {
        let before = |block: usize| {
            let ones = u32_at(&self.ranks[4 * block..]) as usize;
            if one { ones } else { (256 * block).saturating_sub(ones) }
        };
        let (mut low, mut high) = (0, self.ranks.len() / 4);
        while high - low > 1 {
            let middle = (low + high) / 2;
            if before(middle) <= k {
                low = middle;
            } else {
                high = middle;
            }
        }
        let mut count = before(low);
        for index in low * 8..low * 8 + 8 {
            let mut word = if one { self.word(index) } else { !self.word(index) };
            let ones = word.count_ones() as usize;
            if k < count + ones {
                for _ in count..k {
                    word &= word - 1;
                }
                let position = index * 32 + word.trailing_zeros() as usize;
                return (position < self.len).then_some(position);
            }
            count += ones;
        }
        None
    }
}

pub struct Dictionary<'a> {
    keys: Bits<'a>, // 読みのトライ（LOUDS）。節は幅優先で数え、根が 0
    key_labels: &'a [u8],
    key_ends: Bits<'a>, // 読みの終わりの節
    firsts: Bits<'a>,   // 読みごとの最初の語
    tokens: &'a [u8],
    pairs: &'a [u8],
    values: Bits<'a>, // 表記のトライ
    value_labels: &'a [u8],
    defaults: &'a [u8], // 連接コストの、行ごとの既定値
    starts: &'a [u8],
    blocks: &'a [u8],
    costs: &'a [u8],
    widths: [u32; 3], // 語の中の、品詞の組・コスト・表記のビット数
    columns: usize,
    rows: usize,
    stride: usize,
    // 左右の品詞
    noun: (u16, u16),    // ユーザー辞書の語と、品詞が分からない前後の語
    unknown: (u16, u16), // 辞書にない字
    number: (u16, u16),  // 数字
}

impl<'a> Dictionary<'a> {
    pub fn open(data: &'a [u8]) -> Option<Self> {
        let (header, mut rest) = data.split_at_checked(72)?;
        if &header[..4] != b"KIM5" {
            return None;
        }
        let class = |at: usize| (u16_at(&header[at..]), u16_at(&header[at + 2..]));
        let mut section = |index: usize| {
            let (part, after) = rest.split_at_checked(u32_at(&header[24 + 4 * index..]) as usize)?;
            rest = after;
            Some(part)
        };
        let dictionary = Self {
            keys: Bits::open(section(0)?)?,
            key_labels: section(1)?,
            key_ends: Bits::open(section(2)?)?,
            firsts: Bits::open(section(3)?)?,
            tokens: section(4)?,
            pairs: section(5)?,
            values: Bits::open(section(6)?)?,
            value_labels: section(7)?,
            defaults: section(8)?,
            starts: section(9)?,
            blocks: section(10)?,
            costs: section(11)?,
            widths: [header[20], header[21], header[22]].map(u32::from),
            columns: u16_at(&header[4..]) as usize,
            rows: u16_at(&header[6..]) as usize,
            stride: (u16_at(&header[4..]) as usize).div_ceil(32),
            noun: class(8),
            unknown: class(12),
            number: class(16),
        };
        let Self { columns, rows, stride, widths, .. } = dictionary;
        (columns != 0 && rows != 0 && columns <= MAX_CLASSES && rows <= MAX_CLASSES
            && [dictionary.noun, dictionary.unknown, dictionary.number].iter()
                .all(|&(left, right)| (left as usize) < columns && (right as usize) < rows)
            && widths[1] <= 15 && widths.iter().sum::<u32>() <= 56
            && dictionary.defaults.len() >= 2 * rows && dictionary.starts.len() >= 4 * rows
            && dictionary.blocks.len() >= 6 * rows * stride)
            .then_some(dictionary)
    }

    fn cost(&self, previous: u16, next: u16) -> i32 {
        let previous = previous as usize;
        let next = next as usize;
        // 既定値と違う升だけ、ビットが立っている。値は、行の先頭から数えた順に並ぶ。
        let block = 6 * (previous * self.stride + next / 32);
        let Some(block) = self.blocks.get(block..block + 6) else { return 30000 };
        let bits = u32_at(block);
        let mask = 1 << (next % 32);
        let value = if bits & mask == 0 {
            self.defaults.get(2 * previous..2 * previous + 2)
        } else {
            let index = u32_at(&self.starts[4 * previous..]) as usize + u16_at(&block[4..]) as usize
                + (bits & (mask - 1)).count_ones() as usize;
            self.costs.get(2 * index..2 * index + 2)
        };
        value.map_or(30000, |bytes| u16_at(bytes) as i16 as i32)
    }

    fn token(&self, index: usize) -> Option<Token> {
        let [pair_bits, cost_bits, word_bits] = self.widths;
        let bit = index.checked_mul((pair_bits + cost_bits + word_bits) as usize)?;
        let record = u64::from_le_bytes(self.tokens.get(bit / 8..bit / 8 + 8)?.try_into().unwrap()) >> (bit % 8);
        let field = |shift: u32, bits: u32| (record >> shift & ((1 << bits) - 1)) as u32;
        let pair = 4 * field(0, pair_bits) as usize;
        let pair = self.pairs.get(pair..pair + 4)?;
        let left = u16_at(pair) & 0x7fff;
        let right = u16_at(&pair[2..]);
        ((left as usize) < self.columns && (right as usize) < self.rows).then_some(Token {
            word: field(pair_bits + cost_bits, word_bits),
            left,
            right,
            cost: field(pair_bits, cost_bits) as i16,
            len: 0,
            attach: u16_at(pair) & 0x8000 != 0,
            source: Source::Dictionary,
        })
    }

    fn prefixes(&self, reading: &[u8], mut emit: impl FnMut(usize, Token)) {
        let mut node = 0;
        let mut children = 0; // 節の子が並ぶビットの位置
        for (offset, ch) in core::str::from_utf8(reading).unwrap_or_default().char_indices() {
            let label = match ch {
                'ぁ'..='ゖ' => ch as usize - 0x3040,
                _ => match PUNCTUATION.chars().position(|punctuation| punctuation == ch) {
                    Some(index) => 87 + index,
                    None => return,
                },
            };
            // 位置 p のビットが表す子は、節 p - node + 1。ラベルは節 1 から並ぶ。
            let first = children + 1 - node;
            let Some(labels) = self.key_labels.get(first - 1..first - 1 + self.keys.run(children)) else { return };
            let Ok(index) = labels.binary_search(&(label as u8)) else { return };
            node = first + index;
            let Some(end) = self.keys.select(false, node - 1) else { return };
            children = end + 1;
            if self.key_ends.get(node) {
                let Some(mut index) = self.firsts.select(true, self.key_ends.rank(node)) else { return };
                loop {
                    if let Some(token) = self.token(index) {
                        emit(offset + ch.len_utf8(), token);
                    }
                    index += 1;
                    if index >= self.firsts.len || self.firsts.get(index) {
                        break;
                    }
                }
            }
        }
    }

    // 表記のトライを節から根へたどり、字を前から並べ直す。
    fn surface<'b>(&self, mut node: usize, out: &'b mut [u8; MAX_WORD]) -> &'b [u8] {
        let mut units = [0; MAX_WORD];
        let mut count = 0;
        while node != 0 {
            if node >= self.values.len || count == units.len() {
                return &[];
            }
            let (Some(label), Some(position)) = (self.value_labels.get(2 * node - 2..2 * node), self.values.select(true, node - 1)) else {
                return &[];
            };
            units[count] = u16_at(label);
            count += 1;
            // 節 node を表す 1 より前にある 0 の数が、親の番号。
            node = position + 1 - node;
        }
        let mut len = 0;
        for &unit in units[..count].iter().rev() {
            let Some(ch) = char::from_u32(unit as u32).filter(|ch| len + ch.len_utf8() <= out.len()) else { return &[] };
            len += ch.encode_utf8(&mut out[len..]).len();
        }
        &out[..len]
    }
}

fn katakana<'b>(kana: &[u8], out: &'b mut [u8]) -> &'b [u8] {
    let mut len = 0;
    for ch in core::str::from_utf8(kana).unwrap_or_default().chars() {
        let ch = if ('ぁ'..='ゖ').contains(&ch) { char::from_u32(ch as u32 + 0x60).unwrap_or(ch) } else { ch };
        if len + ch.len_utf8() > out.len() {
            break;
        }
        len += ch.encode_utf8(&mut out[len..]).len();
    }
    &out[..len]
}

#[derive(Clone, Copy)]
enum Source {
    Dictionary,
    User,
    Reading,
}

#[derive(Clone, Copy)]
struct Token {
    word: u32, // 辞書の語は表記（0 が読みそのまま、1 が読みのカタカナ、ほかは表記のトライの節 + 1）。ユーザー辞書の語は user の中の位置
    left: u16,
    right: u16,
    cost: i16,
    len: u8, // ユーザー辞書の語のバイト数
    attach: bool,
    source: Source,
}

impl Token {
    // 読みをそのまま出す。
    fn reading((left, right): (u16, u16), cost: i16) -> Self {
        Self { word: 0, len: 0, cost, attach: false, source: Source::Reading, left, right }
    }

    // span は、この語が受け持つ読み。
    fn text<'b>(self, dictionary: &Dictionary<'_>, user: &'b [u8], span: &'b [u8], buffer: &'b mut [u8; MAX_WORD]) -> &'b [u8] {
        match (self.source, self.word as usize) {
            (Source::User, start) => user.get(start..start + self.len as usize).unwrap_or_default(),
            (Source::Reading, _) | (Source::Dictionary, 0) => span,
            (Source::Dictionary, 1) => katakana(span, buffer),
            (Source::Dictionary, word) => dictionary.surface(word - 1, buffer),
        }
    }

    // 同じ読みの語どうしで、表記が同じか。辞書の語は、表記が同じなら番号も同じ。
    fn same(self, other: Self, dictionary: &Dictionary<'_>, user: &[u8], reading: &[u8]) -> bool {
        if let (Source::Dictionary, Source::Dictionary) = (self.source, other.source) {
            return self.word == other.word;
        }
        let (mut a, mut b) = ([0; MAX_WORD], [0; MAX_WORD]);
        self.text(dictionary, user, reading, &mut a) == other.text(dictionary, user, reading, &mut b)
    }
}

fn user_tokens(dictionary: &Dictionary<'_>, user: &[u8], reading: &[u8], mut emit: impl FnMut(usize, Token)) {
    for line in user.split(|&c| c == b'\n') {
        let Some(space) = line.iter().position(|&c| c == b' ') else { continue };
        let word = line[space + 1..].trim_ascii();
        if space > 0 && reading.starts_with(&line[..space]) && !word.is_empty()
            && word.len() <= MAX_WORD && core::str::from_utf8(word).is_ok()
        {
            emit(space, Token {
                word: (word.as_ptr() as usize - user.as_ptr() as usize) as u32,
                len: word.len() as u8,
                left: dictionary.noun.0,
                right: dictionary.noun.1,
                cost: -6000,
                attach: false,
                source: Source::User,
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

// 上位の経路を探すために覚えておく語。
#[derive(Clone, Copy)]
struct Kept {
    token: Token,
    reach: i32, // 文頭からこの語までの最小のコスト
    next: u16,  // 同じ位置で終わる次の語（番号 + 1。0 は終わり）
    start: u8,
}

// 文末から戻る途中の経路。
#[derive(Clone, Copy)]
struct Step {
    total: i32, // 文頭までつないだときの最小のコスト
    spent: i32, // この語より後ろのコスト
    hash: u32,  // この語から文末までの、語の並び
    kept: u16,
    next: u16, // 一つ後ろの語の Step（番号 + 1。0 は文末）
}

// Reused while interrupts are disabled. Valid with every byte zero.
pub struct Scratch {
    rows: [Row; MAX_TOKENS + 1],
    predecessors: [Predecessor; MAX_CLASSES],
    kept: [Kept; KEEP],
    ends: [u16; MAX_TOKENS + 1], // その位置で終わる最初の語（番号 + 1）
    steps: [Step; STEPS],
    heap: [u16; STEPS], // total の小さい順に取り出す
    seen: [u64; SEEN],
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

// 読みの文字の位置と、文節の切れ目の指定。
struct Layout {
    offsets: [usize; MAX_TOKENS + 1],
    end: usize,
    boundary: usize, // 先頭の文節の終わり（文字の位置。指定がなければ 0）
}

// 読みの各位置から語を伸ばし、位置ごとに、右の品詞ごとの最小のコストを rows に残す。
// keep なら、上位の経路を探すために、伸ばした語を kept に覚える。伸ばした語の数も返す（KEEP を超えた分は覚えていない）。
fn forward(
    dictionary: &Dictionary<'_>, user: &[u8], reading: &[u8], request: u64, scratch: &mut Scratch, keep: bool,
) -> Option<(Layout, usize)> {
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
    let previous = match request as u16 {
        UNKNOWN => dictionary.noun.1,
        previous => previous,
    };
    if previous as usize >= dictionary.rows {
        return None;
    }
    let boundary = ((request >> 16) as u32) as usize;
    let boundary_pos = *positions.get(boundary)? as usize;
    if (request >> 48 != 0 && boundary == 0) || boundary_pos > end {
        return None;
    }
    for row in &mut scratch.rows[..=end] {
        row.count = 0;
        row.worst = 0;
    }
    for entry in &mut scratch.predecessors[..dictionary.columns] {
        entry.at = 0;
    }
    if keep {
        scratch.ends[..=end].fill(0);
    }
    let bos = Token::reading((0, previous), 0);
    scratch.rows[0].offer(State { token: bos, score: 0, previous: 0 });

    let mut kept = 0;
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
            let cached = &mut scratch.predecessors[token.left as usize];
            if cached.at != pos as u8 + 1 {
                let (slot, score) = previous.iter().enumerate()
                    .map(|(slot, state)| (slot, state.score + dictionary.cost(state.token.right, token.left)))
                    .min_by_key(|&(_, score)| score).unwrap();
                *cached = Predecessor { slot: slot as u8, score, at: pos as u8 + 1 };
            }
            let best = *cached;
            let score = best.score + i32::from(token.cost);
            future[stop - pos - 1].offer(State { score, token, previous: (pos * AT_POSITION + best.slot as usize) as u16 });
            if keep {
                if let Some(slot) = scratch.kept.get_mut(kept) {
                    *slot = Kept { token, reach: score, next: scratch.ends[stop], start: pos as u8 };
                    scratch.ends[stop] = kept as u16 + 1;
                }
                kept += 1;
            }
        };
        user_tokens(dictionary, user, tail, &mut emit);
        dictionary.prefixes(tail, &mut emit);
        let digit = reading[offset].is_ascii_digit();
        emit(offsets[pos + 1] - offset, Token::reading(if digit { dictionary.number } else { dictionary.unknown }, 16000));
    }
    Some((Layout { offsets, end, boundary: boundary_pos }, kept))
}

// rows をたどって、コストが最小の経路を、後ろの語から順に返す。
fn best(dictionary: &Dictionary<'_>, scratch: &Scratch, end: usize) -> Option<([(usize, Token); MAX_TOKENS], usize)> {
    let (mut slot, _) = scratch.rows[end].states().iter().enumerate()
        .min_by_key(|&(_, state)| state.score + dictionary.cost(state.token.right, 0))?;
    let mut path = [(0, Token::reading((0, 0), 0)); MAX_TOKENS];
    let mut start = path.len();
    let mut pos = end;
    while pos != 0 {
        let state = scratch.rows[pos].states()[slot];
        start -= 1;
        path[start] = (pos, state.token);
        pos = state.previous as usize / AT_POSITION;
        slot = state.previous as usize % AT_POSITION;
    }
    Some((path, start))
}

// 経路（語の終わりの位置と語）を、文節の列にして out に書く。読みをそのまま出す語は、続く分をまとめる。
fn write(
    dictionary: &Dictionary<'_>, user: &[u8], reading: &[u8], layout: &Layout,
    path: impl Iterator<Item = (usize, Token)>, out: &mut [u8],
) -> Option<usize> {
    let mut used = 0;
    let mut text_len = 0;
    let mut path = path.peekable();
    let mut from = 0;
    while let Some((mut pos, mut token)) = path.next() {
        if matches!(token.source, Source::Reading) {
            while let Some(&(next_pos, next)) = path.peek() {
                if pos == layout.boundary || !matches!(next.source, Source::Reading) {
                    break;
                }
                pos = next_pos;
                path.next();
            }
        }
        if layout.boundary != 0 {
            token.attach = from != 0 && (from < layout.boundary || from > layout.boundary && token.attach);
        }
        let mut buffer = [0; MAX_WORD];
        let word = token.text(dictionary, user, &reading[layout.offsets[from]..layout.offsets[pos]], &mut buffer);
        from = pos;
        text_len += word.len();
        if text_len > MAX_TEXT {
            return None;
        }
        used += write_token(&mut out[used..], layout.offsets[pos], token, word)?;
    }
    Some(used)
}

pub fn convert(
    dictionary: &Dictionary<'_>,
    user: &[u8],
    reading: &[u8],
    request: u64,
    out: &mut [u8],
    scratch: &mut Scratch,
) -> Option<usize> {
    let (layout, _) = forward(dictionary, user, reading, request, scratch, false)?;
    let (path, start) = best(dictionary, scratch, layout.end)?;
    write(dictionary, user, reading, &layout, path[start..].iter().copied(), out)
}

// 文末から戻る途中の経路を、total の小さい順に取り出す。取り出した経路も、後ろをたどるために残す。
struct Queue<'a> {
    steps: &'a mut [Step; STEPS],
    heap: &'a mut [u16; STEPS],
    seen: &'a mut [u64; SEEN], // 状態（上位 32 ビット）ごとの、入れた中で最小の order（取り出したら 0）
    made: usize,
    waiting: usize,
    base: i32,  // 最小のコスト
    limit: i32, // これより total の大きい経路は入れない
    full: bool,
}

impl Queue<'_> {
    fn order(&self, total: i32) -> u64 {
        (total - self.base).max(0) as u64 + 1
    }

    // 状態（位置・左の品詞・後ろの語の並び）の置き場。同じ状態には、total の小さいものだけを通す。
    // 状態は 31 ビットに縮めてあるので、まれに別の状態と重なり、高いほうの経路を落とす。
    fn slot(&mut self, state: u32) -> &mut u64 {
        let state = u64::from(state | 1) << 32;
        let mut probe = (state.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 40) as usize % SEEN;
        // 状態の数は STEPS を超えないので、空きは必ずある。
        while self.seen[probe] != 0 && self.seen[probe] >> 32 != state >> 32 {
            probe = (probe + 1) % SEEN;
        }
        if self.seen[probe] == 0 {
            self.seen[probe] = state | 0xffff_ffff;
        }
        &mut self.seen[probe]
    }

    fn push(&mut self, step: Step, state: u32) {
        if step.total > self.limit {
            return;
        }
        if self.made == STEPS {
            self.full = true;
            return;
        }
        let order = self.order(step.total);
        let slot = self.slot(state);
        if order >= *slot & 0xffff_ffff {
            return;
        }
        *slot = *slot >> 32 << 32 | order;
        self.steps[self.made] = step;
        let mut at = self.waiting;
        while at > 0 && self.steps[self.heap[(at - 1) / 2] as usize].total > step.total {
            self.heap[at] = self.heap[(at - 1) / 2];
            at = (at - 1) / 2;
        }
        self.heap[at] = self.made as u16;
        self.made += 1;
        self.waiting += 1;
    }

    fn pop(&mut self) -> Option<u16> {
        let top = *self.heap[..self.waiting].first()?;
        self.waiting -= 1;
        let moved = self.heap[self.waiting];
        let total = |index: u16| self.steps[index as usize].total;
        let mut at = 0;
        loop {
            let mut child = 2 * at + 1;
            if child >= self.waiting {
                break;
            }
            if child + 1 < self.waiting && total(self.heap[child + 1]) < total(self.heap[child]) {
                child += 1;
            }
            if total(self.heap[child]) >= total(moved) {
                break;
            }
            self.heap[at] = self.heap[child];
            at = child;
        }
        self.heap[at] = moved;
        Some(top)
    }
}

// 上位の経路を探した量。
#[allow(dead_code)]
pub struct Search {
    pub words: usize, // 伸ばした語
    pub steps: usize, // 作った途中の経路
    pub full: bool,   // 置き場がいっぱいになって、探しきれなかった
}

fn hash(records: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut records = records;
    while records.len() >= HEADER {
        let len = records[6] as usize;
        for &byte in &records[HEADER..HEADER + len] {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
        }
        records = &records[HEADER + len..];
    }
    hash
}

// 表記の違う変換結果を、コストの低い順に visit（コストと、convert と同じ形式の結果）へ渡す。
// visit が false を返すか、RESULTS 個を渡すか、最小のコストから MARGIN を超えたら終える。
// request は、文の変換か、先頭の文節の終わりの指定（RESIZE）。
pub fn paths(
    dictionary: &Dictionary<'_>, user: &[u8], reading: &[u8], request: u64, scratch: &mut Scratch,
    mut visit: impl FnMut(i32, &[u8]) -> bool,
) -> Option<Search> {
    if request >> 16 != 0 && request >> 48 != RESIZE >> 48 {
        return None;
    }
    let (layout, words) = forward(dictionary, user, reading, request, scratch, true)?;
    let end = layout.end;
    let mut out = [0; PACKET];
    let (path, start) = best(dictionary, scratch, end)?;
    let base = scratch.rows[end].states().iter().map(|state| state.score + dictionary.cost(state.token.right, 0)).min()?;
    let mut search = Search { words, steps: 0, full: words > KEEP };
    // 最小の経路は、必ず最初に渡す。語を覚えきれなかったら、これだけを渡す。
    let used = write(dictionary, user, reading, &layout, path[start..].iter().copied(), &mut out)?;
    let mut results = [0; RESULTS];
    results[0] = hash(&out[..used]);
    let mut found = 1;
    if !visit(base, &out[..used]) || search.full {
        return Some(search);
    }

    let Scratch { kept, ends, steps, heap, seen, .. } = scratch;
    let mix = |hash: u32, word: &Kept| {
        let parts = [word.token.word, word.token.source as u32 | u32::from(word.token.len) << 8 | u32::from(word.start) << 16];
        parts.iter().fold(hash, |hash, part| (hash ^ part).wrapping_mul(0x9e37_79b1).rotate_left(15))
    };
    // 語の並びが同じでも、左の品詞が違えば、手前とのつながりが違う。
    let state = |hash: u32, word: &Kept| (hash ^ u32::from(word.token.left)).wrapping_mul(0x9e37_79b1);
    // 探す幅を、狭い所から広げる。広げるたびに探し直すが、狭いうちに見つかれば、途中の経路が少なくて済む。
    let mut margin = MARGIN / 8;
    let mut floor = i32::MIN; // ここまでのコストの経路は、前の幅で渡してある
    loop {
        seen.fill(0);
        let mut queue = Queue { steps: &mut *steps, heap: &mut *heap, seen: &mut *seen, made: 0, waiting: 0, base, limit: base + margin, full: false };
        let mut index = ends[end];
        while index != 0 {
            let word = kept[index as usize - 1];
            let spent = dictionary.cost(word.token.right, 0);
            let hash = mix(0, &word);
            queue.push(Step { total: word.reach + spent, spent, hash, kept: index - 1, next: 0 }, state(hash, &word));
            index = word.next;
        }
        let mut stopped = false;
        while let Some(top) = queue.pop() {
            let step = queue.steps[top as usize];
            let word = kept[step.kept as usize];
            // 同じ状態には、コストの低い順に着く。最小でないものと、二度目からは調べない。
            let order = queue.order(step.total);
            let slot = queue.slot(state(step.hash, &word));
            if *slot & 0xffff_ffff != order {
                continue;
            }
            *slot = *slot >> 32 << 32;
            if word.start != 0 {
                let mut index = ends[word.start as usize];
                while index != 0 {
                    let before = kept[index as usize - 1];
                    let spent = step.spent + i32::from(word.token.cost) + dictionary.cost(before.token.right, word.token.left);
                    let hash = mix(step.hash, &before);
                    queue.push(Step { total: before.reach + spent, spent, hash, kept: index - 1, next: top + 1 }, state(hash, &before));
                    index = before.next;
                }
                continue;
            }
            // 文頭に着いた。同じ表記をまだ渡していなければ渡す。
            if step.total <= floor {
                continue;
            }
            let mut at = top + 1;
            let chain = core::iter::from_fn(|| {
                let step = *queue.steps.get((at as usize).checked_sub(1)?)?;
                at = step.next;
                let stop = if at == 0 { end } else { kept[queue.steps[at as usize - 1].kept as usize].start as usize };
                Some((stop, kept[step.kept as usize].token))
            });
            let Some(used) = write(dictionary, user, reading, &layout, chain, &mut out) else { continue };
            let hash = hash(&out[..used]);
            if results[..found].contains(&hash) {
                continue;
            }
            results[found] = hash;
            found += 1;
            if !visit(step.total, &out[..used]) || found == RESULTS {
                stopped = true;
                break;
            }
        }
        search.steps = search.steps.max(queue.made);
        search.full |= queue.full;
        if stopped || queue.full || margin >= MARGIN {
            return Some(search);
        }
        floor = base + margin;
        margin *= 2;
    }
}

type Choice = Option<(i32, Token)>;

// 読みの全体に当たる語を、前後の品詞とのコストの低い順に choices へ並べ、その数を返す。表記が同じ語は、低いほうだけ。
fn choices(
    dictionary: &Dictionary<'_>, user: &[u8], reading: &[u8], request: u64, choices: &mut [Choice; MAX_ALTERNATIVES],
) -> Option<usize> {
    core::str::from_utf8(reading).ok()?;
    if request >> 48 != ALTERNATIVE >> 48 || reading.is_empty() || reading.len() > MAX_READING {
        return None;
    }
    let previous = match request as u16 {
        UNKNOWN => dictionary.noun.1,
        previous => previous,
    };
    let next = match (request >> 16) as u16 {
        UNKNOWN => dictionary.noun.0,
        next => next,
    };
    if previous as usize >= dictionary.rows || next as usize >= dictionary.columns {
        return None;
    }

    let mut count = 0;
    let mut emit = |end, token: Token| {
        if end != reading.len() {
            return;
        }
        let score = i32::from(token.cost) + dictionary.cost(previous, token.left) + dictionary.cost(token.right, next);
        let prior = choices[..count].iter().position(|choice: &Choice| {
            choice.unwrap().1.same(token, dictionary, user, reading)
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
    Some(count)
}

// 読みの全体に当たる語を、コストの低い順に visit（コストと、convert と同じ形式の一語）へ渡す。
// visit が false を返したら終える。かなのままの候補は渡さない（candidate は、語のあとに出す）。
pub fn alternatives(
    dictionary: &Dictionary<'_>, user: &[u8], reading: &[u8], request: u64, mut visit: impl FnMut(i32, &[u8]) -> bool,
) -> Option<()> {
    let mut found = [None; MAX_ALTERNATIVES];
    let count = choices(dictionary, user, reading, request, &mut found)?;
    let mut record = [0; HEADER + MAX_WORD];
    for (score, token) in found[..count].iter().flatten() {
        let mut buffer = [0; MAX_WORD];
        let used = write_token(&mut record, reading.len(), *token, token.text(dictionary, user, reading, &mut buffer))?;
        if !visit(*score, &record[..used]) {
            break;
        }
    }
    Some(())
}

// request の rank 番目の候補。語をコストの低い順に出し、尽きたら、かなのままの候補を出す。
pub fn candidate(
    dictionary: &Dictionary<'_>, user: &[u8], reading: &[u8], request: u64, out: &mut [u8],
) -> Option<usize> {
    let mut choices = [None; MAX_ALTERNATIVES];
    let count = self::choices(dictionary, user, reading, request, &mut choices)?;
    let rank = (request >> 32) as u16 as usize;
    let mut buffer = [0; MAX_WORD];
    if let Some((_, token)) = choices.get(rank).copied().flatten() {
        return write_token(out, reading.len(), token, token.text(dictionary, user, reading, &mut buffer));
    }
    let mut wide = [0; MAX_READING];
    let katakana = katakana(reading, &mut wide);
    let mut index = count;
    let kana_choices = if count == 0 { [reading, katakana] } else { [katakana, reading] };
    for (i, word) in kana_choices.into_iter().enumerate() {
        if (i == 1 && word == kana_choices[0])
            || choices[..count].iter().any(|choice| choice.unwrap().1.text(dictionary, user, reading, &mut buffer) == word)
        {
            continue;
        }
        if rank == index {
            return write_token(out, reading.len(), Token::reading(dictionary.unknown, 0), word);
        }
        index += 1;
    }
    None
}
