//! 関数（色の変換とグラデーションに使う）
use crate::file::File;
use crate::object::{Lexer, Obj, Token};
use alloc::vec;
use alloc::vec::Vec;

const MAX_WORK: usize = 1 << 22; // 1 回に読む量（標本の数。関数 1 つは 4096 個、計算の命令 1 つは 8 個分に数える）

enum Kind {
    Sampled { size: Vec<usize>, encode: Vec<f32>, decode: Vec<f32>, samples: Vec<f32> },
    Power { c0: Vec<f32>, c1: Vec<f32>, n: f32 },
    Stitch { parts: Vec<Function>, bounds: Vec<f32>, encode: Vec<f32> },
    Program(Vec<Op>),
    Join(Vec<Function>), // 出力ごとに分かれた関数の並び
}

enum Op {
    Push(f32),
    Call(&'static str),
    If(Vec<Op>),
    IfElse(Vec<Op>, Vec<Op>),
}

pub struct Function {
    kind: Kind,
    domain: Vec<f32>,
    range: Vec<f32>,
}

const WORDS: [&str; 40] = [
    "abs", "add", "and", "atan", "bitshift", "ceiling", "copy", "cos", "cvi", "cvr", "div", "dup", "eq", "exch", "exp",
    "false", "floor", "ge", "gt", "idiv", "index", "le", "ln", "log", "lt", "mod", "mul", "ne", "neg", "not", "or",
    "pop", "roll", "round", "sin", "sqrt", "sub", "true", "truncate", "xor",
];

fn clamp_pairs(values: &mut [f32], pairs: &[f32]) {
    for (v, p) in values.iter_mut().zip(pairs.chunks_exact(2)) {
        *v = v.min(p[1]).max(p[0]);
    }
}

fn map(v: f32, from: (f32, f32), to: (f32, f32)) -> f32 {
    if from.1 == from.0 { to.0 } else { to.0 + (v - from.0) * (to.1 - to.0) / (from.1 - from.0) }
}

impl Function {
    pub fn read(file: &File, obj: &Obj) -> Option<Function> {
        Self::read_at(file, obj, 0, &mut { MAX_WORK })
    }

    fn read_at(file: &File, obj: &Obj, depth: usize, left: &mut usize) -> Option<Function> {
        if depth > 8 {
            return None;
        }
        *left = left.checked_sub(4096)?;
        let obj = file.resolve(obj);
        if let Some(items) = file.items(&obj) {
            let parts = items.iter().map(|f| Self::read_at(file, f, depth + 1, left)).collect::<Option<_>>()?;
            return Some(Function { kind: Kind::Join(parts), domain: Vec::new(), range: Vec::new() });
        }
        let dict = obj.dict()?;
        let list = |key| file.numbers(dict, key).map(|v| v.iter().map(|&v| v as f32).collect::<Vec<f32>>());
        let domain = list("Domain")?;
        let range = list("Range").unwrap_or_default();
        let kind = match file.int(dict, "FunctionType")? {
            0 => {
                let Obj::Stream(stream) = &obj else { return None };
                let size: Vec<usize> = list("Size")?.iter().map(|&v| (v as usize).max(1)).collect();
                let bits = file.int(dict, "BitsPerSample")?.clamp(1, 32) as usize;
                let outputs = range.len() / 2;
                let total = size.iter().try_fold(outputs, |t, &s| t.checked_mul(s)).filter(|&t| t > 0)?;
                *left = left.checked_sub(total)?;
                if size.len() != domain.len() / 2 || size.is_empty() || size.len() > 8 {
                    return None;
                }
                let data = file.decode(stream);
                let top = ((1u64 << bits) - 1) as f32;
                let samples = (0..total)
                    .map(|i| {
                        let value = (i * bits..(i + 1) * bits).fold(0u64, |v, at| {
                            v << 1 | u64::from(data.get(at / 8).map_or(0, |b| b >> (7 - at % 8) & 1))
                        });
                        value as f32 / top
                    })
                    .collect();
                let encode = list("Encode").filter(|e| e.len() >= size.len() * 2);
                let encode = encode.unwrap_or_else(|| size.iter().flat_map(|&s| [0.0, (s - 1) as f32]).collect());
                let decode = list("Decode").filter(|d| d.len() >= range.len()).unwrap_or_else(|| range.clone());
                Kind::Sampled { size, encode, decode, samples }
            }
            2 => Kind::Power {
                c0: list("C0").unwrap_or_else(|| vec![0.0]),
                c1: list("C1").unwrap_or_else(|| vec![1.0]),
                n: file.num(dict, "N")? as f32,
            },
            3 => {
                let parts: Vec<Function> = file
                    .array(dict, "Functions")?
                    .iter()
                    .map(|f| Self::read_at(file, f, depth + 1, left))
                    .collect::<Option<_>>()?;
                let (bounds, encode) = (list("Bounds")?, list("Encode")?);
                if parts.is_empty() || bounds.len() + 1 < parts.len() || encode.len() < parts.len() * 2 {
                    return None;
                }
                Kind::Stitch { parts, bounds, encode }
            }
            4 => {
                let Obj::Stream(stream) = &obj else { return None };
                let data = file.decode(stream);
                let mut lexer = Lexer::new(&data, 0);
                let Token::Word(b"{") = lexer.next()? else { return None };
                Kind::Program(program(&mut lexer, 0, left)?)
            }
            _ => return None,
        };
        let function = Function { kind, domain, range };
        *left = left.checked_sub(function.lists())?;
        (function.domain.len() >= 2).then_some(function)
    }

    // 標本と命令のほかの、数の並びの長さ
    fn lists(&self) -> usize {
        self.domain.len()
            + self.range.len()
            + match &self.kind {
                Kind::Sampled { encode, decode, .. } => encode.len() + decode.len(),
                Kind::Power { c0, c1, .. } => c0.len() + c1.len(),
                Kind::Stitch { bounds, encode, .. } => bounds.len() + encode.len(),
                _ => 0,
            }
    }

    /// 使っているメモリの目安
    pub fn size(&self) -> usize {
        let own = match &self.kind {
            Kind::Sampled { samples, .. } => samples.len() * 4,
            Kind::Program(ops) => count(ops) * size_of::<Op>(),
            Kind::Stitch { parts, .. } | Kind::Join(parts) => parts.iter().map(Function::size).sum(),
            Kind::Power { .. } => 0,
        };
        size_of::<Function>() + self.lists() * 4 + own
    }

    pub fn call(&self, input: &[f32]) -> Vec<f32> {
        let mut input = input.to_vec();
        clamp_pairs(&mut input, &self.domain);
        let x = input.first().copied().unwrap_or(0.0);
        let mut out = match &self.kind {
            Kind::Join(parts) => parts.iter().map(|f| f.call(&input).first().copied().unwrap_or(0.0)).collect(),
            Kind::Power { c0, c1, n } => {
                let t = if *n == 1.0 { x } else { libm::powf(x, *n) };
                c0.iter().zip(c1).map(|(a, b)| a + t * (b - a)).collect()
            }
            Kind::Stitch { parts, bounds, encode } => {
                let i = bounds.iter().take(parts.len() - 1).take_while(|&&b| x >= b).count();
                let low = if i == 0 { self.domain[0] } else { bounds[i - 1] };
                let high = if i == parts.len() - 1 { self.domain[1] } else { bounds[i] };
                parts[i].call(&[map(x, (low, high), (encode[i * 2], encode[i * 2 + 1]))])
            }
            Kind::Sampled { size, encode, decode, samples } => {
                let outputs = self.range.len() / 2;
                // 軸ごとの、下の格子点と割合
                let axes: Vec<(usize, f32)> = (0..size.len())
                    .map(|i| {
                        let domain = (self.domain[i * 2], self.domain[i * 2 + 1]);
                        let v = map(input.get(i).copied().unwrap_or(0.0), domain, (encode[i * 2], encode[i * 2 + 1]));
                        let v = v.max(0.0).min((size[i] - 1) as f32);
                        let low = (v as usize).min(size[i].saturating_sub(2));
                        (low, v - low as f32)
                    })
                    .collect();
                let mut out = vec![0.0; outputs];
                for corner in 0..1usize << size.len() {
                    let (mut at, mut step, mut weight) = (0, 1, 1.0);
                    for (i, &(low, part)) in axes.iter().enumerate() {
                        let up = corner >> i & 1;
                        at += (low + up).min(size[i] - 1) * step;
                        step *= size[i];
                        weight *= if up == 1 { part } else { 1.0 - part };
                    }
                    if weight > 0.0 {
                        for (j, o) in out.iter_mut().enumerate() {
                            *o += weight * samples[at * outputs + j];
                        }
                    }
                }
                out.iter_mut().zip(decode.chunks_exact(2)).for_each(|(o, d)| *o = d[0] + *o * (d[1] - d[0]));
                out
            }
            Kind::Program(ops) => {
                let mut stack = input;
                run(ops, &mut stack);
                let outputs = self.range.len() / 2;
                stack.split_off(stack.len().saturating_sub(outputs))
            }
        };
        clamp_pairs(&mut out, &self.range);
        out
    }
}

// 中の並びも含めた、命令の数
fn count(ops: &[Op]) -> usize {
    let inner = |op: &Op| match op {
        Op::If(then) => count(then),
        Op::IfElse(then, other) => count(then) + count(other),
        _ => 0,
    };
    ops.iter().map(|op| 1 + inner(op)).sum()
}

fn program(lexer: &mut Lexer, depth: usize, left: &mut usize) -> Option<Vec<Op>> {
    let mut ops = Vec::new();
    let mut blocks = Vec::new();
    loop {
        *left = left.checked_sub(8)?;
        match lexer.next()? {
            Token::Obj(Obj::Bool(v)) => ops.push(Op::Push(f32::from(u8::from(v)))),
            Token::Obj(obj) => ops.push(Op::Push(obj.num()? as f32)),
            Token::Word(b"{") if depth < 16 => blocks.push(program(lexer, depth + 1, left)?),
            Token::Word(b"}") => return Some(ops),
            Token::Word(b"if") => ops.push(Op::If(blocks.pop()?)),
            Token::Word(b"ifelse") => {
                let other = blocks.pop()?;
                ops.push(Op::IfElse(blocks.pop()?, other));
            }
            Token::Word(word) => ops.push(Op::Call(WORDS.iter().find(|w| w.as_bytes() == word)?)),
        }
    }
}

fn run(ops: &[Op], s: &mut Vec<f32>) {
    for op in ops {
        match op {
            Op::Push(v) => s.push(*v),
            Op::If(then) => {
                if s.pop().unwrap_or(0.0) != 0.0 {
                    run(then, s);
                }
            }
            Op::IfElse(then, other) => run(if s.pop().unwrap_or(0.0) != 0.0 { then } else { other }, s),
            Op::Call(word) => call(word, s),
        }
        if s.len() > 256 {
            return;
        }
    }
}

fn call(word: &str, s: &mut Vec<f32>) {
    const DEGREES: f32 = core::f32::consts::PI / 180.0;
    let b = s.pop().unwrap_or(0.0);
    let flag = |v: bool| f32::from(u8::from(v));
    // 1 つ使うもの
    let one = match word {
        "abs" => Some(b.abs()),
        "ceiling" => Some(libm::ceilf(b)),
        "cos" => Some(libm::cosf(b * DEGREES)),
        "cvi" | "truncate" => Some(libm::truncf(b)),
        "cvr" => Some(b),
        "floor" => Some(libm::floorf(b)),
        "ln" => Some(libm::logf(b)),
        "log" => Some(libm::log10f(b)),
        "neg" => Some(-b),
        "not" => Some(if b == 0.0 || b == 1.0 { 1.0 - b } else { !(b as i32) as f32 }),
        "round" => Some(libm::floorf(b + 0.5)),
        "sin" => Some(libm::sinf(b * DEGREES)),
        "sqrt" => Some(libm::sqrtf(b.max(0.0))),
        _ => None,
    };
    if let Some(v) = one {
        s.push(v);
        return;
    }
    match word {
        "true" | "false" => {
            s.push(b);
            s.push(flag(word == "true"));
        }
        "pop" => {}
        "dup" => s.extend([b, b]),
        "index" => {
            let at = (s.len() as i64 - 1 - b as i64).max(0) as usize;
            s.push(s.get(at).copied().unwrap_or(0.0));
        }
        "copy" => {
            let from = s.len().saturating_sub(b.max(0.0) as usize);
            s.extend_from_within(from..);
        }
        "roll" => {
            let count = (s.pop().unwrap_or(0.0).max(0.0) as usize).min(s.len());
            if count > 0 {
                let from = s.len() - count;
                s[from..].rotate_right((b as i64).rem_euclid(count as i64) as usize);
            }
        }
        _ => {
            let a = s.pop().unwrap_or(0.0);
            let whole = if b as i32 == 0 { 1 } else { b as i32 };
            let value = match word {
                "add" => a + b,
                "sub" => a - b,
                "mul" => a * b,
                "div" => {
                    if b == 0.0 {
                        0.0
                    } else {
                        a / b
                    }
                }
                "idiv" => (a as i32).wrapping_div(whole) as f32,
                "mod" => (a as i32).wrapping_rem(whole) as f32,
                "exp" => libm::powf(a, b),
                "atan" => {
                    let angle = libm::atan2f(a, b) / DEGREES;
                    if angle < 0.0 { angle + 360.0 } else { angle }
                }
                "and" => (a as i32 & b as i32) as f32,
                "or" => (a as i32 | b as i32) as f32,
                "xor" => (a as i32 ^ b as i32) as f32,
                "bitshift" if b >= 0.0 => (a as i32).wrapping_shl(b as u32) as f32,
                "bitshift" => (a as i32).wrapping_shr(-b as u32) as f32,
                "eq" => flag(a == b),
                "ne" => flag(a != b),
                "gt" => flag(a > b),
                "ge" => flag(a >= b),
                "lt" => flag(a < b),
                "le" => flag(a <= b),
                _ => {
                    // exch
                    s.push(b);
                    a
                }
            };
            s.push(value);
        }
    }
}
