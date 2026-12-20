//! JSON と値の変換

use crate::value::{Value, format_num};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

pub fn parse(text: &str) -> Result<Value, String> {
    let mut parser = Parser { chars: text.chars().collect(), i: 0 };
    parser.skip_space();
    let value = parser.value(0)?;
    parser.skip_space();
    if parser.i < parser.chars.len() {
        return Err(parser.error("unexpected text after the value"));
    }
    Ok(value)
}

struct Parser {
    chars: Vec<char>,
    i: usize,
}

impl Parser {
    fn error(&self, message: &str) -> String {
        format!("invalid JSON: {message} at character {}", self.i + 1)
    }

    fn skip_space(&mut self) {
        while self.chars.get(self.i).is_some_and(|c| c.is_whitespace()) {
            self.i += 1;
        }
    }

    fn eat(&mut self, c: char) -> bool {
        if self.chars.get(self.i) == Some(&c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn word(&mut self, word: &str, value: Value) -> Result<Value, String> {
        for c in word.chars() {
            if !self.eat(c) {
                return Err(self.error("unexpected character"));
            }
        }
        Ok(value)
    }

    fn value(&mut self, depth: usize) -> Result<Value, String> {
        if depth > 64 {
            return Err(self.error("nested too deeply"));
        }
        match self.chars.get(self.i) {
            Some('{') => {
                self.i += 1;
                let mut map = BTreeMap::new();
                self.skip_space();
                if self.eat('}') {
                    return Ok(Value::Dict(Rc::new(RefCell::new(map))));
                }
                loop {
                    self.skip_space();
                    if self.chars.get(self.i) != Some(&'"') {
                        return Err(self.error("expected a string key"));
                    }
                    let key = self.string()?;
                    self.skip_space();
                    if !self.eat(':') {
                        return Err(self.error("expected ':'"));
                    }
                    self.skip_space();
                    let value = self.value(depth + 1)?;
                    map.insert(Rc::from(key.as_str()), value);
                    self.skip_space();
                    if self.eat(',') {
                        continue;
                    }
                    if self.eat('}') {
                        break;
                    }
                    return Err(self.error("expected ',' or '}'"));
                }
                Ok(Value::Dict(Rc::new(RefCell::new(map))))
            }
            Some('[') => {
                self.i += 1;
                let mut items = Vec::new();
                self.skip_space();
                if self.eat(']') {
                    return Ok(Value::array(items));
                }
                loop {
                    self.skip_space();
                    items.push(self.value(depth + 1)?);
                    self.skip_space();
                    if self.eat(',') {
                        continue;
                    }
                    if self.eat(']') {
                        break;
                    }
                    return Err(self.error("expected ',' or ']'"));
                }
                Ok(Value::array(items))
            }
            Some('"') => Ok(Value::Str(Rc::from(self.string()?.as_str()))),
            Some('t') => self.word("true", Value::Bool(true)),
            Some('f') => self.word("false", Value::Bool(false)),
            Some('n') => self.word("null", Value::Void),
            Some(c) if *c == '-' || c.is_ascii_digit() => {
                let start = self.i;
                self.i += 1;
                while self.chars.get(self.i).is_some_and(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-')) {
                    self.i += 1;
                }
                let text: String = self.chars[start..self.i].iter().collect();
                text.parse::<f64>().map(Value::Num).map_err(|_| self.error("bad number"))
            }
            Some(_) => Err(self.error("unexpected character")),
            None => Err(self.error("unexpected end")),
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.i += 1;
        let mut out = String::new();
        loop {
            let Some(&c) = self.chars.get(self.i) else {
                return Err(self.error("unterminated string"));
            };
            self.i += 1;
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let Some(&e) = self.chars.get(self.i) else {
                        return Err(self.error("unterminated string"));
                    };
                    self.i += 1;
                    match e {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{8}'),
                        'f' => out.push('\u{c}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let high = self.hex4()?;
                            let code = if (0xD800..0xDC00).contains(&high) && self.chars.get(self.i) == Some(&'\\') && self.chars.get(self.i + 1) == Some(&'u') {
                                self.i += 2;
                                let low = self.hex4()?;
                                0x10000 + ((high - 0xD800) << 10) + (low.wrapping_sub(0xDC00) & 0x3FF)
                            } else {
                                high
                            };
                            out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                        }
                        _ => return Err(self.error("bad escape")),
                    }
                }
                c => out.push(c),
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let mut code = 0;
        for _ in 0..4 {
            let digit = self.chars.get(self.i).and_then(|c| c.to_digit(16));
            let Some(digit) = digit else {
                return Err(self.error("bad \\u escape"));
            };
            code = code * 16 + digit;
            self.i += 1;
        }
        Ok(code)
    }
}

pub fn stringify(value: &Value) -> Result<String, String> {
    let mut out = String::new();
    write(&mut out, value, 0)?;
    Ok(out)
}

fn write(out: &mut String, value: &Value, depth: usize) -> Result<(), String> {
    if depth > 64 {
        return Err("toJson: nested too deeply (does it contain itself?)".into());
    }
    match value {
        Value::Undef | Value::Void => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Num(n) if n.is_finite() => out.push_str(&format_num(*n)),
        Value::Num(_) => out.push_str("null"),
        Value::Str(s) => quote(out, s),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.borrow().iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(out, item, depth + 1)?;
            }
            out.push(']');
        }
        Value::Dict(items) => {
            out.push('{');
            for (i, (key, item)) in items.borrow().iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                quote(out, key);
                out.push(':');
                write(out, item, depth + 1)?;
            }
            out.push('}');
        }
        Value::Func(_) | Value::Native(_) => return Err("toJson: a function cannot be converted".into()),
    }
    Ok(())
}

fn quote(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}
