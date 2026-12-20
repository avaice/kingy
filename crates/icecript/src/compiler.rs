//! 構文木のチェックと、バイトコードへの変換。名前の間違いや引数の数は、動かす前にここで全部見つける

use crate::ast::*;
use crate::builtins;
use crate::code::*;
use crate::diag::{Diagnostic, Status, suggest};
use crate::value::Value;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// ホストが用意する組み込み関数と定数
pub struct HostSpec {
    pub natives: &'static [NativeSpec],
    pub constants: &'static [(&'static str, f64)],
}

const MAX_ERRORS: usize = 12;

// JS などの名前 → 代わりの書き方
const FOREIGN_NAMES: &[(&str, &str)] = &[
    ("console", "use print(...)"),
    ("alert", "use print(...)"),
    ("Math", "there is no Math object; call floor(x), sqrt(x), min(a, b) ... directly"),
    ("parseInt", "use parse(\"int\", text)"),
    ("parseFloat", "use parse(\"float\", text)"),
    ("Number", "use parse(\"number\", text)"),
    ("String", "use str(value)"),
    ("JSON", "use json(text) and toJson(value)"),
    ("Object", "use keys(dict) and values(dict)"),
    ("setTimeout", "there are no timers; loop and call frame()"),
    ("setInterval", "there are no timers; loop and call frame()"),
    ("requestAnimationFrame", "loop and call frame()"),
    ("window", "there is no window object"),
    ("document", "there is no document object"),
    ("process", "there is no process object"),
    ("NaN", "there is no NaN constant"),
    ("Infinity", "there is no Infinity constant"),
];

pub fn compile(source: &str, host: &HostSpec) -> Result<Program, Vec<Diagnostic>> {
    let (tokens, mut errors) = crate::lexer::lex(source);
    let (stmts, parse_errors) = crate::parser::parse(tokens);
    errors.extend(parse_errors);
    if !errors.is_empty() {
        errors.sort_by_key(|e| (e.line, e.col));
        errors.dedup_by_key(|e| e.line);
        return Err(errors);
    }
    Compiler::new(host).compile(&stmts)
}

#[derive(Clone, Copy)]
enum Res {
    Local(u16),
    Global(u32),
    Const(f64),
    Native(u16),
}

struct LoopCtx {
    breaks: Vec<usize>,
    continues: Vec<usize>,
    try_depth: usize,
}

struct FnCtx {
    name: Rc<str>,
    arity: u8,
    line: u32,
    code: Vec<Op>,
    pos: Vec<Pos>,
    consts: Vec<Value>,
    strings: BTreeMap<String, u32>,
    locals: Vec<Rc<str>>,
    scopes: Vec<Vec<(Rc<str>, u16)>>,
    loops: Vec<LoopCtx>,
    try_depth: usize,
    is_main: bool,
}

impl FnCtx {
    fn new(name: &str, line: u32, is_main: bool) -> Self {
        Self {
            name: Rc::from(name),
            arity: 0,
            line,
            code: Vec::new(),
            pos: Vec::new(),
            consts: Vec::new(),
            strings: BTreeMap::new(),
            locals: Vec::new(),
            scopes: Vec::new(),
            loops: Vec::new(),
            try_depth: 0,
            is_main,
        }
    }
}

struct Compiler {
    natives: Vec<NativeSpec>,
    native_index: BTreeMap<&'static str, u16>,
    core_count: usize,
    constants: BTreeMap<&'static str, f64>,
    globals: Vec<GlobalInfo>,
    global_index: BTreeMap<Rc<str>, u32>,
    fn_arity: BTreeMap<u32, (u8, String)>,
    errors: Vec<Diagnostic>,
    f: FnCtx,
}

impl Compiler {
    fn new(host: &HostSpec) -> Self {
        let mut natives: Vec<NativeSpec> = builtins::CORE.iter().map(|native| native.spec).collect();
        let core_count = natives.len();
        natives.extend_from_slice(host.natives);
        let native_index = natives.iter().enumerate().map(|(i, spec)| (spec.name, i as u16)).collect();
        let constants = builtins::CONSTANTS.iter().chain(host.constants.iter()).copied().collect();
        Self {
            natives,
            native_index,
            core_count,
            constants,
            globals: Vec::new(),
            global_index: BTreeMap::new(),
            fn_arity: BTreeMap::new(),
            errors: Vec::new(),
            f: FnCtx::new("(top level)", 1, true),
        }
    }

    fn compile(mut self, stmts: &[Stmt]) -> Result<Program, Vec<Diagnostic>> {
        // トップレベルの var と fn の名前を先に集める（fn は、あとの行にあっても呼べる）
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Var(name, _) => {
                    self.declare_global(name, stmt.pos.line);
                }
                StmtKind::Fn(decl) => {
                    let index = self.declare_global(&decl.name, stmt.pos.line);
                    if self.fn_arity.contains_key(&index) {
                        self.error(stmt.pos, format!("fn '{}' is defined twice", decl.name), None);
                    } else if self.constants.contains_key(decl.name.as_str()) {
                        self.error(stmt.pos, format!("'{}' is a built-in constant", decl.name), None);
                    }
                    let params: Vec<&str> = decl.params.iter().map(|p| p.as_str()).collect();
                    self.fn_arity.insert(index, (decl.params.len().min(255) as u8, format!("{}({})", decl.name, params.join(", "))));
                }
                _ => {}
            }
        }
        // fn を先に作って、トップレベルの最初に登録する
        for stmt in stmts {
            if let StmtKind::Fn(decl) = &stmt.kind {
                let proto = self.function(decl, stmt.pos.line);
                let index = self.global_index[decl.name.as_str()];
                let constant = self.constant(Value::Func(Rc::new(proto)));
                self.emit(Op::Const(constant), stmt.pos);
                self.emit(Op::SetGlobal(index), stmt.pos);
            }
        }
        for stmt in stmts {
            if !matches!(stmt.kind, StmtKind::Fn(_)) {
                self.stmt(stmt);
            }
        }
        self.emit(Op::Void, Pos::NONE);
        self.emit(Op::Return, Pos::NONE);
        if !self.errors.is_empty() {
            let mut errors = self.errors;
            errors.sort_by_key(|e| (e.line, e.col));
            return Err(errors);
        }
        let main = Self::finish(self.f);
        Ok(Program { main: Rc::new(main), globals: self.globals, natives: self.natives, core_count: self.core_count })
    }

    fn finish(f: FnCtx) -> Proto {
        Proto {
            name: f.name,
            arity: f.arity,
            line: f.line,
            nlocals: f.locals.len() as u16,
            code: f.code,
            pos: f.pos,
            consts: f.consts,
            local_names: f.locals,
        }
    }

    fn declare_global(&mut self, name: &str, line: u32) -> u32 {
        if let Some(&index) = self.global_index.get(name) {
            return index;
        }
        let index = self.globals.len() as u32;
        let name: Rc<str> = Rc::from(name);
        self.globals.push(GlobalInfo { name: name.clone(), line });
        self.global_index.insert(name, index);
        index
    }

    fn function(&mut self, decl: &FnDecl, line: u32) -> Proto {
        let outer = core::mem::replace(&mut self.f, FnCtx::new(&decl.name, line, false));
        self.f.arity = decl.params.len().min(255) as u8;
        self.f.scopes.push(Vec::new());
        let mut names: Vec<&str> = Vec::new();
        for param in &decl.params {
            if names.contains(&param.as_str()) {
                self.error(Pos { line, col: 1, len: 0 }, format!("parameter '{param}' appears twice in fn {}", decl.name), None);
            }
            names.push(param);
            self.new_local(param);
        }
        self.block(&decl.body, false);
        self.emit(Op::Void, Pos::NONE);
        self.emit(Op::Return, Pos::NONE);
        let f = core::mem::replace(&mut self.f, outer);
        Self::finish(f)
    }

    // ---- 部品 ----

    fn error(&mut self, pos: Pos, message: String, hint: Option<String>) {
        if self.errors.len() >= MAX_ERRORS {
            return;
        }
        let mut diagnostic = Diagnostic::new(Status::CheckError, message, pos.line, pos.col, pos.len.max(1));
        diagnostic.hint = hint;
        self.errors.push(diagnostic);
    }

    fn emit(&mut self, op: Op, pos: Pos) -> usize {
        self.f.code.push(op);
        self.f.pos.push(pos);
        self.f.code.len() - 1
    }

    fn here(&self) -> usize {
        self.f.code.len()
    }

    fn patch(&mut self, at: usize, target: usize) {
        let target = target as u32;
        self.f.code[at] = match self.f.code[at] {
            Op::Jump(_) => Op::Jump(target),
            Op::JumpIfFalse(_) => Op::JumpIfFalse(target),
            Op::JumpIfFalseKeep(_) => Op::JumpIfFalseKeep(target),
            Op::JumpIfTrueKeep(_) => Op::JumpIfTrueKeep(target),
            Op::TryBegin(_) => Op::TryBegin(target),
            other => other,
        };
    }

    fn constant(&mut self, value: Value) -> u32 {
        self.f.consts.push(value);
        (self.f.consts.len() - 1) as u32
    }

    fn string(&mut self, text: &str) -> u32 {
        if let Some(&index) = self.f.strings.get(text) {
            return index;
        }
        let index = self.constant(Value::str(text));
        self.f.strings.insert(text.to_string(), index);
        index
    }

    fn new_local(&mut self, name: &str) -> u16 {
        let slot = self.f.locals.len().min(u16::MAX as usize) as u16;
        self.f.locals.push(Rc::from(name));
        if let Some(scope) = self.f.scopes.last_mut() {
            scope.push((Rc::from(name), slot));
        }
        slot
    }

    fn resolve(&self, name: &str) -> Option<Res> {
        for scope in self.f.scopes.iter().rev() {
            if let Some((_, slot)) = scope.iter().rev().find(|(n, _)| &**n == name) {
                return Some(Res::Local(*slot));
            }
        }
        if let Some(&index) = self.global_index.get(name) {
            return Some(Res::Global(index));
        }
        if let Some(&value) = self.constants.get(name) {
            return Some(Res::Const(value));
        }
        self.native_index.get(name).map(|&index| Res::Native(index))
    }

    fn undefined(&mut self, name: &str, pos: Pos) {
        let mut candidates: Vec<&str> = Vec::new();
        for scope in &self.f.scopes {
            candidates.extend(scope.iter().map(|(n, _)| &**n));
        }
        candidates.extend(self.global_index.keys().map(|n| &**n));
        candidates.extend(self.constants.keys().copied());
        candidates.extend(self.native_index.keys().copied());
        let hint = if let Some(similar) = suggest(name, candidates.into_iter()) {
            Some(format!("did you mean '{similar}'?"))
        } else if let Some((_, hint)) = FOREIGN_NAMES.iter().find(|(foreign, _)| *foreign == name) {
            Some(hint.to_string())
        } else {
            Some(format!("declare it first: var {name} = ..."))
        };
        self.error(pos, format!("undefined variable '{name}'"), hint);
    }

    fn push_scope(&mut self) {
        self.f.scopes.push(Vec::new());
    }

    fn pop_scope(&mut self) {
        self.f.scopes.pop();
    }

    // トップレベルの文（ブロックの外）の var はグローバル変数にする
    fn global_scope(&self) -> bool {
        self.f.is_main && self.f.scopes.is_empty()
    }

    // ---- 文 ----

    fn block(&mut self, stmts: &[Stmt], scoped: bool) {
        if scoped {
            self.push_scope();
        }
        for stmt in stmts {
            self.stmt(stmt);
        }
        if scoped {
            self.pop_scope();
        }
    }

    fn stmt(&mut self, stmt: &Stmt) {
        let pos = stmt.pos;
        match &stmt.kind {
            StmtKind::Var(name, init) => {
                match init {
                    Some(init) => self.expr(init),
                    None => {
                        self.emit(Op::Void, pos);
                    }
                }
                if self.global_scope() {
                    let index = self.global_index[name.as_str()];
                    self.emit(Op::SetGlobal(index), pos);
                } else {
                    let existing = self.f.scopes.last().and_then(|s| s.iter().rev().find(|(n, _)| &**n == name.as_str()).map(|(_, slot)| *slot));
                    let slot = existing.unwrap_or_else(|| self.new_local(name));
                    self.emit(Op::SetLocal(slot), pos);
                }
            }
            StmtKind::Fn(decl) => {
                self.error(pos, format!("fn '{}' must be declared at the top level", decl.name), Some("move it out of the block or function".into()));
            }
            StmtKind::Expr(expr) => {
                self.expr(expr);
                self.emit(Op::Pop, pos);
            }
            StmtKind::Assign(target, op, value) => self.assign(target, *op, value, pos),
            StmtKind::If(arms, otherwise) => {
                let mut ends = Vec::new();
                for (cond, body) in arms {
                    self.expr(cond);
                    let skip = self.emit(Op::JumpIfFalse(0), cond.pos);
                    self.block(body, true);
                    ends.push(self.emit(Op::Jump(0), pos));
                    let next = self.here();
                    self.patch(skip, next);
                }
                if let Some(body) = otherwise {
                    self.block(body, true);
                }
                let end = self.here();
                for jump in ends {
                    self.patch(jump, end);
                }
            }
            StmtKind::While(cond, body) => {
                let start = self.here();
                self.expr(cond);
                let exit = self.emit(Op::JumpIfFalse(0), cond.pos);
                self.f.loops.push(LoopCtx { breaks: Vec::new(), continues: Vec::new(), try_depth: self.f.try_depth });
                self.block(body, true);
                self.emit(Op::Jump(start as u32), pos);
                let ctx = self.f.loops.pop().unwrap();
                for jump in ctx.continues {
                    self.patch(jump, start);
                }
                let end = self.here();
                self.patch(exit, end);
                for jump in ctx.breaks {
                    self.patch(jump, end);
                }
            }
            StmtKind::For(init, cond, step, body) => {
                self.push_scope();
                if let Some(init) = init {
                    self.stmt(init);
                }
                let start = self.here();
                let exit = cond.as_ref().map(|cond| {
                    self.expr(cond);
                    self.emit(Op::JumpIfFalse(0), cond.pos)
                });
                self.f.loops.push(LoopCtx { breaks: Vec::new(), continues: Vec::new(), try_depth: self.f.try_depth });
                self.block(body, true);
                let step_at = self.here();
                if let Some(step) = step {
                    self.stmt(step);
                }
                self.emit(Op::Jump(start as u32), pos);
                let ctx = self.f.loops.pop().unwrap();
                for jump in ctx.continues {
                    self.patch(jump, step_at);
                }
                let end = self.here();
                if let Some(exit) = exit {
                    self.patch(exit, end);
                }
                for jump in ctx.breaks {
                    self.patch(jump, end);
                }
                self.pop_scope();
            }
            StmtKind::ForIn(name, iter, body) => {
                self.push_scope();
                self.expr(iter);
                self.emit(Op::IterInit, iter.pos);
                let items = self.new_local("$it");
                self.emit(Op::SetLocal(items), pos);
                let counter = self.new_local("$i");
                let zero = self.constant(Value::Num(0.0));
                self.emit(Op::Const(zero), pos);
                self.emit(Op::SetLocal(counter), pos);
                let var = self.new_local(name);
                let start = self.here();
                self.emit(Op::GetLocal(counter), pos);
                self.emit(Op::GetLocal(items), pos);
                self.emit(Op::Len, pos);
                self.emit(Op::Lt, pos);
                let exit = self.emit(Op::JumpIfFalse(0), pos);
                self.emit(Op::GetLocal(items), pos);
                self.emit(Op::GetLocal(counter), pos);
                self.emit(Op::Index, pos);
                self.emit(Op::SetLocal(var), pos);
                self.f.loops.push(LoopCtx { breaks: Vec::new(), continues: Vec::new(), try_depth: self.f.try_depth });
                self.block(body, true);
                let step_at = self.here();
                let one = self.constant(Value::Num(1.0));
                self.emit(Op::GetLocal(counter), pos);
                self.emit(Op::Const(one), pos);
                self.emit(Op::Add, pos);
                self.emit(Op::SetLocal(counter), pos);
                self.emit(Op::Jump(start as u32), pos);
                let ctx = self.f.loops.pop().unwrap();
                for jump in ctx.continues {
                    self.patch(jump, step_at);
                }
                let end = self.here();
                self.patch(exit, end);
                for jump in ctx.breaks {
                    self.patch(jump, end);
                }
                self.pop_scope();
            }
            StmtKind::Break | StmtKind::Continue => {
                let is_break = matches!(stmt.kind, StmtKind::Break);
                let Some(ctx) = self.f.loops.last() else {
                    let word = if is_break { "break" } else { "continue" };
                    self.error(pos, format!("'{word}' outside of a loop"), None);
                    return;
                };
                for _ in ctx.try_depth..self.f.try_depth {
                    self.emit(Op::TryEnd, pos);
                }
                let jump = self.emit(Op::Jump(0), pos);
                let ctx = self.f.loops.last_mut().unwrap();
                if is_break { ctx.breaks.push(jump) } else { ctx.continues.push(jump) }
            }
            StmtKind::Return(value) => {
                match value {
                    Some(value) => self.expr(value),
                    None => {
                        self.emit(Op::Void, pos);
                    }
                }
                self.emit(Op::Return, pos);
            }
            StmtKind::Try(body, name, handler) => {
                let begin = self.emit(Op::TryBegin(0), pos);
                self.f.try_depth += 1;
                self.block(body, true);
                self.f.try_depth -= 1;
                self.emit(Op::TryEnd, pos);
                let skip = self.emit(Op::Jump(0), pos);
                let catch = self.here();
                self.patch(begin, catch);
                self.push_scope();
                match name {
                    Some(name) => {
                        let slot = self.new_local(name);
                        self.emit(Op::SetLocal(slot), pos);
                    }
                    None => {
                        self.emit(Op::Pop, pos);
                    }
                }
                self.block(handler, false);
                self.pop_scope();
                let end = self.here();
                self.patch(skip, end);
            }
            StmtKind::Block(body) => self.block(body, true),
        }
    }

    fn assign(&mut self, target: &Expr, op: Option<BinOp>, value: &Expr, pos: Pos) {
        match &target.kind {
            ExprKind::Var(name) => {
                let res = self.resolve(name);
                let (get, set) = match res {
                    Some(Res::Local(slot)) => (Op::GetLocal(slot), Op::SetLocal(slot)),
                    Some(Res::Global(index)) => (Op::GetGlobal(index), Op::SetGlobal(index)),
                    Some(Res::Const(_) | Res::Native(_)) => {
                        self.error(target.pos, format!("cannot assign to '{name}' (it is built in)"), Some("use another variable name".into()));
                        return;
                    }
                    None => {
                        self.undefined(name, target.pos);
                        return;
                    }
                };
                if let Some(op) = op {
                    self.emit(get, target.pos);
                    self.expr(value);
                    self.emit(binary_op(op), pos);
                } else {
                    self.expr(value);
                }
                self.emit(set, target.pos);
            }
            ExprKind::Index(obj, index) => {
                self.expr(obj);
                self.expr(index);
                if let Some(op) = op {
                    self.emit(Op::Dup2, target.pos);
                    self.emit(Op::Index, target.pos);
                    self.expr(value);
                    self.emit(binary_op(op), pos);
                } else {
                    self.expr(value);
                }
                self.emit(Op::SetIndex, target.pos);
            }
            ExprKind::Member(obj, name) => {
                self.expr(obj);
                let key = self.string(name);
                if let Some(op) = op {
                    self.emit(Op::Dup, target.pos);
                    self.emit(Op::Member(key), target.pos);
                    self.expr(value);
                    self.emit(binary_op(op), pos);
                } else {
                    self.expr(value);
                }
                self.emit(Op::SetMember(key), target.pos);
            }
            _ => {}
        }
    }

    // ---- 式 ----

    fn expr(&mut self, expr: &Expr) {
        let pos = expr.pos;
        match &expr.kind {
            ExprKind::Num(n) => {
                let index = self.constant(Value::Num(*n));
                self.emit(Op::Const(index), pos);
            }
            ExprKind::Str(s) => {
                let index = self.string(s);
                self.emit(Op::Const(index), pos);
            }
            ExprKind::Bool(true) => {
                self.emit(Op::True, pos);
            }
            ExprKind::Bool(false) => {
                self.emit(Op::False, pos);
            }
            ExprKind::Void => {
                self.emit(Op::Void, pos);
            }
            ExprKind::Monkey => {
                self.emit(Op::Monkey, pos);
            }
            ExprKind::Var(name) => match self.resolve(name) {
                Some(Res::Local(slot)) => {
                    self.emit(Op::GetLocal(slot), pos);
                }
                Some(Res::Global(index)) => {
                    self.emit(Op::GetGlobal(index), pos);
                }
                Some(Res::Const(value)) => {
                    let index = self.constant(Value::Num(value));
                    self.emit(Op::Const(index), pos);
                }
                Some(Res::Native(index)) => {
                    let constant = self.constant(Value::Native(index));
                    self.emit(Op::Const(constant), pos);
                }
                None => {
                    self.undefined(name, pos);
                    self.emit(Op::Void, pos);
                }
            },
            ExprKind::Array(items) => {
                for item in items {
                    self.expr(item);
                }
                self.emit(Op::MakeArray(items.len().min(u16::MAX as usize) as u16), pos);
            }
            ExprKind::Dict(items) => {
                for (key, value) in items {
                    let index = self.string(key);
                    self.emit(Op::Const(index), pos);
                    self.expr(value);
                }
                self.emit(Op::MakeDict(items.len().min(u16::MAX as usize) as u16), pos);
            }
            ExprKind::Unary(UnOp::Neg, inner) => {
                if let ExprKind::Num(n) = inner.kind {
                    let index = self.constant(Value::Num(-n));
                    self.emit(Op::Const(index), pos);
                } else {
                    self.expr(inner);
                    self.emit(Op::Neg, pos);
                }
            }
            ExprKind::Unary(UnOp::Not, inner) => {
                self.expr(inner);
                self.emit(Op::Not, pos);
            }
            ExprKind::Binary(op, l, r) => {
                self.expr(l);
                self.expr(r);
                self.emit(binary_op(*op), pos);
            }
            ExprKind::And(l, r) => {
                self.expr(l);
                let skip = self.emit(Op::JumpIfFalseKeep(0), pos);
                self.expr(r);
                let end = self.here();
                self.patch(skip, end);
            }
            ExprKind::Or(l, r) => {
                self.expr(l);
                let skip = self.emit(Op::JumpIfTrueKeep(0), pos);
                self.expr(r);
                let end = self.here();
                self.patch(skip, end);
            }
            ExprKind::Ternary(cond, yes, no) => {
                self.expr(cond);
                let to_no = self.emit(Op::JumpIfFalse(0), pos);
                self.expr(yes);
                let to_end = self.emit(Op::Jump(0), pos);
                let no_at = self.here();
                self.patch(to_no, no_at);
                self.expr(no);
                let end = self.here();
                self.patch(to_end, end);
            }
            ExprKind::Index(obj, index) => {
                self.expr(obj);
                self.expr(index);
                self.emit(Op::Index, pos);
            }
            ExprKind::Member(obj, name) => {
                self.expr(obj);
                let key = self.string(name);
                self.emit(Op::Member(key), pos);
            }
            ExprKind::Call(callee, args) => self.call(callee, args, pos),
            ExprKind::MethodCall(obj, name, args) => {
                self.expr(obj);
                for arg in args {
                    self.expr(arg);
                }
                if args.len() > 254 {
                    self.error(pos, "too many arguments".into(), None);
                }
                let fallback = match self.resolve(name) {
                    Some(Res::Global(index)) if self.fn_arity.contains_key(&index) => Fallback::Global(index),
                    Some(Res::Native(index)) => Fallback::Native(index),
                    _ => Fallback::None,
                };
                let key = self.string(name);
                self.emit(Op::CallMethod(key, args.len().min(254) as u8, fallback), pos);
            }
        }
    }

    fn call(&mut self, callee: &Expr, args: &[Expr], pos: Pos) {
        if args.len() > 254 {
            self.error(pos, "too many arguments".into(), None);
        }
        let argc = args.len().min(254) as u8;
        if let ExprKind::Var(name) = &callee.kind {
            match self.resolve(name) {
                Some(Res::Native(index)) => {
                    let spec = self.natives[index as usize];
                    if args.len() < spec.min as usize || args.len() > spec.max as usize {
                        self.arity_error(pos, spec.name, spec.min, spec.max, args.len(), spec.usage);
                    }
                    for arg in args {
                        self.expr(arg);
                    }
                    self.emit(Op::CallNative(index, argc), pos);
                    return;
                }
                Some(Res::Global(index)) => {
                    if let Some((arity, usage)) = self.fn_arity.get(&index).cloned() {
                        if args.len() != arity as usize {
                            self.arity_error(pos, name, arity, arity, args.len(), &usage);
                        }
                    }
                    self.emit(Op::GetGlobal(index), callee.pos);
                }
                Some(Res::Local(slot)) => {
                    self.emit(Op::GetLocal(slot), callee.pos);
                }
                Some(Res::Const(_)) => {
                    self.error(pos, format!("'{name}' is a number, not a function"), None);
                    self.emit(Op::Void, pos);
                }
                None => {
                    self.undefined(name, callee.pos);
                    self.emit(Op::Void, pos);
                }
            }
        } else {
            self.expr(callee);
        }
        for arg in args {
            self.expr(arg);
        }
        self.emit(Op::Call(argc), pos);
    }

    fn arity_error(&mut self, pos: Pos, name: &str, min: u8, max: u8, got: usize, usage: &str) {
        let expected = if min == max {
            format!("{min} argument{}", if min == 1 { "" } else { "s" })
        } else if max == 255 {
            format!("at least {min} argument{}", if min == 1 { "" } else { "s" })
        } else {
            format!("{min} to {max} arguments")
        };
        self.error(pos, format!("{name} takes {expected}, got {got}"), Some(format!("usage: {usage}")));
    }
}

fn binary_op(op: BinOp) -> Op {
    match op {
        BinOp::Add => Op::Add,
        BinOp::Sub => Op::Sub,
        BinOp::Mul => Op::Mul,
        BinOp::Div => Op::Div,
        BinOp::Mod => Op::Mod,
        BinOp::Eq => Op::Eq,
        BinOp::Ne => Op::Ne,
        BinOp::Lt => Op::Lt,
        BinOp::Le => Op::Le,
        BinOp::Gt => Op::Gt,
        BinOp::Ge => Op::Ge,
    }
}
