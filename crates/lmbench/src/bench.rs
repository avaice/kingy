// 計測の本体。Kingy のアプリと Mac の両方から呼ぶ。
use crate::lm::{Arena, Engine, Model, Shape, Weight};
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

const fn shape(layers: usize, d: usize, kv: usize, hidden: usize) -> Shape {
    Shape { layers, d, kv, heads: 8, hidden, classes: 64, members: 128 }
}

pub const SHAPES: [(&str, Shape); 6] = [
    ("2x256", shape(2, 256, 128, 512)),
    ("4x192", shape(4, 192, 96, 384)),
    ("4x256", shape(4, 256, 128, 512)),
    ("4x320", shape(4, 320, 160, 640)),
    ("4x384", shape(4, 384, 192, 768)),
    ("6x512", shape(6, 512, 256, 1024)),
];

fn id(ch: char) -> u16 {
    ((ch as u32).wrapping_mul(2_654_435_761) >> 19) as u16
}

// ミリ秒を小数一桁で。
struct Ms(u64);

impl core::fmt::Display for Ms {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}.{}", self.0 / 1_000_000, self.0 % 1_000_000 / 100_000)
    }
}

// 形ごとに、一文字読むのにかかる時間（文脈が 50 字前後のときと、110 字前後のとき）。重みは乱数。
pub fn shapes<W: Weight>(env: &Env, arena: &mut Arena) {
    for (name, shape) in SHAPES {
        arena.used = 0;
        let mut engine = Engine::new(Model::<W>::random(shape, arena), 128, arena);
        engine.run(&mut || true);
        let mut spans = [0u64; 2];
        let mut last = 0;
        for depth in 1..120 {
            last = engine.add(last, id(char::from_u32(0x4e00 + depth * 7).unwrap_or('一')));
            let start = (env.now)();
            engine.run(&mut || true);
            let spent = (env.now)() - start;
            if (40..60).contains(&depth) {
                spans[0] += spent;
            }
            if (100..120).contains(&depth) {
                spans[1] += spent;
            }
        }
        let rate = shape.body() as u64 * 20 * 1000 / spans[0].max(1); // 100 万回/秒
        say!(env, "step {} {name}: {} ms (ctx 50)  {} ms (ctx 110)  {} M/s  body {} k  weights {} KB  node {} B  sum {}",
            W::NAME, Ms(spans[0] / 20), Ms(spans[1] / 20), rate, shape.body() / 1000,
            (shape.body() * size_of::<W>() + (shape.classes * shape.members + shape.classes) * shape.d) / 1024, shape.node(), engine.sum());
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
const TOP: usize = 20;
const CHARS: usize = 200;
const TOKENS: usize = 64;
const SLICE: u64 = 2_000_000; // 2 ミリ秒ごとに、打鍵が来ていないかを見る想定

#[derive(Clone, Copy)]
enum Policy {
    All,          // 上位の経路を全部読ませる
    Merge(usize), // 最良の経路と同じ語が続くところから、この字数で合流したとみなす
    First,        // 最良の経路と分かれた最初の一字だけ
}

#[derive(Default)]
struct Tally {
    keys: u64,
    stat: (u64, u64), // 合計と最大（ナノ秒）
    model: (u64, u64),
    last: (u64, u64), // 最後の打鍵（そのまま変換キーを押したときの待ち）
    nodes: u64,
    gap: u64, // 打鍵を見に行けない時間の最大
    tree: usize,
}

pub fn sessions<W: Weight>(env: &Env, arena: &mut Arena, data: &[u8], shape: Shape, name: &str) {
    let Some(dictionary) = sentence::Dictionary::open(data) else {
        say!(env, "type: no dictionary");
        return;
    };
    arena.used = 0;
    let scratch = unsafe { &mut *(arena.take::<u8>(size_of::<sentence::Scratch>()).as_mut_ptr() as *mut sentence::Scratch) };
    let chars = arena.take::<u16>(TOP * CHARS);
    let tokens = arena.take::<(u8, u8, u32)>(TOP * TOKENS);
    let mut engine = Engine::new(Model::<W>::random(shape, arena), 4096, arena);
    let policies = [("all", Policy::All), ("merge4", Policy::Merge(4)), ("first", Policy::First)];
    let mut tallies = [Tally::default(), Tally::default(), Tally::default()];
    let mut convert = (0u64, 0u64);
    let mut context = 0;
    for reading in SENTENCES {
        // 左文脈を読ませておく。
        engine.start(0);
        let mut last = 0;
        for ch in CONTEXT.chars() {
            last = engine.add(last, id(ch));
        }
        let start = (env.now)();
        engine.run(&mut || true);
        context = (env.now)() - start;
        let keep = engine.len;
        for ((_, policy), tally) in policies.iter().zip(&mut tallies) {
            engine.keep(keep);
            let mut spent = 0;
            for (offset, ch) in reading.char_indices() {
                let prefix = &reading.as_bytes()[..offset + ch.len_utf8()];
                // 統計の段：上位の経路
                let start = (env.now)();
                let mut count = 0;
                let mut lens = [0usize; TOP];
                let mut parts = [0usize; TOP];
                sentence::paths(&dictionary, b"", prefix, 0xffff, scratch, |_, mut records| {
                    while records.len() >= 7 {
                        let len = records[6] as usize;
                        let text = core::str::from_utf8(&records[7..7 + len]).unwrap_or("");
                        let before = lens[count];
                        for ch in text.chars() {
                            if lens[count] < CHARS {
                                chars[count * CHARS + lens[count]] = id(ch);
                                lens[count] += 1;
                            }
                        }
                        let hash = text.bytes().fold(0x811c_9dc5u32, |hash, byte| (hash ^ byte as u32).wrapping_mul(0x0100_0193));
                        if parts[count] < TOKENS {
                            tokens[count * TOKENS + parts[count]] = (records[0], (lens[count] - before) as u8, hash);
                            parts[count] += 1;
                        }
                        records = &records[7 + len..];
                    }
                    count += 1;
                    count < TOP
                });
                let stat = (env.now)() - start;
                if matches!(policy, Policy::All) {
                    let mut out = [0u8; 1024];
                    let start = (env.now)();
                    sentence::convert(&dictionary, b"", prefix, 0xffff, &mut out, scratch);
                    let one = (env.now)() - start;
                    convert = (convert.0 + one, convert.1.max(one));
                }

                // どの文字を読ませるかを決める。
                let start = (env.now)();
                let before = engine.len;
                let mut ends = [(0u16, 0usize); TOP]; // 読ませた最後の文字と、その長さ
                for rank in 0..count {
                    let len = lens[rank];
                    let mut stop = len.saturating_sub(1);
                    if rank > 0 {
                        let own = &tokens[rank * TOKENS..][..parts[rank]];
                        let best = &tokens[..parts[0]];
                        let same = own.iter().rev().zip(best.iter().rev()).take_while(|(a, b)| a == b).count();
                        let tail: usize = own[own.len() - same..].iter().map(|token| token.1 as usize).sum();
                        let first = chars[rank * CHARS..][..len].iter().zip(&chars[..lens[0]]).take_while(|(a, b)| a == b).count();
                        match policy {
                            Policy::All => {}
                            Policy::Merge(extra) => stop = stop.min(len - tail + extra),
                            Policy::First => stop = stop.min(first + 1),
                        }
                    }
                    let mut node = keep as u16 - 1;
                    for &ch in &chars[rank * CHARS..][..stop] {
                        node = match engine.child(node, ch) {
                            Some(child) => child,
                            None if !engine.room(node) => break,
                            None => engine.add(node, ch),
                        };
                    }
                    ends[rank] = (node, stop);
                }
                // 2 ミリ秒ずつ進める。
                let mut checked = (env.now)();
                let mut slice = checked;
                loop {
                    let finished = engine.run(&mut || {
                        let now = (env.now)();
                        tally.gap = tally.gap.max(now - checked);
                        checked = now;
                        now - slice < SLICE
                    });
                    if finished {
                        break;
                    }
                    slice = (env.now)();
                    checked = slice;
                }
                // 読ませた先に続く一字の確からしさ。
                for rank in 0..count {
                    let (node, stop) = ends[rank];
                    if stop < lens[rank] {
                        engine.follow(node, chars[rank * CHARS + stop]);
                    }
                }
                spent = (env.now)() - start;
                tally.keys += 1;
                tally.stat = (tally.stat.0 + stat, tally.stat.1.max(stat));
                tally.model = (tally.model.0 + spent, tally.model.1.max(spent));
                tally.nodes += (engine.len - before) as u64;
                tally.tree = tally.tree.max(engine.len - keep);
            }
            tally.last = (tally.last.0 + spent, tally.last.1.max(spent));
        }
    }
    let keys = tallies[0].keys.max(1);
    say!(env, "type {} {name}: context {} chars {} ms, convert avg {} max {} ms, paths avg {} max {} ms",
        W::NAME, CONTEXT.chars().count(), Ms(context), Ms(convert.0 / keys), Ms(convert.1), Ms(tallies[0].stat.0 / keys), Ms(tallies[0].stat.1));
    for ((policy, _), tally) in policies.iter().zip(&tallies) {
        let keys = tally.keys.max(1);
        say!(env, "type {} {name} {policy}: per key {}.{} chars, avg {} max {} ms; last key avg {} max {} ms; gap {} ms; tree {} ({} KB); sum {}",
            W::NAME, tally.nodes / keys, tally.nodes * 10 / keys % 10, Ms(tally.model.0 / keys), Ms(tally.model.1),
            Ms(tally.last.0 / SENTENCES.len() as u64), Ms(tally.last.1), Ms(tally.gap), tally.tree,
            tally.tree * shape.node() / 1024, tally.nodes);
    }
}

// lm.bin で計算した確からしさと文字の番号を、lm.check（tools/ime_lm_export.py が書いた値）と比べる。
pub fn check<W: Weight>(env: &Env, arena: &mut Arena, data: &'static [u8], expected: &str) {
    arena.used = 0;
    let Some(model) = Model::<W>::open(data, arena) else {
        say!(env, "check: bad model");
        return;
    };
    let mut engine = Engine::new(model, 128, arena);
    let (mut scores, mut wrong, mut chars, mut other, mut spent) = (0u32, 0u32, 0u32, 0u32, 0u64);
    for line in expected.lines() {
        let mut fields = line.split('\t');
        let (kind, left, right) = (fields.next(), fields.next().unwrap_or(""), fields.next().unwrap_or(""));
        if kind == Some("T") {
            let mut ids = left.split(' ').filter_map(|word| word.parse::<u16>().ok());
            engine.start(ids.next().unwrap_or(0));
            let mut node = 0;
            for id in ids {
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
            let codes = left.split(' ').map(|word| u32::from_str_radix(word, 16).ok().and_then(char::from_u32));
            for (ch, id) in codes.zip(right.split(' ').map(|word| word.parse::<u16>().ok())) {
                chars += 1;
                other += (ch.map(|ch| engine.model.id(ch)) != id || id.is_none()) as u32;
            }
        }
    }
    say!(env, "check {}: scores {scores} wrong {wrong}  chars {chars} wrong {other}  {} ms per char  sum {}",
        W::NAME, Ms(spent / (scores as u64 + 16).max(1)), engine.sum());
}
