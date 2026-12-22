// 文変換の上位の候補を、言語モデルで並べ直す。
// 打っている間に aim で対象を伝えて work を少しずつ進めておくと、変換のときに残る計算が減る。
use crate::ime::protocol::{HEADER, MAX_READING, PACKET};
use crate::lm::{Arena, Engine, MAX_LENGTH, Model, NONE, Shape};
use crate::sentence::{self, Dictionary, Scratch};

const TOP: usize = 20; // 並べ直す候補の数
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
    total: i64,   // FINE × コスト − WEIGHT × 入れた分の score。全部入れたときに最小の候補を選ぶ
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
    listed: bool, // 今の読みの候補を作った
    count: usize,
    winner: usize, // 選んだ候補（選ぶまでは TOP）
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
            listed: true,
            count: 0,
            winner: TOP,
            overflowed: false,
            forced: 0,
            candidates: [Candidate { cost: 0, used: 0, chars: 0, len: 0, end: 0, node: NONE, total: 0 }; TOP],
            chars: arena.take(TOP * MAX_LENGTH)?,
            records: arena.take(TOP * PACKET)?,
        })
    }

    // 変換する読みと、その手前にある文字を伝える。空の context は、段落の先頭。
    pub fn aim(&mut self, context: &[u8], reading: &[u8], request: u64) {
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
        if same && reading == &self.reading[..self.reading_len] && request == self.request {
            return;
        }
        if reading != &self.reading[..self.reading_len] || request != self.request {
            self.reading_len = reading.len().min(MAX_READING);
            self.reading[..self.reading_len].copy_from_slice(&reading[..self.reading_len]);
            self.request = request;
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
        }
        self.winner = TOP;
    }

    fn list(&mut self, dictionary: &Dictionary<'_>, user: &[u8], scratch: &mut Scratch) {
        self.listed = true;
        let (model, candidates, chars, records) = (&self.engine.model, &mut self.candidates, &mut *self.chars, &mut *self.records);
        let mut count = 0;
        sentence::paths(dictionary, user, &self.reading[..self.reading_len], self.request, scratch, |cost, found| {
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
            candidates[count] = Candidate { cost, used: found.len(), chars: len, len: 0, end: 0, node: NONE, total: 0 };
            count += 1;
            count < TOP
        });
        self.count = count;
        self.rewind();
    }

    // 候補を選ぶ計算を、more が false を返すまで進める。選び終えたら true。
    // total のいちばん小さい候補から一文字ずつ読ませる。score は 0 以下なので、全部読ませた候補が最小になったら、それが答え。
    pub fn work(&mut self, dictionary: &Dictionary<'_>, user: &[u8], scratch: &mut Scratch, more: &mut dyn FnMut() -> bool) -> bool {
        if !self.listed {
            self.list(dictionary, user, scratch);
        }
        while self.winner == TOP && self.count != 0 {
            let mut best = 0;
            for index in 1..self.count {
                if self.candidates[index].total < self.candidates[best].total {
                    best = index;
                }
            }
            let Candidate { len, end, node, .. } = self.candidates[best];
            if end == len {
                self.winner = best;
                break;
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
                // 木がいっぱい。今の候補が通らない文字を捨てる。それでも入りきらなければ、今の点で選ぶ。
                if self.overflowed {
                    self.winner = best;
                    self.forced += 1;
                    break;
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

    // 選んだ候補（sentence::convert と同じ形式）。候補がなければ None。
    pub fn result(&self) -> Option<&[u8]> {
        (self.winner < self.count).then(|| &self.records[self.winner * PACKET..][..self.candidates[self.winner].used])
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
