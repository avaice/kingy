// 計測の本体。Kingy のアプリと Mac の両方から呼ぶ。
use crate::ime::protocol::{ALTERNATIVE, HEADER, MAX_TEXT, PACKET, RESIZE};
use crate::lm::{Arena, Engine, Model};
use crate::rerank::Rerank;
use crate::sentence;
use core::fmt::Write;

pub struct Env {
    pub now: fn() -> u64, // ナノ秒
    pub say: fn(&str),
}

pub struct Line {
    pub bytes: [u8; 200],
    pub len: usize,
}

impl Write for Line {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let room = self.bytes.len() - self.len;
        let part = &text.as_bytes()[..text.len().min(room)];
        self.bytes[self.len..self.len + part.len()].copy_from_slice(part);
        self.len += part.len();
        Ok(())
    }
}

macro_rules! say {
    ($env:expr, $($part:tt)*) => {{
        let mut line = Line { bytes: [0; 200], len: 0 };
        let _ = write!(line, $($part)*);
        ($env.say)(core::str::from_utf8(&line.bytes[..line.len]).unwrap_or("?"));
    }};
}

// ミリ秒を小数一桁で。
struct Ms(u64);

impl core::fmt::Display for Ms {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}.{}", self.0 / 1_000_000, self.0 % 1_000_000 / 100_000)
    }
}

const SENTENCES: [&str; 6] = [
    "きょうはいいてんきですね、あしたもはれるといいな。",
    "わたしはきのうともだちとえいがをみにいって、そのあとでばんごはんをたべました",
    "らいしゅうのかいぎのしりょうをあしたまでにおくってください",
    "このきかいのせいのうをくわしくしらべてからこうにゅうをけんとうします",
    "しんかんせんでとうきょうからおおさかまでにじかんはんかかる",
    "あたらしいぱそこんをかったので、ふるいほうはおとうとにゆずることにした",
];
const CONTEXT: &str = "会議は午後三時から始まる予定で、資料は前日までに全員へ配ることになっている。";
const SLICE: u64 = 4_000_000; // キーを待つ間に進める時間（apps/kingy の dictionary.rs と同じ）
const UNKNOWN: u64 = 0xffff; // 手前の語の品詞が分からない
const LIST: usize = 5; // 候補の一覧に出す数（shared/ime.rs の ROWS）

#[derive(Default)]
struct Tally {
    count: u64,
    time: (u64, u64), // 合計と最大（ナノ秒）
    steps: u64,
}

impl Tally {
    fn add(&mut self, time: u64, steps: u64) {
        self.count += 1;
        self.time = (self.time.0 + time, self.time.1.max(time));
        self.steps += steps;
    }
}

impl core::fmt::Display for Tally {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let count = self.count.max(1);
        write!(f, "avg {} max {} ms, {}.{} chars", Ms(self.time.0 / count), Ms(self.time.1), self.steps / count, self.steps * 10 / count % 10)
    }
}

// 文を一字ずつ打ち、打つたびに先読みを終えてから次を打ったときの、打鍵ごとの計算と、変換のときに残る計算。
// direct は、先読みなしで変換したとき。
// list は、変換のあとで、先頭の語の候補の一覧を作り終えるまで（変換の結果を出したあと、キーを待つ間に進める計算）。
// next と resize は、変換のあとで、先頭の語の次の候補を出すときと、先頭の文節を一字伸ばすとき（ready は、先読みを終えていたとき）。
pub fn typing(env: &Env, arena: &mut Arena, data: &[u8], model: &'static [u8]) -> bool {
    let Some(dictionary) = sentence::Dictionary::open(data) else {
        say!(env, "type: no dictionary");
        return false;
    };
    let Some(scratch) = arena.take::<u8>(size_of::<sentence::Scratch>()) else { return false };
    let scratch = unsafe { &mut *(scratch.as_mut_ptr() as *mut sentence::Scratch) };
    let mut open = || Rerank::new(Model::open(model)?, arena);
    let (Some(mut typed), Some(mut direct)) = (open(), open()) else {
        say!(env, "type: bad model");
        return false;
    };
    let (mut first, mut key, mut convert, mut whole) = (Tally::default(), Tally::default(), Tally::default(), Tally::default());
    let mut list = Tally::default();
    let mut later = [(Tally::default(), Tally::default()), (Tally::default(), Tally::default())];
    let (mut gap, mut differ) = (0, 0);
    for reading in SENTENCES {
        let ends = reading.char_indices().map(|(offset, ch)| offset + ch.len_utf8());
        for (index, end) in ends.enumerate() {
            let (start, steps) = ((env.now)(), typed.steps());
            typed.aim(CONTEXT.as_bytes(), &reading.as_bytes()[..end], b"", UNKNOWN);
            // SLICE ずつ進める（合間に、キーが来ていないかを見る）。
            loop {
                let slice = (env.now)();
                let done = typed.work(&dictionary, b"", scratch, 1, false, &mut || (env.now)() - slice < SLICE);
                // 入力を再確認できるのは work から戻ったとき。
                gap = gap.max((env.now)() - slice);
                if done {
                    break;
                }
            }
            let tally = if end == reading.len() { &mut convert } else if index == 0 && first.count == 0 { &mut first } else { &mut key };
            tally.add((env.now)() - start, typed.steps() - steps);
        }
        let (start, steps) = ((env.now)(), direct.steps());
        direct.aim(CONTEXT.as_bytes(), reading.as_bytes(), b"", UNKNOWN);
        direct.work(&dictionary, b"", scratch, 1, false, &mut || true);
        whole.add((env.now)() - start, direct.steps() - steps);
        differ += (typed.result(0) != direct.result(0)) as u32;

        // 変換結果の、先頭の語のあとの文字と、先頭の文節の終わり。
        let mut records = [0; PACKET];
        let used = typed.result(0).map_or(0, |found| {
            records[..found.len()].copy_from_slice(found);
            found.len()
        });
        if used < HEADER || direct.result(0).is_none() {
            say!(env, "type: missing conversion for {reading}");
            return false;
        }
        let head = records[0] as usize;
        let mut rest = &records[HEADER + records[6] as usize..used];
        let next = if rest.len() >= HEADER { u16::from_le_bytes([rest[1], rest[2]]) } else { 0 };
        let (mut after, mut after_len) = ([0; MAX_TEXT], 0);
        let (mut segment, mut attached) = (head, true);
        while rest.len() >= HEADER {
            let len = rest[6] as usize;
            attached &= rest[5] != 0;
            if attached {
                segment = rest[0] as usize;
            }
            after[after_len..after_len + len].copy_from_slice(&rest[HEADER..HEADER + len]);
            after_len += len;
            rest = &rest[HEADER + len..];
        }
        let grow = reading[segment..].chars().next().map(|ch| RESIZE | UNKNOWN | ((segment + ch.len_utf8()) as u64) << 16);
        let (start, steps) = ((env.now)(), direct.steps());
        direct.aim(CONTEXT.as_bytes(), &reading.as_bytes()[..head], &after[..after_len], ALTERNATIVE | UNKNOWN | (next as u64) << 16);
        direct.work(&dictionary, b"", scratch, LIST, false, &mut || true);
        list.add((env.now)() - start, direct.steps() - steps);
        for (choice, resize) in &mut later {
            let (start, steps) = ((env.now)(), typed.steps());
            typed.aim(CONTEXT.as_bytes(), &reading.as_bytes()[..head], &after[..after_len], ALTERNATIVE | UNKNOWN | (next as u64) << 16);
            typed.work(&dictionary, b"", scratch, 2, false, &mut || true);
            choice.add((env.now)() - start, typed.steps() - steps);
            let Some(request) = grow else { continue };
            let (start, steps) = ((env.now)(), typed.steps());
            typed.aim(CONTEXT.as_bytes(), reading.as_bytes(), b"", request);
            typed.work(&dictionary, b"", scratch, 1, false, &mut || true);
            resize.add((env.now)() - start, typed.steps() - steps);
        }
    }
    say!(env, "type: first key {first} (context {} chars)", CONTEXT.chars().count());
    say!(env, "type: key {key}");
    say!(env, "type: convert {convert}");
    say!(env, "type: direct {whole}");
    say!(env, "type: list {list}");
    let [(next, resize), (ready_next, ready_resize)] = later;
    say!(env, "type: next {next}");
    say!(env, "type: resize {resize}");
    say!(env, "type: ready next {ready_next}");
    say!(env, "type: ready resize {ready_resize}");
    say!(env, "type: gap {} ms  held {} chars  differ {differ}  memory {} KB", Ms(gap), typed.held(), Rerank::bytes(&Model::open(model).unwrap().shape) / 1024);
    differ == 0
}

// 計算した確からしさと文字の番号を、assets/ime/lm.check（tools/ime_lm_export.py が書いた値）と比べる。
pub fn check(env: &Env, arena: &mut Arena, data: &'static [u8], expected: &str) -> bool {
    let Some(mut engine) = Model::open(data).and_then(|model| Engine::new(model, 128, arena)) else {
        say!(env, "check: bad model");
        return false;
    };
    let (mut scores, mut wrong, mut chars, mut other, mut spent) = (0u32, 0u32, 0u32, 0u32, 0u64);
    for line in expected.lines() {
        let mut fields = line.split('\t');
        let (kind, left, right) = (fields.next(), fields.next().unwrap_or(""), fields.next().unwrap_or(""));
        if fields.next().is_some() || left.is_empty() || right.is_empty() {
            return false;
        }
        if kind == Some("T") {
            let size = engine.model.shape.classes * engine.model.shape.members;
            let mut ids = left.split(' ').map(|word| {
                word.parse::<u16>().ok().filter(|&id| usize::from(id) < size)
            });
            let Some(Some(first)) = ids.next() else { return false };
            if ids.clone().count() >= engine.model.length || ids.clone().count() != right.split(' ').count() {
                return false;
            }
            engine.start(first);
            let mut node = 0;
            for id in ids {
                let Some(id) = id else { return false };
                node = engine.add(node, id);
            }
            let start = (env.now)();
            engine.run(&mut || true);
            spent += (env.now)() - start;
            let mut wanted = right.split(' ').map(|word| word.parse::<i32>().ok());
            for node in 1..engine.len {
                scores += 1;
                wrong += (wanted.next() != Some(Some(engine.score[node]))) as u32;
            }
        } else if kind == Some("C") {
            if left.split(' ').count() != right.split(' ').count() { return false; }
            let codes = left.split(' ').map(|word| u32::from_str_radix(word, 16).ok().and_then(char::from_u32));
            for (ch, id) in codes.zip(right.split(' ').map(|word| word.parse::<u16>().ok())) {
                chars += 1;
                other += (ch.map(|ch| engine.model.id(ch)) != id || id.is_none()) as u32;
            }
        } else {
            return false;
        }
    }
    if scores == 0 || chars == 0 {
        say!(env, "check: missing comparisons");
        return false;
    }
    say!(env, "check: scores {scores} wrong {wrong}  chars {chars} wrong {other}  {} ms per char", Ms(spent / (scores as u64 + 16).max(1)));
    wrong == 0 && other == 0
}
