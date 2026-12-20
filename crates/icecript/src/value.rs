//! スクリプトの値

use crate::code::Proto;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

pub type Array = Rc<RefCell<Vec<Value>>>;
pub type Dict = Rc<RefCell<BTreeMap<Rc<str>, Value>>>;

#[derive(Clone)]
pub enum Value {
    /// まだ定義されていないグローバル変数。スクリプトからは見えない
    Undef,
    Void,
    Bool(bool),
    Num(f64),
    Str(Rc<str>),
    Array(Array),
    Dict(Dict),
    Func(Rc<Proto>),
    Native(u16),
}

impl Value {
    pub fn str(text: &str) -> Value {
        Value::Str(Rc::from(text))
    }

    pub fn array(items: Vec<Value>) -> Value {
        Value::Array(Rc::new(RefCell::new(items)))
    }

    pub fn dict(items: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
        Value::Dict(Rc::new(RefCell::new(items.into_iter().map(|(key, value)| (Rc::from(key), value)).collect())))
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Undef | Value::Void => "void",
            Value::Bool(_) => "bool",
            Value::Num(_) => "number",
            Value::Str(_) => "string",
            Value::Array(_) => "array",
            Value::Dict(_) => "dict",
            Value::Func(_) | Value::Native(_) => "fn",
        }
    }

    pub fn truthy(&self) -> bool {
        match self {
            Value::Undef | Value::Void => false,
            Value::Bool(b) => *b,
            Value::Num(n) => *n != 0.0 && !n.is_nan(),
            Value::Str(s) => !s.is_empty(),
            _ => true,
        }
    }

    pub fn equals(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Void | Value::Undef, Value::Void | Value::Undef) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Num(a), Value::Num(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Array(a), Value::Array(b)) => Rc::ptr_eq(a, b),
            (Value::Dict(a), Value::Dict(b)) => Rc::ptr_eq(a, b),
            (Value::Func(a), Value::Func(b)) => Rc::ptr_eq(a, b),
            (Value::Native(a), Value::Native(b)) => a == b,
            _ => false,
        }
    }

    pub fn as_num(&self) -> Option<f64> {
        if let Value::Num(n) = self { Some(*n) } else { None }
    }

    pub fn as_str(&self) -> Option<&str> {
        if let Value::Str(s) = self { Some(s) } else { None }
    }

    /// 辞書のキーにできるか（文字列と数）
    pub fn key(&self) -> Option<Rc<str>> {
        match self {
            Value::Str(s) => Some(s.clone()),
            Value::Num(n) => Some(Rc::from(format_num(*n).as_str())),
            _ => None,
        }
    }

    /// print や文字列の連結で出す形（文字列はそのまま）
    pub fn display(&self) -> String {
        match self {
            Value::Str(s) => s.to_string(),
            _ => self.inspect(usize::MAX),
        }
    }

    /// 配列や辞書の中身の形（文字列は引用符つき）。`budget` 文字を超えたら省く
    pub fn inspect(&self, budget: usize) -> String {
        let mut out = String::new();
        let mut left = budget;
        write_value(&mut out, self, &mut left, 0);
        out
    }
}

const MAX_DEPTH: usize = 6;

fn write_value(out: &mut String, value: &Value, left: &mut usize, depth: usize) {
    if *left == 0 {
        return;
    }
    let before = out.len();
    match value {
        Value::Undef | Value::Void => out.push_str("void"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Num(n) => out.push_str(&format_num(*n)),
        Value::Str(s) => {
            out.push('"');
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    c => out.push(c),
                }
            }
            out.push('"');
        }
        Value::Func(proto) => out.push_str(&format!("<fn {}>", proto.name)),
        Value::Native(_) => out.push_str("<fn>"),
        Value::Array(items) => {
            if depth >= MAX_DEPTH {
                out.push_str("[...]");
            } else {
                out.push('[');
                let items = items.borrow();
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    if *left <= out.len() - before {
                        out.push_str("...");
                        break;
                    }
                    write_value(out, item, &mut shrink(*left, out.len() - before), depth + 1);
                }
                out.push(']');
            }
        }
        Value::Dict(items) => {
            if depth >= MAX_DEPTH {
                out.push_str("{...}");
            } else {
                out.push('{');
                let items = items.borrow();
                for (i, (key, item)) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    if *left <= out.len() - before {
                        out.push_str("...");
                        break;
                    }
                    out.push_str(key);
                    out.push_str(": ");
                    write_value(out, item, &mut shrink(*left, out.len() - before), depth + 1);
                }
                out.push('}');
            }
        }
    }
    *left = left.saturating_sub(out.len() - before);
}

fn shrink(left: usize, used: usize) -> usize {
    left.saturating_sub(used)
}

pub fn format_num(n: f64) -> String {
    if n.is_nan() {
        "nan".to_string()
    } else if n.is_infinite() {
        if n > 0.0 { "inf" } else { "-inf" }.to_string()
    } else if n == libm::trunc(n) && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

impl core::fmt::Debug for Value {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.inspect(200))
    }
}
