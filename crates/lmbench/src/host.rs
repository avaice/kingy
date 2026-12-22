// 計測アプリと同じ計算を、Mac の上でそのまま動かす（./lmbench.sh mac）。
#![allow(dead_code)]

mod bench;
mod ime;
mod kernels;
mod lm;
#[path = "../../../apps/kingy/src/sentence.rs"]
mod sentence;

use std::collections::HashSet;
use std::sync::OnceLock;
use std::time::Instant;

const DICTIONARY: &str = "build/sentdict.bin";

fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

fn say(text: &str) {
    println!("{text}");
}

struct Candidate {
    tokens: Vec<(u8, String)>, // 読みの中の終わりの位置と表記
    chars: Vec<char>,
}

fn nbest(dictionary: &sentence::Dictionary<'_>, scratch: &mut sentence::Scratch, reading: &str, previous: u16, limit: usize) -> Vec<Candidate> {
    let mut found = Vec::new();
    sentence::paths(dictionary, b"", reading.as_bytes(), u64::from(previous), scratch, |_, mut records| {
        let mut tokens = Vec::new();
        while records.len() >= 7 {
            let len = records[6] as usize;
            tokens.push((records[0], String::from_utf8_lossy(&records[7..7 + len]).into_owned()));
            records = &records[7 + len..];
        }
        let chars = tokens.iter().flat_map(|(_, text)| text.chars()).collect();
        found.push(Candidate { tokens, chars });
        found.len() < limit
    });
    found
}

// 読みの一覧（1 列目が読み、2 列目が左文脈）を一字ずつ打っていったとき、モデルに何文字読ませることになるかを数える。
fn count(data: &[u8], list: &str, chunk: usize) {
    let dictionary = sentence::Dictionary::open(data).expect("dictionary");
    let scratch = unsafe { &mut *(std::alloc::alloc_zeroed(std::alloc::Layout::new::<sentence::Scratch>()) as *mut sentence::Scratch) };
    let mut pieces = Vec::new();
    for line in list.lines() {
        let mut fields = line.split('\t');
        let (reading, context) = (fields.next().unwrap_or(""), fields.next().unwrap_or(""));
        let chars: Vec<char> = reading.chars().collect();
        for (index, part) in chars.chunks(chunk).enumerate() {
            let opens = index == 0 && (context.is_empty() || context.ends_with(['。', '！', '？', '\n']));
            pieces.push((part.iter().collect::<String>(), if opens { 0 } else { u16::MAX }));
        }
    }
    // （上位何本を読ませるか、最良の経路と分かれたあと何字で合流したとみなすか（Some(0) は分かれ目の一字だけ）、
    //   打っている間は最良の経路だけにして最後の打鍵で残りを読ませるか）
    let mut scenarios = Vec::new();
    for lazy in [false, true] {
        for merge in [None, Some(4), Some(0)] {
            for top in [5, 10, 20] {
                scenarios.push((top, merge, lazy));
            }
        }
    }
    scenarios.insert(0, (1, None, false));
    let mut steps = vec![Vec::new(); scenarios.len()];
    let mut lasts = vec![Vec::new(); scenarios.len()];
    let mut trees = vec![0; scenarios.len()];
    for (reading, previous) in &pieces {
        let ends: Vec<usize> = reading.char_indices().map(|(index, ch)| index + ch.len_utf8()).collect();
        let lists: Vec<Vec<Candidate>> = ends.iter().map(|&end| nbest(&dictionary, scratch, &reading[..end], *previous, 20)).collect();
        for (index, &(top, merge, lazy)) in scenarios.iter().enumerate() {
            let mut read: HashSet<&[char]> = HashSet::new();
            let mut new = 0;
            for (key, list) in lists.iter().enumerate() {
                new = 0;
                let Some(best) = list.first() else { continue };
                let top = if lazy && key + 1 < lists.len() { 1 } else { top };
                for (rank, candidate) in list.iter().take(top).enumerate() {
                    let len = candidate.chars.len();
                    // 採点には、最後の一字を読ませた結果はいらない。
                    let mut stop = len.saturating_sub(1);
                    if let (Some(extra), true) = (merge, rank > 0) {
                        let same = candidate.tokens.iter().rev().zip(best.tokens.iter().rev()).take_while(|(a, b)| a == b).count();
                        let tail: usize = candidate.tokens[candidate.tokens.len() - same..].iter().map(|(_, text)| text.chars().count()).sum();
                        let first = candidate.chars.iter().zip(&best.chars).take_while(|(a, b)| a == b).count();
                        stop = stop.min(if extra == 0 { first + 1 } else { len - tail + extra });
                    }
                    new += (1..=stop).filter(|&end| read.insert(&candidate.chars[..end])).count();
                }
                steps[index].push(new);
            }
            lasts[index].push(new);
            trees[index] = trees[index].max(read.len());
        }
    }
    let at = |values: &mut Vec<usize>, q: f64| {
        values.sort_unstable();
        values[((values.len() - 1) as f64 * q).round() as usize]
    };
    let mean = |values: &[usize]| values.iter().sum::<usize>() as f64 / values.len() as f64;
    println!("入力 {} 件（{chunk} 字ごとに区切る）、打鍵 {} 回（かな一字を一回と数える）", pieces.len(), steps[0].len());
    println!("読ませる文字数            打鍵ごと 平均  90%  最大 | 最後の打鍵 平均  90%  最大 | 覚える文字");
    for (index, &(top, merge, lazy)) in scenarios.iter().enumerate() {
        let name = match merge {
            None => format!("上位{top}本を全部"),
            Some(0) => format!("上位{top}本・分かれ目だけ"),
            Some(extra) => format!("上位{top}本・{extra}字で合流"),
        } + if lazy { "（最後にまとめて）" } else { "" };
        println!("{name}\t{:.1}\t{}\t{} | {:.1}\t{}\t{} | {}", mean(&steps[index]), at(&mut steps[index], 0.9), at(&mut steps[index], 1.0),
            mean(&lasts[index]), at(&mut lasts[index], 0.9), at(&mut lasts[index], 1.0), trees[index]);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let env = bench::Env { now, say };
    let size = 48 << 20;
    let base = unsafe { std::alloc::alloc_zeroed(std::alloc::Layout::from_size_align(size, 4096).unwrap()) } as usize;
    let mut arena = lm::Arena { base, size, used: 0 };
    match args.first().map(String::as_str) {
        Some("step8") => bench::shapes::<i8>(&env, &mut arena),
        Some("step16") => bench::shapes::<i16>(&env, &mut arena),
        Some(mode @ ("type8" | "type16")) => {
            let data = std::fs::read(DICTIONARY).expect(DICTIONARY);
            let wanted = args.get(1).map_or("4x320", String::as_str);
            for (name, shape) in bench::SHAPES {
                if name == wanted && mode == "type8" {
                    bench::sessions::<i8>(&env, &mut arena, &data, shape, name);
                } else if name == wanted {
                    bench::sessions::<i16>(&env, &mut arena, &data, shape, name);
                }
            }
        }
        Some(mode @ ("check8" | "check16")) => {
            let data: &'static [u8] = std::fs::read(&args[1]).expect("lm.bin").leak();
            let expected = std::fs::read_to_string(&args[2]).expect("lm.check");
            if mode == "check8" {
                bench::check::<i8>(&env, &mut arena, data, &expected);
            } else {
                bench::check::<i16>(&env, &mut arena, data, &expected);
            }
        }
        Some("count") => {
            let data = std::fs::read(DICTIONARY).expect(DICTIONARY);
            let list = std::fs::read_to_string(&args[1]).expect("list");
            count(&data, &list, args.get(2).map_or(64, |value| value.parse().expect("chunk")));
        }
        _ => eprintln!("usage: host <step8|step16|type8 [形]|type16 [形]|check8 <lm.bin> <lm.check>|check16 …|count <一覧> [字数]>"),
    }
}
