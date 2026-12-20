//! icecript（.ic）の処理系。Kingy のアプリから使う。
//!
//! ```text
//! compile(source, &HostSpec)  → Program（または Diagnostic の一覧）
//! run(&Program, &mut Host, &RunOptions) → Outcome（または Diagnostic）
//! diag::render(...)           → AI に返す報告
//! ```
#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod ast;
mod builtins;
mod code;
mod compiler;
pub mod diag;
mod host;
mod json;
mod lexer;
mod parser;
mod value;
mod vm;

pub use builtins::usages as core_usages;
pub use code::{NativeSpec, Program};
pub use compiler::{HostSpec, compile};
pub use diag::{Diagnostic, Status, render};
pub use host::{Host, HostError, Rng, ScriptError, int, num, string};
pub use value::{Value, format_num};
pub use vm::{Outcome, RunOptions, run};
