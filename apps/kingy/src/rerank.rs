// 文変換の上位の候補と、語の候補を、言語モデルで並べ直す。
// 打っている間に aim で対象を伝えて work を少しずつ進めておくと、変換のときに残る計算が減る。
use crate::ime::protocol::{ALTERNATIVE, HEADER, MAX_READING, PACKET, RESIZE};
use crate::lm::{Arena, Engine, MAX_LENGTH, Model, NONE, Shape};
use crate::sentence::{self, Dictionary, Scratch};

const TOP: usize = 20; // 並べ直す候補の数
const BOUNDED: usize = 10; // 文節の終わりを指定した変換（RESIZE）で並べ直す候補の数
const AFTER: usize = 4; // 語の候補のあとに続けて読ませる文字数
const NODES: usize = 1024; // 覚えておく文字の数
const LIMIT: usize = 64; // 文脈として読ませておく文字の上限（モデルが読める長さの残りが、候補の分）
const FRESH: usize = 32; // 文脈を読ませ直すときの文字数
const WEIGHT: i64 = 500; // 確からしさ（自然対数）の 1 を、コストの単位（1/500）にしたもの
const FINE: i64 = 64; // score の単位（1/64）
const _: () = assert!(LIMIT < NODES && LIMIT < MAX_LENGTH);

#[derive(Clone, Copy)]
struct Candidate {
    cost: i32,
    used: usize,  // records のバイト数
    chars: usize, // 表記の文字数
    len: usize,   // 読ませる文字数（文脈と合わせて、モデルが読める長さまで）
    end: usize,   // total に入れた文字数
    node: u16,    // end 文字を読ませたところ
    total: i64,   // FINE × コスト − WEIGHT × 入れた分の score。全部入れたときに小さい候補から選ぶ
    ranked: bool, // 順位が決まった
}

pub struct Rerank {
    engine: Engine,
    ids: [u16; LIMIT], // 読ませてある文脈。木の 0 番（根）から depth 個が、この並び
    depth: usize,
    context: [u16; MAX_LENGTH], // aim に渡された文脈の末尾
    context_len: usize,
    reading: [u8; MAX_READING],
    reading_len: usize,
    request: u64,
    after: [u16; AFTER], // 語の候補のあとに続く文字
    after_len: usize,
    listed: bool, // 今の読みの候補を作った
    count: usize,
    order: [u8; TOP], // 順位が決まった候補。total の小さい順
    ranked: usize,
    overflowed: bool, // 今の対象を選んでいる間に、木がいっぱいになった
    forced: u64,      // 木に入りきらず、途中の点で選んだ回数（計測用）
    candidates: [Candidate; TOP],
    chars: &'static mut [u16],  // 候補ごとに MAX_LENGTH
    records: &'static mut [u8], // 候補ごとに PACKET
}

impl Rerank {
    // new に渡す場所の大きさ。
    pub fn bytes(shape: &Shape) -> usize {
        NODES * (shape.node() + 16) + 16 * (shape.d + shape.hidden) + TOP * (2 * MAX_LENGTH + PACKET) + 4096
    }

    pub fn new(model: Model, arena: &mut Arena) -> Option<Self> {
        let engine = Engine::new(model, NODES, arena)?;
        Some(Self {
            engine,
            ids: [0; LIMIT],
            depth: 1,
            context: [0; MAX_LENGTH],
            context_len: 1,
            reading: [0; MAX_READING],
            reading_len: 0,
            request: 0,
            after: [0; AFTER],
            after_len: 0,
            listed: true,
            count: 0,
            order: [0; TOP],
            ranked: 0,
            overflowed: false,
            forced: 0,
            candidates: [Candidate { cost: 0, used: 0, chars: 0, len: 0, end: 0, node: NONE, total: 0, ranked: false }; TOP],
            chars: arena.take(TOP * MAX_LENGTH)?,
            records: arena.take(TOP * PACKET)?,
        })
    }

    // 語の追加や削除は候補と順位にだけ影響する。文脈の計算は引き続き使える。
    pub fn invalidate_words(&mut self) {
        self.listed = false;
        self.count = 0;
        self.ranked = 0;
        self.overflowed = false;
    }

    // 変換する読みと、その手前にある文字を伝える。空の context は、段落の先頭。
    // request が語の候補（ALTERNATIVE。rank は 0 にしておく）なら、after は、その語のあとに続く文字。
    pub fn aim(&mut self, context: &[u8], reading: &[u8], after: &[u8], request: u64) {
        let mut start = context.len();
        let mut count = 0;
        while start > 0 && count < MAX_LENGTH {
            start -= 1;
            count += usize::from(context[start] & 0xC0 != 0x80);
        }
        let mut want = [0; MAX_LENGTH];
        let mut len = 0;
        for ch in core::str::from_utf8(&context[start..]).unwrap_or("").chars().take(MAX_LENGTH) {
            want[len] = self.engine.model.id(ch);
            len += 1;
        }
        let len = len.max(1);
        let same = want[..len] == self.context[..self.context_len];
        let mut next = [0; AFTER];
        let mut next_len = 0;
        for ch in core::str::from_utf8(after).unwrap_or("").chars().take(AFTER) {
            next[next_len] = self.engine.model.id(ch);
            next_len += 1;
        }
        let target = reading == &self.reading[..self.reading_len] && request == self.request && next[..next_len] == self.after[..self.after_len];
        if same && target {
            return;
        }
        if !target {
            self.reading_len = reading.len().min(MAX_READING);
            self.reading[..self.reading_len].copy_from_slice(&reading[..self.reading_len]);
            self.request = request;
            (self.after, self.after_len) = (next, next_len);
            // 長すぎる読みは、並べ直さない。
            self.listed = reading.len() > MAX_READING;
            self.count = 0;
        }
        if !same {
            self.context = want;
            self.context_len = len;
            self.chain();
        }
        self.overflowed = false;
        self.rewind();
    }

    // 読ませてある文脈を、今の context に合わせて、木を文脈だけにする。前の文脈の先頭 kept 文字のあとに、
    // context の末尾 added 文字が続く形なら、読ませてある分を使う。
    fn chain(&mut self) {
        let want = self.context;
        let len = self.context_len;
        for added in 0..len.min(LIMIT) {
            let mut kept = self.depth.min(len - added).min(LIMIT - added);
            while kept > 0 && want[len - added - kept..len - added] != self.ids[..kept] {
                kept -= 1;
            }
            if kept == 0 || kept + added < FRESH.min(len) {
                continue;
            }
            // 確定した文字は、候補として読ませてあることが多い。
            let mut nodes: [u16; LIMIT] = core::array::from_fn(|index| index as u16);
            let mut depth = kept;
            for &id in &want[len - added..len] {
                let Some(node) = self.engine.child(nodes[depth - 1], id) else { break };
                (nodes[depth], self.ids[depth]) = (node, id);
                depth += 1;
            }
            self.engine.mark(nodes[depth - 1]);
            self.engine.sweep();
            self.depth = depth;
            // 候補の末尾はスコアだけが求まっていることがある。子より先に計算する。
            self.engine.want(depth as u16 - 1);
            want[len - added + depth - kept..len].iter().for_each(|&id| self.extend(id));
            return;
        }
        // 読ませ直す。
        let ids = &want[len - len.min(FRESH)..len];
        self.engine.start(ids[0]);
        (self.ids[0], self.depth) = (ids[0], 1);
        ids[1..].iter().for_each(|&id| self.extend(id));
    }

    // 文脈を一文字伸ばす（木が文脈だけのとき）。
    fn extend(&mut self, id: u16) {
        self.engine.add(self.depth as u16 - 1, id);
        self.ids[self.depth] = id;
        self.depth += 1;
    }

    // 木を、文脈と、今の候補が通る文字だけにする。
    fn collect(&mut self) {
        let end = self.depth as u16 - 1;
        self.engine.mark(end);
        for (candidate, chars) in self.candidates[..self.count].iter().zip(self.chars.chunks_exact(MAX_LENGTH)) {
            let mut node = end;
            for &ch in &chars[..candidate.len] {
                match self.engine.child(node, ch) {
                    Some(next) => node = next,
                    None => break,
                }
            }
            self.engine.mark(node);
        }
        self.engine.sweep();
        for candidate in &mut self.candidates[..self.count] {
            candidate.node = self.engine.moved(candidate.node);
        }
    }

    // 候補を、まだ一文字も読ませていないところに戻す。
    fn rewind(&mut self) {
        let end = self.depth as u16 - 1;
        let room = self.engine.model.length - self.depth;
        for candidate in &mut self.candidates[..self.count] {
            candidate.len = candidate.chars.min(room);
            candidate.end = 0;
            candidate.node = end;
            candidate.total = FINE * candidate.cost as i64;
            candidate.ranked = false;
        }
        self.ranked = 0;
    }

    fn list(&mut self, dictionary: &Dictionary<'_>, user: &[u8], scratch: &mut Scratch) {
        self.listed = true;
        let (model, candidates, chars, records) = (&self.engine.model, &mut self.candidates, &mut *self.chars, &mut *self.records);
        let after = &self.after[..self.after_len];
        let top = if self.request >> 48 == RESIZE >> 48 { BOUNDED } else { TOP };
        let mut count = 0;
        let mut visit = |cost: i32, found: &[u8]| {
            records[count * PACKET..][..found.len()].copy_from_slice(found);
            let ids = &mut chars[count * MAX_LENGTH..][..MAX_LENGTH];
            let mut len = 0;
            let mut rest = found;
            while rest.len() >= HEADER {
                let size = rest[6] as usize;
                for ch in core::str::from_utf8(&rest[HEADER..HEADER + size]).unwrap_or("").chars() {
                    if len < MAX_LENGTH {
                        ids[len] = model.id(ch);
                        len += 1;
                    }
                }
                rest = &rest[HEADER + size..];
            }
            for &id in after {
                if len < MAX_LENGTH {
                    ids[len] = id;
                    len += 1;
                }
            }
            candidates[count] = Candidate { cost, used: found.len(), chars: len, len: 0, end: 0, node: NONE, total: 0, ranked: false };
            count += 1;
            count < top
        };
        let reading = &self.reading[..self.reading_len];
        if self.request >> 48 == ALTERNATIVE >> 48 {
            sentence::alternatives(dictionary, user, reading, self.request, &mut visit);
        } else {
            sentence::paths(dictionary, user, reading, self.request, scratch, &mut visit);
        }
        self.count = count;
        self.rewind();
    }

    fn rank(&mut self, index: usize) {
        self.candidates[index].ranked = true;
        self.order[self.ranked] = index as u8;
        self.ranked += 1;
    }

    // 上から need 番目までの順位を決める計算を、more が false を返すまで進める。決め終えたら true。
    // 順位の決まっていない候補のうち、total のいちばん小さいものから一文字ずつ読ませる。
    // score は 0 以下なので、全部読ませた候補が最小になったら、それが次の順位。
    // spare なら、木がいっぱいになったところで、何も捨てずにやめる（true を返す）。
    pub fn work(
        &mut self, dictionary: &Dictionary<'_>, user: &[u8], scratch: &mut Scratch, need: usize, spare: bool, more: &mut dyn FnMut() -> bool,
    ) -> bool {
        if !self.listed {
            self.list(dictionary, user, scratch);
        }
        while self.ranked < need.min(self.count) {
            let mut best = TOP;
            for index in 0..self.count {
                if !self.candidates[index].ranked && (best == TOP || self.candidates[index].total < self.candidates[best].total) {
                    best = index;
                }
            }
            let Candidate { len, end, node, .. } = self.candidates[best];
            if end == len {
                self.rank(best);
                continue;
            }
            if !self.engine.ready(node) {
                self.engine.want(node);
                self.engine.run(more);
                if !self.engine.ready(node) {
                    return false;
                }
            }
            let ch = self.chars[best * MAX_LENGTH + end];
            if self.engine.full() && self.engine.child(node, ch).is_none() {
                // 木がいっぱい。今の候補が通らない文字を捨てる。それでも入りきらなければ、今の点で順位を決める。
                if spare {
                    return true;
                }
                if self.overflowed {
                    self.rank(best);
                    self.forced += 1;
                    continue;
                }
                self.overflowed = true;
                self.collect();
            } else {
                let next = self.engine.grow(node, ch);
                let candidate = &mut self.candidates[best];
                candidate.total -= WEIGHT * self.engine.score[next as usize] as i64;
                candidate.end += 1;
                candidate.node = next;
            }
            if !more() {
                return false;
            }
        }
        true
    }

    // 上から rank 番目（0 が先頭）の候補（sentence::convert と同じ形式）。順位が決まっていなければ None。
    pub fn result(&self, rank: usize) -> Option<&[u8]> {
        (rank < self.ranked).then(|| {
            let index = self.order[rank] as usize;
            &self.records[index * PACKET..][..self.candidates[index].used]
        })
    }

    // モデルに読ませた文字の数（計測用）。
    #[allow(dead_code)]
    pub fn steps(&self) -> u64 {
        self.engine.steps
    }

    #[allow(dead_code)]
    pub fn forced(&self) -> u64 {
        self.forced
    }

    // 覚えている文字の数（計測用）。
    #[allow(dead_code)]
    pub fn held(&self) -> usize {
        self.engine.len
    }
}
