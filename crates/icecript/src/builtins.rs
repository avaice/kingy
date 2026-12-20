//! 中に持つ組み込み関数（画面やファイルに関係しないもの）

use crate::code::NativeSpec;
use crate::host::{Host, Rng, ScriptError, int, num, string};
use crate::json;
use crate::value::{Array, Value};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cmp::Ordering;

pub struct Ctx<'a> {
    pub host: &'a mut dyn Host,
    pub rng: &'a mut Rng,
}

type NativeFn = fn(&mut Ctx, &[Value]) -> Result<Value, ScriptError>;
type R = Result<Value, ScriptError>;

pub struct CoreNative {
    pub spec: NativeSpec,
    pub func: NativeFn,
}

macro_rules! native {
    ($name:literal, $min:literal, $max:literal, $usage:literal, $func:expr) => {
        CoreNative { spec: NativeSpec { name: $name, min: $min, max: $max, usage: $usage }, func: $func }
    };
}

/// 組み込み関数の使い方の一覧（言語リファレンスに載せる）
pub fn usages() -> impl Iterator<Item = &'static str> {
    CORE.iter().map(|native| native.spec.usage)
}

pub const CONSTANTS: &[(&str, f64)] = &[("PI", core::f64::consts::PI)];

pub static CORE: &[CoreNative] = &[
    native!("print", 0, 255, "print(value, ...)", print),
    native!("str", 1, 1, "str(value)", to_str),
    native!("parse", 2, 2, "parse(type, value)  type: \"int\" \"float\" \"number\" \"string\"", parse),
    native!("len", 1, 1, "len(string | array | dict)", len),
    native!("push", 2, 255, "push(array, value, ...)", push),
    native!("pop", 1, 1, "pop(array)", pop),
    native!("insert", 3, 3, "insert(array, index, value)", insert),
    native!("remove", 2, 2, "remove(array, index) | remove(dict, key)", remove),
    native!("slice", 2, 3, "slice(string | array, from, to?)", slice),
    native!("find", 2, 2, "find(string | array, item)  -> index or -1", find),
    native!("replace", 3, 3, "replace(text, from, to)", replace),
    native!("upper", 1, 1, "upper(text)", upper),
    native!("lower", 1, 1, "lower(text)", lower),
    native!("trim", 1, 1, "trim(text)", trim),
    native!("split", 2, 2, "split(text, separator)", split),
    native!("join", 1, 2, "join(array, separator?)", join),
    native!("keys", 1, 1, "keys(dict)", keys),
    native!("values", 1, 1, "values(dict)", values),
    native!("has", 2, 2, "has(dict, key) | has(array, item) | has(text, part)", has),
    native!("sort", 1, 1, "sort(array)  numbers or strings, sorts in place", sort),
    native!("range", 1, 2, "range(n) | range(from, to)", range),
    native!("floor", 1, 1, "floor(x)", |_, a| math1(a, "floor", libm::floor)),
    native!("ceil", 1, 1, "ceil(x)", |_, a| math1(a, "ceil", libm::ceil)),
    native!("round", 1, 1, "round(x)", |_, a| math1(a, "round", |x| libm::floor(x + 0.5))),
    native!("abs", 1, 1, "abs(x)", |_, a| math1(a, "abs", libm::fabs)),
    native!("sqrt", 1, 1, "sqrt(x)", |_, a| math1(a, "sqrt", libm::sqrt)),
    native!("sin", 1, 1, "sin(radians)", |_, a| math1(a, "sin", libm::sin)),
    native!("cos", 1, 1, "cos(radians)", |_, a| math1(a, "cos", libm::cos)),
    native!("atan2", 2, 2, "atan2(y, x)", |_, a| Ok(Value::Num(libm::atan2(num(a, 0, "atan2 y")?, num(a, 1, "atan2 x")?)))),
    native!("pow", 2, 2, "pow(base, exponent)", |_, a| Ok(Value::Num(libm::pow(num(a, 0, "pow base")?, num(a, 1, "pow exponent")?)))),
    native!("min", 1, 255, "min(a, b, ...) | min(array)", |_, a| extreme(a, "min", Ordering::Less)),
    native!("max", 1, 255, "max(a, b, ...) | max(array)", |_, a| extreme(a, "max", Ordering::Greater)),
    native!("random", 0, 1, "random() -> 0 to 1 | random(n) -> whole number from 0 to n-1", random),
    native!("type", 1, 1, "type(value)  -> \"number\" \"string\" \"bool\" \"void\" \"array\" \"dict\" \"fn\"", |_, a| Ok(Value::str(a[0].type_name()))),
    native!("json", 1, 1, "json(text)  -> value", |_, a| json::parse(string(a, 0, "json text")?).map_err(ScriptError::new)),
    native!("toJson", 1, 1, "toJson(value)  -> text", |_, a| json::stringify(&a[0]).map(|s| Value::str(&s)).map_err(ScriptError::new)),
    native!("fail", 1, 1, "fail(message)  stops with an error (catch it with try)", |_, a| Err(ScriptError::new(a[0].display()))),
    native!("assert", 1, 2, "assert(condition, message?)", assert),
    native!("ord", 1, 1, "ord(text)  -> code of the first character", ord),
    native!("chr", 1, 1, "chr(code)  -> one-character text", chr),
    native!("fixed", 2, 2, "fixed(x, digits)  -> text with that many decimals", fixed),
];

fn array<'a>(args: &'a [Value], i: usize, name: &str) -> Result<&'a Array, ScriptError> {
    match args.get(i) {
        Some(Value::Array(items)) => Ok(items),
        Some(other) => Err(ScriptError::new(format!("{name} must be an array, got {}", other.type_name()))),
        None => Err(ScriptError::new(format!("{name} is missing"))),
    }
}

fn print(ctx: &mut Ctx, args: &[Value]) -> R {
    let mut line = String::new();
    for (i, arg) in args.iter().enumerate() {
        if i > 0 {
            line.push(' ');
        }
        line.push_str(&arg.display());
    }
    ctx.host.print(&line);
    Ok(Value::Void)
}

fn to_str(_: &mut Ctx, args: &[Value]) -> R {
    Ok(Value::str(&args[0].display()))
}

fn parse(_: &mut Ctx, args: &[Value]) -> R {
    let kind = string(args, 0, "parse type")?;
    let value = &args[1];
    match kind {
        "string" => Ok(Value::str(&value.display())),
        "int" | "float" | "number" => {
            let n = match value {
                Value::Num(n) => *n,
                Value::Str(s) => match s.trim().parse::<f64>() {
                    Ok(n) if n.is_finite() => n,
                    _ => return Err(ScriptError::new(format!("cannot parse {} as {kind}", value.inspect(40)))),
                },
                other => return Err(ScriptError::new(format!("cannot parse {} as {kind}", other.type_name()))),
            };
            Ok(Value::Num(if kind == "int" { libm::trunc(n) } else { n }))
        }
        _ => Err(ScriptError::new(format!("unknown parse type \"{kind}\"")).hint("use \"int\", \"float\", \"number\" or \"string\"")),
    }
}

fn len(_: &mut Ctx, args: &[Value]) -> R {
    Ok(Value::Num(match &args[0] {
        Value::Str(s) => s.chars().count(),
        Value::Array(items) => items.borrow().len(),
        Value::Dict(items) => items.borrow().len(),
        other => return Err(ScriptError::new(format!("len needs a string, array or dict, got {}", other.type_name()))),
    } as f64))
}

fn push(_: &mut Ctx, args: &[Value]) -> R {
    let items = array(args, 0, "push array")?;
    items.borrow_mut().extend(args[1..].iter().cloned());
    Ok(Value::Void)
}

fn pop(_: &mut Ctx, args: &[Value]) -> R {
    let items = array(args, 0, "pop array")?;
    let last = items.borrow_mut().pop();
    last.ok_or_else(|| ScriptError::new("pop from an empty array"))
}

fn insert(_: &mut Ctx, args: &[Value]) -> R {
    let items = array(args, 0, "insert array")?;
    let index = int(args, 1, "insert index")?;
    let len = items.borrow().len();
    if index < 0 || index as usize > len {
        return Err(ScriptError::new(format!("insert index {index} is out of range (len {len})")).hint(format!("valid: 0 to {len}")));
    }
    items.borrow_mut().insert(index as usize, args[2].clone());
    Ok(Value::Void)
}

fn remove(_: &mut Ctx, args: &[Value]) -> R {
    match &args[0] {
        Value::Array(items) => {
            let index = int(args, 1, "remove index")?;
            let len = items.borrow().len();
            if index < 0 || index as usize >= len {
                return Err(ScriptError::new(format!("remove index {index} is out of range (len {len})")));
            }
            Ok(items.borrow_mut().remove(index as usize))
        }
        Value::Dict(items) => {
            let key = args[1].key().ok_or_else(|| ScriptError::new("remove key must be a string or number"))?;
            let removed = items.borrow_mut().remove(&key);
            removed.ok_or_else(|| ScriptError::new(format!("dict has no key \"{key}\"")).hint("test with has(dict, key) first"))
        }
        other => Err(ScriptError::new(format!("remove needs an array or dict, got {}", other.type_name()))),
    }
}

fn clamp_index(len: usize, value: i64) -> usize {
    if value < 0 { (len as i64 + value).max(0) as usize } else { (value as usize).min(len) }
}

fn slice(_: &mut Ctx, args: &[Value]) -> R {
    let from = int(args, 1, "slice from")?;
    let to = if args.len() > 2 { Some(int(args, 2, "slice to")?) } else { None };
    match &args[0] {
        Value::Str(s) => {
            let chars: Vec<char> = s.chars().collect();
            let (a, b) = (clamp_index(chars.len(), from), to.map_or(chars.len(), |t| clamp_index(chars.len(), t)));
            Ok(Value::str(&chars[a..b.max(a)].iter().collect::<String>()))
        }
        Value::Array(items) => {
            let items = items.borrow();
            let (a, b) = (clamp_index(items.len(), from), to.map_or(items.len(), |t| clamp_index(items.len(), t)));
            Ok(Value::array(items[a..b.max(a)].to_vec()))
        }
        other => Err(ScriptError::new(format!("slice needs a string or array, got {}", other.type_name()))),
    }
}

fn find(_: &mut Ctx, args: &[Value]) -> R {
    let found = match &args[0] {
        Value::Str(s) => {
            let needle = string(args, 1, "find text")?;
            s.find(needle).map(|byte| s[..byte].chars().count())
        }
        Value::Array(items) => items.borrow().iter().position(|item| item.equals(&args[1])),
        other => return Err(ScriptError::new(format!("find needs a string or array, got {}", other.type_name()))),
    };
    Ok(Value::Num(found.map_or(-1.0, |i| i as f64)))
}

fn replace(_: &mut Ctx, args: &[Value]) -> R {
    let text = string(args, 0, "replace text")?;
    let from = string(args, 1, "replace from")?;
    let to = string(args, 2, "replace to")?;
    if from.is_empty() {
        return Err(ScriptError::new("replace: the text to find is empty"));
    }
    Ok(Value::str(&text.replace(from, to)))
}

fn upper(_: &mut Ctx, args: &[Value]) -> R {
    Ok(Value::str(&string(args, 0, "upper text")?.to_uppercase()))
}

fn lower(_: &mut Ctx, args: &[Value]) -> R {
    Ok(Value::str(&string(args, 0, "lower text")?.to_lowercase()))
}

fn trim(_: &mut Ctx, args: &[Value]) -> R {
    Ok(Value::str(string(args, 0, "trim text")?.trim()))
}

fn split(_: &mut Ctx, args: &[Value]) -> R {
    let text = string(args, 0, "split text")?;
    let separator = string(args, 1, "split separator")?;
    let parts: Vec<Value> = if separator.is_empty() {
        text.chars().map(|c| Value::str(c.encode_utf8(&mut [0; 4]))).collect()
    } else {
        text.split(separator).map(Value::str).collect()
    };
    Ok(Value::array(parts))
}

fn join(_: &mut Ctx, args: &[Value]) -> R {
    let items = array(args, 0, "join array")?;
    let separator = if args.len() > 1 { string(args, 1, "join separator")? } else { "" };
    let parts: Vec<String> = items.borrow().iter().map(|item| item.display()).collect();
    Ok(Value::str(&parts.join(separator)))
}

fn keys(_: &mut Ctx, args: &[Value]) -> R {
    match &args[0] {
        Value::Dict(items) => Ok(Value::array(items.borrow().keys().map(|k| Value::Str(k.clone())).collect())),
        other => Err(ScriptError::new(format!("keys needs a dict, got {}", other.type_name()))),
    }
}

fn values(_: &mut Ctx, args: &[Value]) -> R {
    match &args[0] {
        Value::Dict(items) => Ok(Value::array(items.borrow().values().cloned().collect())),
        other => Err(ScriptError::new(format!("values needs a dict, got {}", other.type_name()))),
    }
}

fn has(_: &mut Ctx, args: &[Value]) -> R {
    Ok(Value::Bool(match &args[0] {
        Value::Dict(items) => args[1].key().is_some_and(|key| items.borrow().contains_key(&key)),
        Value::Array(items) => items.borrow().iter().any(|item| item.equals(&args[1])),
        Value::Str(s) => s.contains(string(args, 1, "has text")?),
        other => return Err(ScriptError::new(format!("has needs a dict, array or string, got {}", other.type_name()))),
    }))
}

fn sort(_: &mut Ctx, args: &[Value]) -> R {
    let items = array(args, 0, "sort array")?;
    {
        let mut items = items.borrow_mut();
        if items.iter().all(|v| matches!(v, Value::Num(_))) {
            items.sort_by(|a, b| a.as_num().partial_cmp(&b.as_num()).unwrap_or(Ordering::Equal));
        } else if items.iter().all(|v| matches!(v, Value::Str(_))) {
            items.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        } else {
            return Err(ScriptError::new("sort needs an array of only numbers or only strings"));
        }
    }
    Ok(args[0].clone())
}

fn range(_: &mut Ctx, args: &[Value]) -> R {
    let (from, to) = if args.len() == 1 { (0, int(args, 0, "range n")?) } else { (int(args, 0, "range from")?, int(args, 1, "range to")?) };
    if to.saturating_sub(from) > 10_000_000 {
        return Err(ScriptError::new("range is too large (max 10000000)"));
    }
    Ok(Value::array((from..to).map(|i| Value::Num(i as f64)).collect()))
}

fn math1(args: &[Value], name: &str, f: fn(f64) -> f64) -> R {
    Ok(Value::Num(f(num(args, 0, &format!("{name} argument"))?)))
}

fn extreme(args: &[Value], name: &str, want: Ordering) -> R {
    let numbers: Vec<f64> = match args {
        [Value::Array(items)] => items.borrow().iter().map(|v| v.as_num().ok_or_else(|| ScriptError::new(format!("{name} needs numbers, got {}", v.type_name())))).collect::<Result<_, _>>()?,
        _ => (0..args.len()).map(|i| num(args, i, &format!("{name} argument {}", i + 1))).collect::<Result<_, _>>()?,
    };
    let mut best = *numbers.first().ok_or_else(|| ScriptError::new(format!("{name} of an empty array")))?;
    for &n in &numbers[1..] {
        if n.partial_cmp(&best) == Some(want) {
            best = n;
        }
    }
    Ok(Value::Num(best))
}

fn random(ctx: &mut Ctx, args: &[Value]) -> R {
    if args.is_empty() {
        return Ok(Value::Num(ctx.rng.float()));
    }
    let n = num(args, 0, "random n")?;
    if n.is_nan() || n < 1.0 {
        return Err(ScriptError::new(format!("random needs a number of 1 or more, got {}", crate::value::format_num(n))));
    }
    Ok(Value::Num(libm::floor(ctx.rng.float() * libm::floor(n))))
}

fn assert(_: &mut Ctx, args: &[Value]) -> R {
    if args[0].truthy() {
        return Ok(Value::Void);
    }
    Err(ScriptError::new(if args.len() > 1 { args[1].display() } else { "assertion failed".to_string() }))
}

fn ord(_: &mut Ctx, args: &[Value]) -> R {
    let text = string(args, 0, "ord text")?;
    text.chars().next().map(|c| Value::Num(c as u32 as f64)).ok_or_else(|| ScriptError::new("ord of an empty string"))
}

fn chr(_: &mut Ctx, args: &[Value]) -> R {
    let code = int(args, 0, "chr code")?;
    let c = u32::try_from(code).ok().and_then(char::from_u32).ok_or_else(|| ScriptError::new(format!("chr: {code} is not a character code")))?;
    Ok(Value::str(c.encode_utf8(&mut [0; 4])))
}

fn fixed(_: &mut Ctx, args: &[Value]) -> R {
    let x = num(args, 0, "fixed x")?;
    let digits = int(args, 1, "fixed digits")?.clamp(0, 20) as usize;
    Ok(Value::str(&format!("{x:.digits$}")))
}
