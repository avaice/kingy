// かな漢字変換の正解率を測り、誤りを原因ごとに数える。
//   imeeval <文変換の辞書> <全語彙> <評価データ>... [--detail] [--words]
#[allow(dead_code)]
#[path = "../../../shared/ime_protocol.rs"]
mod ime_protocol;

mod ime {
    pub(crate) use crate::ime_protocol as protocol;
}

// 製品の変換をそのまま取り込み、辺とコストを見るための子モジュールだけを足す。
#[allow(dead_code)]
mod sentence {
    include!("../../../apps/kingy/src/sentence.rs");
    pub mod lattice;
}

use ime_protocol::{HEADER, MAX_READING, MAX_TOKENS, PACKET, UNKNOWN};
use sentence::lattice::{self, Edge};
use sentence::{Dictionary, Scratch};
use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap, HashMap, HashSet};
use std::time::{Duration, Instant};

struct Case<'a> {
    reading: &'a str,
    context: &'a str,
    answers: Vec<&'a str>,
}

fn cases<'a>(text: &'a str, path: &str) -> Result<Vec<Case<'a>>, String> {
    text.lines().enumerate().filter(|(_, line)| !line.is_empty()).map(|(index, line)| {
        let mut fields = line.split('\t');
        let reading = fields.next().unwrap_or_default();
        let context = fields.next().unwrap_or_default();
        let answers: Vec<&str> = fields.collect();
        if reading.is_empty() || answers.is_empty() || answers.iter().any(|answer| answer.is_empty()) {
            return Err(format!("{path}:{}: 「読み<TAB>文脈<TAB>正解…」の形でない", index + 1));
        }
        Ok(Case { reading, context, answers })
    }).collect()
}

// IME が一度に受け取れる長さを超える読みは、最後の読点・句点の直後で切る。
fn pieces(reading: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = reading;
    loop {
        let ends: Vec<usize> = rest.char_indices().map(|(offset, ch)| offset + ch.len_utf8())
            .take(MAX_TOKENS).take_while(|&end| end <= MAX_READING).collect();
        let Some(&fit) = ends.last().filter(|&&end| end < rest.len()) else {
            out.push(rest);
            return out;
        };
        let cut = ends.iter().copied().rfind(|&end| rest[..end].ends_with(['、', '。'])).unwrap_or(fit);
        out.push(&rest[..cut]);
        rest = &rest[cut..];
    }
}

// 文の終わりの後か、何もない所から打ち始めるか。IME は、ここから打つ文を文頭として変換する。
fn opens(before: &str) -> bool {
    before.is_empty() || before.ends_with(['。', '！', '？', '\n'])
}

// IME と同じように、切った読みを順に変換する。文の途中から始まる読みは、手前の語の品詞につなぐ。
fn convert(dictionary: &Dictionary<'_>, scratch: &mut Scratch, context: &str, pieces: &[&str]) -> Option<String> {
    let mut text = Vec::new();
    let mut previous = if opens(context) { 0 } else { UNKNOWN };
    for piece in pieces {
        let mut packet = [0; PACKET];
        let used = sentence::convert(dictionary, b"", piece.as_bytes(), ime_protocol::sentence(previous), &mut packet, scratch)?;
        let mut records = &packet[..used];
        while records.len() >= HEADER {
            let len = records[6] as usize;
            text.extend_from_slice(&records[HEADER..HEADER + len]);
            previous = if opens(piece) { 0 } else { u16::from_le_bytes([records[3], records[4]]) };
            records = &records[HEADER + len..];
        }
    }
    String::from_utf8(text).ok()
}

struct Lattice {
    edges: Vec<Vec<Edge>>,
    starts: Vec<Option<bool>>, // 切った読みの先頭。Some(true) は、文頭として変換される位置
}

fn lattice(dictionary: &Dictionary<'_>, context: &str, pieces: &[&str]) -> Lattice {
    let mut edges = Vec::new();
    let mut starts = Vec::new();
    let mut before = context;
    for piece in pieces {
        let base = edges.len();
        for (pos, mut from) in lattice::edges(dictionary, b"", piece).into_iter().enumerate() {
            for edge in &mut from {
                edge.end += base;
            }
            starts.push((pos == 0).then_some(opens(before)));
            edges.push(from);
        }
        before = piece;
    }
    Lattice { edges, starts }
}

// 最小のコスト。target があれば、表記がそれに一致する経路だけを比べる。convert と違い、状態を捨てない。
fn best(dictionary: &Dictionary<'_>, lattice: &Lattice, target: Option<&[u8]>) -> Option<i32> {
    // 表記を書き終えた位置 → 右の品詞 → コスト
    type States = HashMap<usize, HashMap<u16, i32>>;
    let end = lattice.edges.len();
    let mut states = vec![States::new(); end + 1];
    let first = if lattice.starts.first() == Some(&Some(false)) { lattice::unknown(dictionary) } else { 0 };
    states[0].entry(0).or_default().insert(first, 0);
    for pos in 0..end {
        let mut here = std::mem::take(&mut states[pos]);
        if let (Some(sentence), true) = (lattice.starts[pos], pos > 0) {
            // 切れ目では、手前を文末まで変換し終えてから、その末尾の語につなぐ。
            for rights in here.values_mut() {
                let (right, score) = rights.iter().map(|(&right, &score)| (right, score + lattice::connection(dictionary, right, 0)))
                    .min_by_key(|&(right, score)| (score, right)).unwrap();
                *rights = HashMap::from([(if sentence { 0 } else { right }, score)]);
            }
        }
        for (&at, rights) in &here {
            let mut reached = HashMap::new();
            for edge in &lattice.edges[pos] {
                let next = match target {
                    Some(target) if target[at..].starts_with(&edge.text) => at + edge.text.len(),
                    Some(_) => continue,
                    None => 0,
                };
                let reached = *reached.entry(edge.left).or_insert_with(|| {
                    rights.iter().map(|(&right, &score)| score + lattice::connection(dictionary, right, edge.left)).min().unwrap()
                });
                let score = reached + edge.cost;
                let slot = states[edge.end].entry(next).or_default().entry(edge.right).or_insert(score);
                *slot = (*slot).min(score);
            }
        }
    }
    states[end].get(&target.map_or(0, <[u8]>::len))?.iter()
        .map(|(&right, &score)| score + lattice::connection(dictionary, right, 0)).min()
}

// 位置 pos に右の品詞 right で着いてから、文末までの最小のコスト。
struct Ahead<'a> {
    dictionary: &'a Dictionary<'a>,
    lattice: &'a Lattice,
    lefts: Vec<HashMap<u16, i32>>, // 位置 → そこから出る辺の左の品詞 → 辺と、その先の最小のコスト
    known: HashMap<(usize, u16), i32>,
}

impl<'a> Ahead<'a> {
    fn new(dictionary: &'a Dictionary<'a>, lattice: &'a Lattice) -> Self {
        let mut ahead = Self { dictionary, lattice, lefts: vec![HashMap::new(); lattice.edges.len()], known: HashMap::new() };
        for pos in (0..lattice.edges.len()).rev() {
            let mut lefts = HashMap::new();
            for edge in &lattice.edges[pos] {
                let rest = edge.cost + ahead.cost(edge.end, edge.right);
                let slot = lefts.entry(edge.left).or_insert(rest);
                *slot = (*slot).min(rest);
            }
            ahead.lefts[pos] = lefts;
        }
        ahead
    }

    // 切った読みの切れ目を越えるコストと、越えたあとの右の品詞。
    fn cross(&self, pos: usize, right: u16) -> (i32, u16) {
        match self.lattice.starts.get(pos) {
            Some(&Some(sentence)) if pos > 0 => (lattice::connection(self.dictionary, right, 0), if sentence { 0 } else { right }),
            _ => (0, right),
        }
    }

    fn cost(&mut self, pos: usize, right: u16) -> i32 {
        if pos == self.lattice.edges.len() {
            return lattice::connection(self.dictionary, right, 0);
        }
        if let Some(&cost) = self.known.get(&(pos, right)) {
            return cost;
        }
        let (crossing, from) = self.cross(pos, right);
        let cost = crossing + self.lefts[pos].iter()
            .map(|(&left, &rest)| lattice::connection(self.dictionary, from, left) + rest).min().unwrap_or(i32::MAX / 2);
        self.known.insert((pos, right), cost);
        cost
    }
}

// コストの低い順に表記の違う経路を並べたときの、target の順位（1 が最良）。limit 位までになければ None。
// wanted は target の経路のコスト。それより高い経路は調べない。
fn rank(dictionary: &Dictionary<'_>, lattice: &Lattice, target: &[u8], wanted: i32, limit: usize) -> Option<usize> {
    let end = lattice.edges.len();
    let mut ahead = Ahead::new(dictionary, lattice);
    let first = if lattice.starts.first() == Some(&Some(false)) { lattice::unknown(dictionary) } else { 0 };
    // （見込みの合計、ここまでのコスト、位置、右の品詞、ここまでの表記）
    let mut open = BinaryHeap::from([Reverse((ahead.cost(0, first), 0, 0, first, Vec::new()))]);
    let mut visited = HashSet::new();
    let mut finished = HashSet::new();
    while let Some(Reverse((_, spent, pos, right, text))) = open.pop() {
        if pos == end {
            if text == target {
                return Some(finished.len() + 1);
            }
            finished.insert(text);
            if finished.len() == limit {
                return None;
            }
            continue;
        }
        // 同じ位置・品詞・表記には、コストの低い順に着く。二度目からは、同じ表記の高い経路にしかならない。
        if !visited.insert((pos, right, text.clone())) || visited.len() > 400 * limit {
            continue;
        }
        let (crossing, from) = ahead.cross(pos, right);
        for edge in &lattice.edges[pos] {
            let spent = spent + crossing + lattice::connection(dictionary, from, edge.left) + edge.cost;
            let total = spent + ahead.cost(edge.end, edge.right);
            if total <= wanted {
                open.push(Reverse((total, spent, edge.end, edge.right, [&text[..], &edge.text[..]].concat())));
            }
        }
    }
    None
}

struct Vocabulary<'a> {
    words: HashMap<&'a str, Vec<&'a str>>,
    longest: usize,
}

impl<'a> Vocabulary<'a> {
    fn read(text: &'a str) -> Self {
        let mut words: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut longest = 0;
        for (reading, word) in text.lines().filter_map(|line| line.split_once('\t')) {
            longest = longest.max(reading.chars().count());
            words.entry(reading).or_default().push(word);
        }
        Self { words, longest }
    }

    // 辞書の語と読みそのままの字をつないで、表記を作れるか。
    fn spells(&self, pieces: &[&str], target: &[u8]) -> bool {
        let mut written = BTreeSet::from([0]);
        for piece in pieces {
            let offsets: Vec<usize> = piece.char_indices().map(|(offset, _)| offset).chain([piece.len()]).collect();
            let mut sets = vec![BTreeSet::new(); offsets.len()];
            sets[0] = written;
            for pos in 0..offsets.len() - 1 {
                let here = std::mem::take(&mut sets[pos]);
                for end in pos + 1..offsets.len().min(pos + 1 + self.longest) {
                    let reading = &piece[offsets[pos]..offsets[end]];
                    let kana = (end == pos + 1).then_some(reading);
                    for word in self.words.get(reading).into_iter().flatten().copied().chain(kana) {
                        for &at in &here {
                            if target[at..].starts_with(word.as_bytes()) {
                                sets[end].insert(at + word.len());
                            }
                        }
                    }
                }
            }
            written = sets.pop().unwrap();
        }
        written.contains(&target.len())
    }
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, &y) in b.iter().enumerate() {
            let next = (diagonal + usize::from(x != y)).min(row[j] + 1).min(row[j + 1] + 1);
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

// 誤りの原因。並びは CAUSES と同じ。
#[derive(Clone, Copy)]
enum Cause {
    Search,   // 正解の経路のほうがコストが低いのに、返さなかった
    Model,    // 正解の経路はあるが、コストが高い
    Excluded, // 正解の経路がない。Mozc の全語彙ならある
    Missing,  // 全語彙でも作れない
}

const CAUSES: [&str; 4] = ["探索", "モデル", "辞書に入れていない", "全語彙にない"];
const RANKS: [usize; 5] = [1, 5, 20, 100, 1000]; // 正解が、表記の違う経路の上位何位までに入るかを数える区切り

#[derive(Default)]
struct Tally {
    items: usize,
    correct: usize,
    context: [usize; 2], // 文脈のある問題の、正解と件数
    error_rate: f64,
    causes: [usize; 4],
    within: [usize; 5], // RANKS の各順位までに正解が入る問題
    unconverted: usize,
    detoured: usize, // コストが最小の経路を返さなかった
    broken: usize,   // 返した表記を、評価側の辺で作れない
    time: Duration,
    slowest: Duration,
}

fn run() -> Result<bool, String> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut flag = |name: &str| args.iter().position(|arg| arg == name).map(|index| args.remove(index)).is_some();
    let (detail, words) = (flag("--detail"), flag("--words"));
    if args.len() < 3 {
        return Err("imeeval <文変換の辞書> <全語彙> <評価データ>... [--detail] [--words]".into());
    }
    let read = |path: &String| std::fs::read(path).map_err(|error| format!("{path}: {error}"));
    let text = |path: &String| String::from_utf8(read(path)?).map_err(|error| format!("{path}: {error}"));
    let data = read(&args[0])?;
    let dictionary = Dictionary::open(&data).ok_or_else(|| format!("{}: 文変換の辞書でない", args[0]))?;
    let vocabulary = text(&args[1])?;
    let vocabulary = Vocabulary::read(&vocabulary);
    // Scratch は全バイトが 0 で有効。
    let mut scratch: Box<Scratch> = unsafe { Box::from_raw(std::alloc::alloc_zeroed(std::alloc::Layout::new::<Scratch>()).cast()) };

    let mut sound = true;
    if words {
        // 辞書に、全語彙がそのまま入っているか。
        let wrong = vocabulary.words.iter().filter(|&(reading, expected)| {
            let found: BTreeSet<Vec<u8>> = lattice::words(&dictionary, reading).into_iter().collect();
            found != expected.iter().map(|word| word.as_bytes().to_vec()).collect()
        }).count();
        println!("辞書  {} 読み  全語彙と違う読み {wrong}", vocabulary.words.len());
        sound &= wrong == 0;
    }
    for path in &args[2..] {
        let source = text(path)?;
        let mut tally = Tally::default();
        for case in cases(&source, path)? {
            let parts = pieces(case.reading);
            let mut output = None;
            let mut fastest = Duration::MAX;
            for _ in 0..3 {
                let start = Instant::now();
                output = convert(&dictionary, &mut scratch, case.context, &parts);
                fastest = fastest.min(start.elapsed());
            }
            tally.items += 1;
            tally.time += fastest;
            tally.slowest = tally.slowest.max(fastest);
            tally.unconverted += usize::from(output.is_none());
            let converted = output.is_some();
            let output = output.unwrap_or_default();
            let correct = case.answers.contains(&output.as_str());
            tally.correct += usize::from(correct);
            if !case.context.is_empty() {
                tally.context[0] += usize::from(correct);
                tally.context[1] += 1;
            }
            tally.error_rate += case.answers.iter()
                .map(|answer| distance(&output, answer) as f64 / answer.chars().count() as f64)
                .fold(f64::INFINITY, f64::min);

            let lattice = lattice(&dictionary, case.context, &parts);
            let optimum = best(&dictionary, &lattice, None);
            let shown = if converted { best(&dictionary, &lattice, Some(output.as_bytes())) } else { None };
            if converted && (shown.is_none() || shown < optimum) {
                tally.broken += 1;
            }
            tally.detoured += usize::from(converted && shown > optimum);
            if correct {
                tally.within.iter_mut().for_each(|count| *count += 1);
                continue;
            }
            let reached: Vec<(&str, i32)> = case.answers.iter()
                .filter_map(|answer| Some((*answer, best(&dictionary, &lattice, Some(answer.as_bytes()))?))).collect();
            let wanted = reached.iter().map(|&(_, cost)| cost).min();
            let place = reached.iter()
                .filter_map(|&(answer, cost)| rank(&dictionary, &lattice, answer.as_bytes(), cost, RANKS[RANKS.len() - 1])).min();
            for (count, limit) in tally.within.iter_mut().zip(RANKS) {
                *count += usize::from(place.is_some_and(|place| place <= limit));
            }
            let cause = match wanted {
                Some(wanted) if shown.is_none_or(|shown| wanted < shown) => Cause::Search,
                Some(_) => Cause::Model,
                None if case.answers.iter().any(|answer| vocabulary.spells(&parts, answer.as_bytes())) => Cause::Excluded,
                None => Cause::Missing,
            };
            tally.causes[cause as usize] += 1;
            if detail {
                let place = place.map_or("-".into(), |place| place.to_string());
                println!("{}\t{}\t{}\t{}\t{place}", CAUSES[cause as usize], case.reading, output, case.answers[0]);
            }
        }

        let name = std::path::Path::new(path).file_stem().and_then(|stem| stem.to_str()).unwrap_or(path);
        let items = tally.items.max(1);
        println!("{name}  {} 問", tally.items);
        println!("  正解  {}（{:.1}%）  文脈あり {}/{}", tally.correct, 100.0 * tally.correct as f64 / items as f64, tally.context[0], tally.context[1]);
        println!("  文字誤り率  {:.1}%", 100.0 * tally.error_rate / items as f64);
        let causes: Vec<String> = CAUSES.iter().zip(tally.causes).map(|(name, count)| format!("{name} {count}")).collect();
        println!("  誤り  {}", causes.join("  "));
        let within: Vec<String> = RANKS.iter().zip(tally.within).skip(1).map(|(limit, count)| format!("{limit}位まで {count}")).collect();
        println!("  正解が上位の経路にある  {}", within.join("  "));
        println!("  最小コストの経路を返さなかった {}  変換できず {}", tally.detoured, tally.unconverted);
        println!("  変換時間  平均 {:.0}µs  最大 {:.0}µs", tally.time.as_secs_f64() * 1e6 / items as f64, tally.slowest.as_secs_f64() * 1e6);
        if tally.broken > 0 {
            println!("  評価側の辺が変換と合わない {}", tally.broken);
            sound = false;
        }
    }
    Ok(sound)
}

fn main() {
    match run() {
        Ok(true) => {}
        Ok(false) => std::process::exit(1),
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(1);
        }
    }
}
