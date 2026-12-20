//! エラーの書式。AI が読んで、1 回で直せる形にする

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    SyntaxError,
    CheckError,
    RuntimeError,
    Timeout,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::SyntaxError => "syntax_error",
            Status::CheckError => "check_error",
            Status::RuntimeError => "runtime_error",
            Status::Timeout => "timeout",
        }
    }
}

/// 呼び出しの 1 段（関数の名前と、いま実行している行）
#[derive(Clone, Debug)]
pub struct Frame {
    pub name: String,
    pub line: u32,
}

#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub status: Status,
    pub message: String,
    pub hint: Option<String>,
    pub line: u32,
    pub col: u32,
    pub len: u32,
    pub stack: Vec<Frame>,
    pub locals: Vec<(String, String)>,
    pub globals: Vec<(String, String)>,
}

impl Diagnostic {
    pub fn new(status: Status, message: impl Into<String>, line: u32, col: u32, len: u32) -> Self {
        Self { status, message: message.into(), hint: None, line, col, len, stack: Vec::new(), locals: Vec::new(), globals: Vec::new() }
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

const CONTEXT_BEFORE: usize = 2;
const CONTEXT_AFTER: usize = 1;
const MAX_LINE: usize = 110;
const MAX_STACK: usize = 12;

/// AI に返す報告にする。`output` は、スクリプトが最後に出力した行
pub fn render(diagnostics: &[Diagnostic], file: &str, source: &str, output: &[String]) -> String {
    let Some(first) = diagnostics.first() else {
        return String::from("status: ok\n");
    };
    let lines: Vec<&str> = source.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)).collect();
    let mut out = format!("status: {}\n", first.status.name());
    if diagnostics.len() > 1 {
        out += &format!("errors: {}\n", diagnostics.len());
    }
    for diagnostic in diagnostics {
        out.push('\n');
        out += &format!("error: {}\n", diagnostic.message);
        if diagnostic.line > 0 {
            out += &format!("at: {file}:{}:{}\n", diagnostic.line, diagnostic.col);
            out += &context(&lines, diagnostic);
        }
        if let Some(hint) = &diagnostic.hint {
            out += &format!("hint: {hint}\n");
        }
        if diagnostic.stack.len() > 1 {
            let mut frames: Vec<String> =
                diagnostic.stack.iter().take(MAX_STACK).map(|f| format!("{} ({file}:{})", f.name, f.line)).collect();
            if diagnostic.stack.len() > MAX_STACK {
                frames.push(format!("... {} more", diagnostic.stack.len() - MAX_STACK));
            }
            out += &format!("stack: {}\n", frames.join(" <- "));
        }
        if !diagnostic.locals.is_empty() {
            let locals: Vec<String> = diagnostic.locals.iter().map(|(name, value)| format!("{name}={value}")).collect();
            out += &format!("locals: {}\n", locals.join(", "));
        }
        if !diagnostic.globals.is_empty() {
            let globals: Vec<String> = diagnostic.globals.iter().map(|(name, value)| format!("{name}={value}")).collect();
            out += &format!("globals: {}\n", globals.join(", "));
        }
    }
    if !output.is_empty() {
        out += &format!("\noutput (last {}):\n", output.len());
        for line in output {
            out += &format!("  {line}\n");
        }
    }
    out
}

// エラーの行と、前後の行。エラーの位置に ^ を付ける
fn context(lines: &[&str], diagnostic: &Diagnostic) -> String {
    let line = diagnostic.line as usize;
    let first = line.saturating_sub(CONTEXT_BEFORE).max(1);
    let last = (line + CONTEXT_AFTER).min(lines.len());
    let width = last.to_string().len();
    let mut out = String::new();
    for number in first..=last {
        let text = lines.get(number - 1).copied().unwrap_or("");
        let text: String = text.chars().map(|c| if c == '\t' { ' ' } else { c }).collect();
        let marker = if number == line { '>' } else { ' ' };
        out += &format!("{marker} {number:>width$} | {}\n", clip(&text));
        if number == line {
            let col = (diagnostic.col as usize).saturating_sub(1);
            let carets = "^".repeat((diagnostic.len as usize).max(1).min(MAX_LINE.saturating_sub(col).max(1)));
            out += &format!("  {:>width$} | {}{carets}\n", "", " ".repeat(col.min(MAX_LINE)));
        }
    }
    out
}

fn clip(text: &str) -> String {
    if text.chars().count() <= MAX_LINE {
        text.to_string()
    } else {
        let mut clipped: String = text.chars().take(MAX_LINE).collect();
        clipped += "...";
        clipped
    }
}

/// `name` に近い名前を探す（打ち間違いの候補）
pub fn suggest<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<String> {
    let limit = (name.chars().count() / 3).clamp(1, 2);
    let mut best: Option<(usize, &str)> = None;
    for candidate in candidates {
        if candidate == name || candidate.starts_with('$') {
            continue;
        }
        let distance = edit_distance(name, candidate);
        if distance <= limit && best.is_none_or(|(d, _)| distance < d) {
            best = Some((distance, candidate));
        }
    }
    best.map(|(_, candidate)| candidate.to_string())
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut diagonal = row[0];
        row[0] = i;
        for j in 1..=b.len() {
            let above = row[j];
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            row[j] = (row[j] + 1).min(row[j - 1] + 1).min(diagonal + cost);
            diagonal = above;
        }
    }
    row[b.len()]
}
