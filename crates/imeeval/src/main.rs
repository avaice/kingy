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
#[allow(dead_code)]
#[path = "../../../apps/kingy/src/lm.rs"]
mod lm;
#[path = "../../../apps/kingy/src/rerank.rs"]
mod rerank;

use ime_protocol::{HEADER, MAX_READING, MAX_TOKENS, PACKET, UNKNOWN};
use sentence::lattice::{self, Edge};
use sentence::{Dictionary, Scratch, Search};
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
        let (word, right) = read(&packet[..used]);
        text.extend_from_slice(&word);
        previous = if opens(piece) { 0 } else { right };
    }
    String::from_utf8(text).ok()
}

// 変換結果の表記と、末尾の語の右の品詞。
fn read(mut records: &[u8]) -> (Vec<u8>, u16) {
    let mut text = Vec::new();
    let mut right = 0;
    while records.len() >= HEADER {
        let len = records[6] as usize;
        text.extend_from_slice(&records[HEADER..HEADER + len]);
        right = u16::from_le_bytes([records[3], records[4]]);
        records = &records[HEADER + len..];
    }
    (text, right)
}

// 変換結果の語。
struct Word {
    end: usize, // 読みの終わり（バイト）
    text: Vec<u8>,
    left: u16,
    right: u16,
    attach: bool, // 手前の語と同じ文節
}

fn split(mut records: &[u8]) -> Vec<Word> {
    let mut out = Vec::new();
    while records.len() >= HEADER {
        let len = records[6] as usize;
        out.push(Word {
            end: records[0] as usize,
            text: records[HEADER..HEADER + len].to_vec(),
            left: u16::from_le_bytes([records[1], records[2]]),
            right: u16::from_le_bytes([records[3], records[4]]),
            attach: records[5] != 0,
        });
        records = &records[HEADER + len..];
    }
    out
}

// index 番目の語の候補を選ぶときに渡すもの（手前の文字、読みの範囲、あとに続く文字、要求）。
fn choice(context: &str, words: &[Word], index: usize, previous: u16) -> (Vec<u8>, std::ops::Range<usize>, Vec<u8>, u64) {
    let text = |words: &[Word]| words.iter().flat_map(|word| word.text.iter().copied()).collect::<Vec<u8>>();
    let left = [context.as_bytes(), &text(&words[..index])].concat();
    let start = if index == 0 { 0 } else { words[index - 1].end };
    let previous = if index == 0 { previous } else { words[index - 1].right };
    let next = words.get(index + 1).map_or(0, |word| word.left);
    (left, start..words[index].end, text(&words[index + 1..]), ime_protocol::alternative(previous, next, 0))
}

// 製品が返す上位の経路（コスト、表記、末尾の語の右の品詞）と、探した量。
fn listing(dictionary: &Dictionary<'_>, scratch: &mut Scratch, piece: &str, previous: u16) -> Option<(Vec<(i32, Vec<u8>, u16)>, Search)> {
    let mut paths = Vec::new();
    let search = sentence::paths(dictionary, b"", piece.as_bytes(), ime_protocol::sentence(previous), scratch, |cost, records| {
        let (text, right) = read(records);
        paths.push((cost, text, right));
        true
    })?;
    Some((paths, search))
}

// 切った読みごとに、製品の上位の経路から一つずつ選んで target を作るときの、いちばん下の順位。
fn place(dictionary: &Dictionary<'_>, scratch: &mut Scratch, context: &str, pieces: &[&str], target: &[u8]) -> Option<usize> {
    let mut previous = if opens(context) { 0 } else { UNKNOWN };
    let mut written = 0;
    let mut lowest = 0;
    for (index, piece) in pieces.iter().enumerate() {
        let (paths, _) = listing(dictionary, scratch, piece, previous)?;
        let rest = &target[written..];
        let (rank, (_, text, right)) = paths.iter().enumerate()
            .find(|(_, (_, text, _))| if index + 1 == pieces.len() { rest == text } else { rest.starts_with(text) })?;
        lowest = lowest.max(rank + 1);
        written += text.len();
        previous = if opens(piece) { 0 } else { *right };
    }
    Some(lowest)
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

// 表記の違う経路を、コストの低い順に limit 個まで visit（コストと表記）へ渡す。visit が false を返したら終える。
// ceiling よりコストの高い経路は調べない。
fn ranked(dictionary: &Dictionary<'_>, lattice: &Lattice, ceiling: i32, limit: usize, mut visit: impl FnMut(i32, &[u8]) -> bool) {
    let end = lattice.edges.len();
    let mut ahead = Ahead::new(dictionary, lattice);
    let first = if lattice.starts.first() == Some(&Some(false)) { lattice::unknown(dictionary) } else { 0 };
    // （見込みの合計、ここまでのコスト、位置、右の品詞、ここまでの表記）
    let mut open = BinaryHeap::from([Reverse((ahead.cost(0, first), 0, 0, first, Vec::new()))]);
    let mut visited = HashSet::new();
    let mut finished = HashSet::new();
    while let Some(Reverse((total, spent, pos, right, text))) = open.pop() {
        if pos == end {
            if finished.contains(&text) {
                continue;
            }
            if !visit(total, &text) || finished.len() + 1 == limit {
                return;
            }
            finished.insert(text);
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
            if total <= ceiling {
                open.push(Reverse((total, spent, edge.end, edge.right, [&text[..], &edge.text[..]].concat())));
            }
        }
    }
}

// コストの低い順に表記の違う経路を並べたときの、target の順位（1 が最良）。limit 位までになければ None。
// wanted は target の経路のコスト。
fn rank(dictionary: &Dictionary<'_>, lattice: &Lattice, target: &[u8], wanted: i32, limit: usize) -> Option<usize> {
    let mut place = 0;
    let mut found = false;
    ranked(dictionary, lattice, wanted, limit, |_, text| {
        place += 1;
        found = text == target;
        !found
    });
    found.then_some(place)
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
const LISTED: usize = 20; // 製品の上位の経路を、厳密な順位と比べる数

#[derive(Default)]
struct Tally {
    items: usize,
    correct: usize,
    context: [usize; 2], // 文脈のある問題の、正解と件数
    error_rate: f64,
    causes: [usize; 4],
    within: [usize; 5], // RANKS の各順位までに正解が入る問題
    listed: [usize; 2], // 製品の上位の経路の、5 位までと LISTED 位までに正解が入る問題
    reranked: usize,      // 言語モデルで並べ直したときの正解
    changed: usize,       // 打ちながら先読みしたときと、しないときで、選んだ候補が違う
    resize: Vec<u64>,     // 先頭の文節を一字伸ばす・縮めるときに、モデルが読む文字の数
    resized: [usize; 2],  // そのうち、コストだけで選ぶ結果と違った回数と、全部の回数
    next: [Vec<u64>; 2],  // 最初の Space で次の候補を出すときに読む数（先頭の語と、ほかの語）
    places: [Vec<usize>; 2], // 正解の語が、候補の何番目に出るか（コストの順と、言語モデルの順）
    bounded: [usize; 3],  // 先頭の文節を正解の区切りにしたときの正解（コストだけと、言語モデル）と、件数
    last: Vec<u64>,       // 変換の時点でモデルが読む文字の数（先読みをしたとき）
    each: Vec<u64>,       // 打鍵ごとに読む数
    direct: Vec<u64>,     // 先読みをしないときに、変換の時点で読む数
    held: usize,          // 覚えている文字の数の、最大
    unfaithful: usize,  // 製品の上位の経路のコストが、厳密な順位と違う
    full: usize,        // 製品が上位の経路を探しきれなかった
    kept: usize,        // 製品が伸ばした語の、最大
    steps: usize,       // 製品が作った途中の経路の、最大
    list_time: Duration,
    list_slowest: Duration,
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
    let mut option = |name: &str| match args.iter().position(|arg| arg == name) {
        Some(index) if index + 1 < args.len() => {
            args.remove(index);
            Ok(Some(args.remove(index)))
        }
        Some(_) => Err(format!("{name} <ファイル>")),
        None => Ok(None),
    };
    let (listing_path, typing_path, model_path) = (option("--paths")?, option("--typing")?, option("--model")?);
    if args.len() < 3 {
        return Err("imeeval <文変換の辞書> <全語彙> <評価データ>... [--detail] [--words] [--paths <出力>] [--typing <出力>] [--model <lm.bin>]".into());
    }
    let read = |path: &String| std::fs::read(path).map_err(|error| format!("{path}: {error}"));
    let text = |path: &String| String::from_utf8(read(path)?).map_err(|error| format!("{path}: {error}"));
    let data = read(&args[0])?;
    let dictionary = Dictionary::open(&data).ok_or_else(|| format!("{}: 文変換の辞書でない", args[0]))?;
    let vocabulary = text(&args[1])?;
    let vocabulary = Vocabulary::read(&vocabulary);
    // Scratch は全バイトが 0 で有効。
    let mut scratch: Box<Scratch> = unsafe { Box::from_raw(std::alloc::alloc_zeroed(std::alloc::Layout::new::<Scratch>()).cast()) };

    // 打ちながら先読みするもの、変換のときに初めて計算するもの、変換のあとの操作を測るもの。
    let mut reranks = match &model_path {
        Some(path) => {
            let data: &'static [u8] = read(path)?.leak();
            let open = || {
                let model = lm::Model::open(data)?;
                let size = rerank::Rerank::bytes(&model.shape);
                let base = unsafe { std::alloc::alloc_zeroed(std::alloc::Layout::from_size_align(size, 4096).unwrap()) } as usize;
                rerank::Rerank::new(model, &mut lm::Arena { base, size, used: 0 })
            };
            let open = || open().ok_or_else(|| format!("{path}: 言語モデルでない"));
            Some([open()?, open()?, open()?])
        }
        None => None,
    };

    // 製品の上位の経路。評価データごとに「F<TAB>名前」、問題ごとに「Q<TAB>文脈<TAB>正解…」、
    // 経路ごとに「P<TAB>切った読みの番号<TAB>コスト<TAB>表記」。
    let mut listed = String::new();
    // 同じ形で、読みを一字ずつ打っていったときの上位の経路。打つごとに「K<TAB>切った読みの番号<TAB>打った字数」が入る。
    let mut typed = String::new();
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
        let name = std::path::Path::new(path).file_stem().and_then(|stem| stem.to_str()).unwrap_or(path);
        listed += &format!("F\t{name}\n");
        typed += &format!("F\t{name}\n");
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

            // 製品の上位の経路。切った読みは、製品の出力につないで順に調べる。
            let mut slow = Duration::ZERO;
            let mut previous = if opens(case.context) { 0 } else { UNKNOWN };
            let mut first = Vec::new();
            let mut written = String::new();
            listed += &format!("Q\t{}\t{}\n", case.context, case.answers.join("\t"));
            if typing_path.is_some() {
                typed += &format!("Q\t{}\t{}\n", case.context, case.answers.join("\t"));
            }
            for (index, part) in parts.iter().enumerate() {
                if typing_path.is_some() {
                    for (count, (offset, ch)) in part.char_indices().enumerate() {
                        typed += &format!("K\t{index}\t{}\n", count + 1);
                        let Some((paths, _)) = listing(&dictionary, &mut scratch, &part[..offset + ch.len_utf8()], previous) else { continue };
                        for (cost, text, _) in &paths {
                            typed += &format!("P\t{index}\t{cost}\t{}\n", String::from_utf8_lossy(text));
                        }
                    }
                }
                let mut fastest = Duration::MAX;
                let mut found = None;
                for _ in 0..3 {
                    let start = Instant::now();
                    found = listing(&dictionary, &mut scratch, part, previous);
                    fastest = fastest.min(start.elapsed());
                }
                slow += fastest;
                let Some((paths, search)) = found else { break };
                tally.full += usize::from(search.full);
                tally.kept = tally.kept.max(search.words);
                tally.steps = tally.steps.max(search.steps);
                let before = previous;
                previous = if opens(part) { 0 } else { paths.first().map_or(0, |path| path.2) };
                for (cost, text, _) in &paths {
                    listed += &format!("P\t{index}\t{cost}\t{}\n", String::from_utf8_lossy(text));
                }
                if let Some([typed, direct, after]) = &mut reranks {
                    let context = format!("{}{written}", case.context);
                    let request = ime_protocol::sentence(before);
                    // 一字ずつ打ち、打つたびに計算を終えておく。最後の一字のあとの分が、変換の時点で残る。
                    let mut spent = Vec::new();
                    for (offset, ch) in part.char_indices() {
                        let start = typed.steps();
                        typed.aim(context.as_bytes(), part[..offset + ch.len_utf8()].as_bytes(), b"", request);
                        typed.work(&dictionary, b"", &mut scratch, 1, false, &mut || true);
                        spent.push(typed.steps() - start);
                    }
                    tally.last.extend(spent.pop());
                    tally.each.extend(spent);
                    tally.held = tally.held.max(typed.held());
                    let start = direct.steps();
                    direct.aim(context.as_bytes(), part.as_bytes(), b"", request);
                    direct.work(&dictionary, b"", &mut scratch, 1, false, &mut || true);
                    tally.direct.push(direct.steps() - start);
                    tally.changed += usize::from(typed.result(0) != direct.result(0));
                    let records = direct.result(0).unwrap_or_default().to_vec();
                    written += &String::from_utf8_lossy(&crate::read(&records).0);

                    // 変換のあとの操作。IME と同じ順に、先頭の語の次の候補、先頭の文節の伸縮、ほかの語の次の候補。
                    let found = split(&records);
                    after.aim(context.as_bytes(), part.as_bytes(), b"", request);
                    after.work(&dictionary, b"", &mut scratch, 1, false, &mut || true);
                    let next = |after: &mut rerank::Rerank, scratch: &mut Scratch, index: usize| {
                        let (left, span, rest, request) = choice(&context, &found, index, before);
                        let start = after.steps();
                        after.aim(&left, &part.as_bytes()[span], &rest, request);
                        after.work(&dictionary, b"", scratch, 2, false, &mut || true);
                        after.steps() - start
                    };
                    if !found.is_empty() {
                        tally.next[0].push(next(after, &mut scratch, 0));
                        let end = found.iter().skip(1).take_while(|word| word.attach).last().map_or(found[0].end, |word| word.end);
                        let ends: Vec<usize> = part.char_indices().map(|(offset, ch)| offset + ch.len_utf8()).collect();
                        let at = ends.iter().position(|&at| at == end).unwrap_or(0);
                        for boundary in [ends.get(at + 1).copied(), at.checked_sub(1).map(|at| ends[at])].into_iter().flatten() {
                            let request = ime_protocol::resize(before, boundary as u8);
                            let start = after.steps();
                            after.aim(context.as_bytes(), part.as_bytes(), b"", request);
                            after.work(&dictionary, b"", &mut scratch, 1, false, &mut || true);
                            tally.resize.push(after.steps() - start);
                            let mut plain = [0; PACKET];
                            let used = sentence::convert(&dictionary, b"", part.as_bytes(), request, &mut plain, &mut scratch).unwrap_or(0);
                            tally.resized[0] += usize::from(after.result(0) != Some(&plain[..used]));
                            tally.resized[1] += 1;
                        }
                        for index in 1..found.len() {
                            tally.next[1].push(next(after, &mut scratch, index));
                        }
                    }

                    // 正解と同じ表記の経路があれば、その語が、候補の何番目に出るか。
                    let mut wanted = None;
                    if parts.len() == 1 {
                        sentence::paths(&dictionary, b"", part.as_bytes(), request, &mut scratch, |_, records| {
                            wanted = case.answers.iter().any(|answer| answer.as_bytes() == crate::read(records).0).then(|| split(records));
                            wanted.is_none()
                        });
                    }
                    if let Some(wanted) = wanted.as_ref().filter(|wanted| wanted.len() > 1) {
                        let end = wanted.iter().skip(1).take_while(|word| word.attach).last().map_or(wanted[0].end, |word| word.end);
                        if end < part.len() {
                            let request = ime_protocol::resize(before, end as u8);
                            let right = |records: &[u8]| usize::from(case.answers.iter().any(|answer| answer.as_bytes() == crate::read(records).0));
                            let mut plain = [0; PACKET];
                            let used = sentence::convert(&dictionary, b"", part.as_bytes(), request, &mut plain, &mut scratch).unwrap_or(0);
                            after.aim(context.as_bytes(), part.as_bytes(), b"", request);
                            after.work(&dictionary, b"", &mut scratch, 1, false, &mut || true);
                            tally.bounded[0] += right(&plain[..used]);
                            tally.bounded[1] += right(after.result(0).unwrap_or_default());
                            tally.bounded[2] += 1;
                        }
                    }
                    for index in 0..wanted.as_ref().map_or(0, Vec::len) {
                        let wanted = wanted.as_ref().unwrap();
                        let (left, span, rest, request) = choice(case.context, wanted, index, before);
                        let reading = &part.as_bytes()[span];
                        let mut plain = Vec::new();
                        let mut out = [0; PACKET];
                        while let Some(used) = sentence::candidate(&dictionary, b"", reading, request | (plain.len() as u64) << 32, &mut out) {
                            plain.push(out[HEADER..used].to_vec());
                        }
                        let Some(place) = plain.iter().position(|text| *text == wanted[index].text).filter(|_| plain.len() > 1) else { continue };
                        after.aim(&left, reading, &rest, request);
                        after.work(&dictionary, b"", &mut scratch, usize::MAX, false, &mut || true);
                        let ranked = (0..).map_while(|rank| after.result(rank)).position(|record| record[HEADER..] == wanted[index].text);
                        tally.places[0].push(place);
                        tally.places[1].push(ranked.unwrap_or(place));
                    }
                }
                first = paths;
            }
            tally.reranked += usize::from(case.answers.contains(&written.as_str()));
            tally.list_time += slow;
            tally.list_slowest = tally.list_slowest.max(slow);

            let lattice = lattice(&dictionary, case.context, &parts);
            if parts.len() == 1 {
                // 一度に変換する読みなら、厳密な順位とコストが同じはず。
                let mut exact = Vec::new();
                ranked(&dictionary, &lattice, i32::MAX, LISTED, |cost, _| {
                    exact.push(cost);
                    true
                });
                tally.unfaithful += usize::from(first.iter().map(|path| path.0).take(LISTED).ne(exact.iter().copied().take(first.len())));
            }
            let optimum = best(&dictionary, &lattice, None);
            let shown = if converted { best(&dictionary, &lattice, Some(output.as_bytes())) } else { None };
            if converted && (shown.is_none() || shown < optimum) {
                tally.broken += 1;
            }
            tally.detoured += usize::from(converted && shown > optimum);
            if correct {
                tally.within.iter_mut().for_each(|count| *count += 1);
                tally.listed.iter_mut().for_each(|count| *count += 1);
                continue;
            }
            let listed = case.answers.iter().filter_map(|answer| place(&dictionary, &mut scratch, case.context, &parts, answer.as_bytes())).min();
            for (count, limit) in tally.listed.iter_mut().zip([5, LISTED]) {
                *count += usize::from(listed.is_some_and(|place| place <= limit));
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

        let items = tally.items.max(1);
        println!("{name}  {} 問", tally.items);
        println!("  正解  {}（{:.1}%）  文脈あり {}/{}", tally.correct, 100.0 * tally.correct as f64 / items as f64, tally.context[0], tally.context[1]);
        println!("  文字誤り率  {:.1}%", 100.0 * tally.error_rate / items as f64);
        let causes: Vec<String> = CAUSES.iter().zip(tally.causes).map(|(name, count)| format!("{name} {count}")).collect();
        println!("  誤り  {}", causes.join("  "));
        let within: Vec<String> = RANKS.iter().zip(tally.within).skip(1).map(|(limit, count)| format!("{limit}位まで {count}")).collect();
        println!("  正解が上位の経路にある  {}", within.join("  "));
        println!("  製品の上位の経路  5位まで {}  {LISTED}位まで {}  厳密な順位とコストが違う {}  探しきれず {}",
            tally.listed[0], tally.listed[1], tally.unfaithful, tally.full);
        if reranks.is_some() {
            let spread = |values: &mut Vec<u64>| {
                values.sort_unstable();
                let at = |part: usize| values.get((values.len() * part / 100).min(values.len().saturating_sub(1))).copied().unwrap_or(0);
                format!("平均 {:.1} 90% {} 最大 {}", values.iter().sum::<u64>() as f64 / values.len().max(1) as f64, at(90), at(100))
            };
            let [typed, direct, after] = reranks.as_ref().unwrap();
            println!("  言語モデルで並べ直す  正解 {}  先読みで結果が変わる {}  木に入りきらず途中で選んだ {}（先読みなし {}）",
                tally.reranked, tally.changed, typed.forced(), direct.forced());
            println!("  モデルが読む文字  変換の時点 {}  打鍵ごと {}  先読みなし {}  覚える文字 最大 {}",
                spread(&mut tally.last), spread(&mut tally.each), spread(&mut tally.direct), tally.held);
            println!("  文節の伸縮で読む文字  {}  コストだけの結果と違う {}/{}  木に入りきらず途中で選んだ {}",
                spread(&mut tally.resize), tally.resized[0], tally.resized[1], after.forced());
            println!("  先頭の文節を正解の区切りにしたときの正解（{} 問）  コストだけ {}  言語モデル {}", tally.bounded[2], tally.bounded[0], tally.bounded[1]);
            let [first, rest] = &mut tally.next;
            println!("  次の候補で読む文字  先頭の語 {}  ほかの語 {}", spread(first), spread(rest));
            let place = |places: &[usize]| {
                let within = |limit: usize| 100.0 * places.iter().filter(|&&place| place < limit).count() as f64 / places.len().max(1) as f64;
                format!("先頭 {:.1}% 3番目まで {:.1}% 平均 {:.2}", within(1), within(3), places.iter().sum::<usize>() as f64 / places.len().max(1) as f64)
            };
            println!("  正解の語が候補に出る順位（{} 語）  コストの順 {}  言語モデルの順 {}", tally.places[0].len(), place(&tally.places[0]), place(&tally.places[1]));
        }
        println!("  上位の経路の時間  平均 {:.0}µs  最大 {:.0}µs  語 最大 {}  途中の経路 最大 {}  作業領域 {}KB",
            tally.list_time.as_secs_f64() * 1e6 / items as f64, tally.list_slowest.as_secs_f64() * 1e6, tally.kept, tally.steps, size_of::<Scratch>() / 1024);
        println!("  最小コストの経路を返さなかった {}  変換できず {}", tally.detoured, tally.unconverted);
        println!("  変換時間  平均 {:.0}µs  最大 {:.0}µs", tally.time.as_secs_f64() * 1e6 / items as f64, tally.slowest.as_secs_f64() * 1e6);
        if tally.broken > 0 {
            println!("  評価側の辺が変換と合わない {}", tally.broken);
            sound = false;
        }
    }
    for (path, text) in [(listing_path, listed), (typing_path, typed)] {
        if let Some(path) = path {
            std::fs::write(&path, text).map_err(|error| format!("{path}: {error}"))?;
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
