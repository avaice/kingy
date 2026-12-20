//! 字句解析

use crate::diag::{Diagnostic, Status};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Num(f64),
    Str(String),
    Ident(String),
    // 予約語
    Var,
    Fn,
    If,
    Elif,
    Else,
    While,
    For,
    In,
    Break,
    Continue,
    Return,
    Try,
    Catch,
    True,
    False,
    Void,
    Monkey,
    // 記号
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Semi,
    Colon,
    Dot,
    Question,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Bang,
    Assign,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    AndAnd,
    OrOr,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    PlusPlus,
    MinusMinus,
    Newline,
    Eof,
}

impl Tok {
    pub fn describe(&self) -> String {
        match self {
            Tok::Num(n) => format!("number {}", crate::value::format_num(*n)),
            Tok::Str(_) => "a string".into(),
            Tok::Ident(name) => format!("'{name}'"),
            Tok::Newline => "end of line".into(),
            Tok::Eof => "end of file".into(),
            other => format!("'{}'", other.text()),
        }
    }

    fn text(&self) -> &'static str {
        match self {
            Tok::Var => "var",
            Tok::Fn => "fn",
            Tok::If => "if",
            Tok::Elif => "elif",
            Tok::Else => "else",
            Tok::While => "while",
            Tok::For => "for",
            Tok::In => "in",
            Tok::Break => "break",
            Tok::Continue => "continue",
            Tok::Return => "return",
            Tok::Try => "try",
            Tok::Catch => "catch",
            Tok::True => "true",
            Tok::False => "false",
            Tok::Void => "void",
            Tok::Monkey => "monkey",
            Tok::LParen => "(",
            Tok::RParen => ")",
            Tok::LBrace => "{",
            Tok::RBrace => "}",
            Tok::LBracket => "[",
            Tok::RBracket => "]",
            Tok::Comma => ",",
            Tok::Semi => ";",
            Tok::Colon => ":",
            Tok::Dot => ".",
            Tok::Question => "?",
            Tok::Plus => "+",
            Tok::Minus => "-",
            Tok::Star => "*",
            Tok::Slash => "/",
            Tok::Percent => "%",
            Tok::Bang => "!",
            Tok::Assign => "=",
            Tok::EqEq => "==",
            Tok::NotEq => "!=",
            Tok::Lt => "<",
            Tok::Le => "<=",
            Tok::Gt => ">",
            Tok::Ge => ">=",
            Tok::AndAnd => "&&",
            Tok::OrOr => "||",
            Tok::PlusEq => "+=",
            Tok::MinusEq => "-=",
            Tok::StarEq => "*=",
            Tok::SlashEq => "/=",
            Tok::PercentEq => "%=",
            Tok::PlusPlus => "++",
            Tok::MinusMinus => "--",
            _ => "?",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub line: u32,
    pub col: u32,
    pub len: u32,
}

pub fn lex(source: &str) -> (Vec<Token>, Vec<Diagnostic>) {
    let chars: Vec<char> = source.chars().collect();
    let mut tokens: Vec<Token> = Vec::new();
    let mut errors = Vec::new();
    let (mut i, mut line, mut line_start) = (0, 1u32, 0);
    let error = |message: String, line: u32, col: u32, len: u32| Diagnostic::new(Status::SyntaxError, message, line, col, len);

    while i < chars.len() {
        let c = chars[i];
        let col = (i - line_start + 1) as u32;
        let start = i;
        let push = |tok: Tok, len: usize, tokens: &mut Vec<Token>| {
            tokens.push(Token { tok, line, col, len: len as u32 });
        };
        match c {
            '\n' => {
                if tokens.last().is_some_and(|t| t.tok != Tok::Newline) {
                    push(Tok::Newline, 1, &mut tokens);
                }
                i += 1;
                line += 1;
                line_start = i;
            }
            ' ' | '\t' | '\r' => i += 1,
            '/' if chars.get(i + 1) == Some(&'/') => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '/' if chars.get(i + 1) == Some(&'*') => {
                let (start_line, start_col) = (line, col);
                i += 2;
                loop {
                    if i >= chars.len() {
                        errors.push(error("unterminated comment".into(), start_line, start_col, 2).hint("close it with */"));
                        break;
                    }
                    if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                        i += 2;
                        break;
                    }
                    if chars[i] == '\n' {
                        line += 1;
                        line_start = i + 1;
                    }
                    i += 1;
                }
            }
            '0'..='9' => {
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                if chars.get(i) == Some(&'.') && chars.get(i + 1).is_some_and(|c| c.is_ascii_digit()) {
                    i += 1;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                if matches!(chars.get(i), Some('e' | 'E')) {
                    let mut j = i + 1;
                    if matches!(chars.get(j), Some('+' | '-')) {
                        j += 1;
                    }
                    if chars.get(j).is_some_and(|c| c.is_ascii_digit()) {
                        while j < chars.len() && chars[j].is_ascii_digit() {
                            j += 1;
                        }
                        i = j;
                    }
                }
                let text: String = chars[start..i].iter().collect();
                match text.parse::<f64>() {
                    Ok(n) => push(Tok::Num(n), i - start, &mut tokens),
                    Err(_) => errors.push(error(format!("bad number '{text}'"), line, col, (i - start) as u32)),
                }
            }
            '"' | '\'' => {
                let quote = c;
                i += 1;
                let mut text = String::new();
                let mut closed = false;
                while i < chars.len() && chars[i] != '\n' {
                    let c = chars[i];
                    if c == quote {
                        closed = true;
                        i += 1;
                        break;
                    }
                    if c == '\\' {
                        i += 1;
                        match chars.get(i) {
                            Some('n') => text.push('\n'),
                            Some('t') => text.push('\t'),
                            Some('r') => text.push('\r'),
                            Some('0') => text.push('\0'),
                            Some('\\') => text.push('\\'),
                            Some('"') => text.push('"'),
                            Some('\'') => text.push('\''),
                            Some(other) => {
                                errors.push(error(format!("unknown escape '\\{other}'"), line, (i - line_start) as u32, 2).hint("use \\n \\t \\\\ \\\" \\'"));
                            }
                            None => break,
                        }
                        i += 1;
                    } else {
                        text.push(c);
                        i += 1;
                    }
                }
                if closed {
                    push(Tok::Str(text), i - start, &mut tokens);
                } else {
                    errors.push(error("unterminated string".into(), line, col, (i - start) as u32).hint(format!("close it with {quote} on the same line (use \\n for a line break)")));
                }
            }
            c if c.is_alphabetic() || c == '_' || c == '$' => {
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$') {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                let tok = match word.as_str() {
                    "var" | "let" | "const" => Tok::Var,
                    "fn" | "function" => Tok::Fn,
                    "if" => Tok::If,
                    "elif" => Tok::Elif,
                    "else" => Tok::Else,
                    "while" => Tok::While,
                    "for" => Tok::For,
                    "in" | "of" => Tok::In,
                    "break" => Tok::Break,
                    "continue" => Tok::Continue,
                    "return" => Tok::Return,
                    "try" => Tok::Try,
                    "catch" => Tok::Catch,
                    "true" => Tok::True,
                    "false" => Tok::False,
                    "void" | "null" | "undefined" => Tok::Void,
                    "monkey" => Tok::Monkey,
                    _ => Tok::Ident(word),
                };
                push(tok, i - start, &mut tokens);
            }
            _ => {
                let next = chars.get(i + 1).copied();
                let (tok, len) = match (c, next) {
                    ('=', Some('=')) => (Tok::EqEq, if chars.get(i + 2) == Some(&'=') { 3 } else { 2 }),
                    ('!', Some('=')) => (Tok::NotEq, if chars.get(i + 2) == Some(&'=') { 3 } else { 2 }),
                    ('<', Some('=')) => (Tok::Le, 2),
                    ('>', Some('=')) => (Tok::Ge, 2),
                    ('&', Some('&')) => (Tok::AndAnd, 2),
                    ('|', Some('|')) => (Tok::OrOr, 2),
                    ('+', Some('+')) => (Tok::PlusPlus, 2),
                    ('-', Some('-')) => (Tok::MinusMinus, 2),
                    ('+', Some('=')) => (Tok::PlusEq, 2),
                    ('-', Some('=')) => (Tok::MinusEq, 2),
                    ('*', Some('=')) => (Tok::StarEq, 2),
                    ('/', Some('=')) => (Tok::SlashEq, 2),
                    ('%', Some('=')) => (Tok::PercentEq, 2),
                    ('(', _) => (Tok::LParen, 1),
                    (')', _) => (Tok::RParen, 1),
                    ('{', _) => (Tok::LBrace, 1),
                    ('}', _) => (Tok::RBrace, 1),
                    ('[', _) => (Tok::LBracket, 1),
                    (']', _) => (Tok::RBracket, 1),
                    (',', _) => (Tok::Comma, 1),
                    (';', _) => (Tok::Semi, 1),
                    (':', _) => (Tok::Colon, 1),
                    ('.', _) => (Tok::Dot, 1),
                    ('?', _) => (Tok::Question, 1),
                    ('+', _) => (Tok::Plus, 1),
                    ('-', _) => (Tok::Minus, 1),
                    ('*', _) => (Tok::Star, 1),
                    ('/', _) => (Tok::Slash, 1),
                    ('%', _) => (Tok::Percent, 1),
                    ('!', _) => (Tok::Bang, 1),
                    ('=', _) => (Tok::Assign, 1),
                    ('<', _) => (Tok::Lt, 1),
                    ('>', _) => (Tok::Gt, 1),
                    ('&', _) | ('|', _) => {
                        let d = if c == '&' { "&&" } else { "||" };
                        errors.push(error(format!("unexpected character '{c}'"), line, col, 1).hint(format!("use {d} (bit operators are not supported)")));
                        i += 1;
                        continue;
                    }
                    ('`', _) => {
                        errors.push(error("unexpected character '`'".into(), line, col, 1).hint("template strings are not supported; use \"a\" + b"));
                        i += 1;
                        continue;
                    }
                    _ => {
                        errors.push(error(format!("unexpected character '{c}'"), line, col, 1));
                        i += 1;
                        continue;
                    }
                };
                push(tok, len, &mut tokens);
                i += len;
            }
        }
    }
    let col = (chars.len() - line_start + 1) as u32;
    tokens.push(Token { tok: Tok::Newline, line, col, len: 0 });
    tokens.push(Token { tok: Tok::Eof, line, col, len: 0 });
    (tokens, errors)
}
