//! バイトコードを動かす

use crate::builtins::{CORE, Ctx};
use crate::code::*;
use crate::diag::{Diagnostic, Frame, Status, suggest};
use crate::host::{Host, HostError, Rng, ScriptError};
use crate::value::{Value, format_num};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

const MAX_DEPTH: usize = 10_000;
const MAX_LOCALS_SHOWN: usize = 12;
const MAX_ITER: i64 = 10_000_000;

pub struct RunOptions {
    /// 実行する命令の数の上限（無限ループを止める）
    pub max_steps: u64,
    pub seed: u64,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self { max_steps: u64::MAX, seed: 1 }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Finished,
    /// ホストが止めた
    Halted,
}

pub fn run(program: &Program, host: &mut dyn Host, options: &RunOptions) -> Result<Outcome, Diagnostic> {
    let mut vm = Vm {
        program,
        host,
        rng: Rng::new(options.seed),
        stack: Vec::new(),
        proto: program.main.clone(),
        pc: 0,
        base: 0,
        handlers: Vec::new(),
        saved: Vec::new(),
        globals: alloc::vec![Value::Undef; program.globals.len()],
        steps: 0,
        max_steps: options.max_steps,
        arg_buf: Vec::new(),
    };
    vm.stack.resize(program.main.nlocals as usize, Value::Void);
    vm.execute()
}

struct Handler {
    catch: usize,
    stack_len: usize,
}

struct Saved {
    proto: Rc<Proto>,
    pc: usize,
    base: usize,
    handlers: Vec<Handler>,
}

enum Fault {
    Error(ScriptError),
    Halt,
    Timeout,
}

impl From<ScriptError> for Fault {
    fn from(error: ScriptError) -> Self {
        Fault::Error(error)
    }
}

type R<T = ()> = Result<T, Fault>;

fn error<T>(message: impl Into<String>) -> R<T> {
    Err(Fault::Error(ScriptError::new(message)))
}

fn error_hint<T>(message: impl Into<String>, hint: impl Into<String>) -> R<T> {
    Err(Fault::Error(ScriptError::new(message).hint(hint)))
}

struct Vm<'a> {
    program: &'a Program,
    host: &'a mut dyn Host,
    rng: Rng,
    stack: Vec<Value>,
    proto: Rc<Proto>,
    pc: usize,
    base: usize,
    handlers: Vec<Handler>,
    saved: Vec<Saved>,
    globals: Vec<Value>,
    steps: u64,
    max_steps: u64,
    arg_buf: Vec<Value>,
}

impl Vm<'_> {
    fn execute(&mut self) -> Result<Outcome, Diagnostic> {
        loop {
            match self.run_ops() {
                Ok(outcome) => return Ok(outcome),
                Err(Fault::Halt) => return Ok(Outcome::Halted),
                Err(Fault::Timeout) => {
                    return Err(self.diagnostic(
                        Status::Timeout,
                        format!("step limit exceeded ({} steps)", self.max_steps),
                        Some("an endless loop? add a break, or call frame() in the loop".into()),
                    ));
                }
                Err(Fault::Error(error)) => {
                    if self.has_handler() {
                        let line = self.position().line;
                        self.unwind(&error, line);
                    } else {
                        return Err(self.diagnostic(Status::RuntimeError, error.message, error.hint));
                    }
                }
            }
        }
    }

    fn has_handler(&self) -> bool {
        !self.handlers.is_empty() || self.saved.iter().any(|s| !s.handlers.is_empty())
    }

    // try の catch まで戻って、エラーの情報を渡す
    fn unwind(&mut self, error: &ScriptError, line: u32) {
        loop {
            if let Some(handler) = self.handlers.pop() {
                self.stack.truncate(handler.stack_len);
                self.pc = handler.catch;
                let mut items = BTreeMap::new();
                items.insert(Rc::from("message"), Value::str(&error.message));
                items.insert(Rc::from("line"), Value::Num(line as f64));
                self.stack.push(Value::Dict(Rc::new(RefCell::new(items))));
                return;
            }
            let Some(saved) = self.saved.pop() else {
                return;
            };
            self.proto = saved.proto;
            self.pc = saved.pc;
            self.base = saved.base;
            self.handlers = saved.handlers;
        }
    }

    fn position(&self) -> Pos {
        self.proto.pos.get(self.pc.saturating_sub(1)).copied().unwrap_or(Pos::NONE)
    }

    fn diagnostic(&self, status: Status, message: String, hint: Option<String>) -> Diagnostic {
        let pos = self.position();
        let mut diagnostic = Diagnostic::new(status, message, pos.line, pos.col, pos.len.max(1));
        diagnostic.hint = hint;
        diagnostic.stack.push(Frame { name: self.proto.name.to_string(), line: pos.line });
        for saved in self.saved.iter().rev() {
            let line = saved.proto.pos.get(saved.pc.saturating_sub(1)).map_or(0, |p| p.line);
            diagnostic.stack.push(Frame { name: saved.proto.name.to_string(), line });
        }
        for (slot, name) in self.proto.local_names.iter().enumerate() {
            if name.starts_with('$') {
                continue;
            }
            if let Some(value) = self.stack.get(self.base + slot) {
                if diagnostic.locals.len() >= MAX_LOCALS_SHOWN {
                    diagnostic.locals.push(("...".into(), String::new()));
                    break;
                }
                diagnostic.locals.push((name.to_string(), value.inspect(40)));
            }
        }
        for (info, value) in self.program.globals.iter().zip(&self.globals) {
            if matches!(value, Value::Undef | Value::Func(_)) {
                continue;
            }
            if diagnostic.globals.len() >= MAX_LOCALS_SHOWN {
                diagnostic.globals.push(("...".into(), String::new()));
                break;
            }
            diagnostic.globals.push((info.name.to_string(), value.inspect(40)));
        }
        diagnostic
    }

    fn pop(&mut self) -> Value {
        self.stack.pop().unwrap_or(Value::Void)
    }

    fn run_ops(&mut self) -> R<Outcome> {
        loop {
            self.steps += 1;
            if self.steps > self.max_steps {
                return Err(Fault::Timeout);
            }
            let op = self.proto.code[self.pc];
            self.pc += 1;
            match op {
                Op::Const(i) => {
                    let value = self.proto.consts[i as usize].clone();
                    self.stack.push(value);
                }
                Op::Void => self.stack.push(Value::Void),
                Op::True => self.stack.push(Value::Bool(true)),
                Op::False => self.stack.push(Value::Bool(false)),
                Op::Monkey => {
                    let b = self.rng.next() & 1 == 1;
                    self.stack.push(Value::Bool(b));
                }
                Op::GetLocal(slot) => {
                    let value = self.stack[self.base + slot as usize].clone();
                    self.stack.push(value);
                }
                Op::SetLocal(slot) => {
                    let value = self.pop();
                    self.stack[self.base + slot as usize] = value;
                }
                Op::GetGlobal(i) => {
                    let value = self.globals[i as usize].clone();
                    if let Value::Undef = value {
                        let info = &self.program.globals[i as usize];
                        return error_hint(
                            format!("variable '{}' is used before it is set", info.name),
                            format!("it is declared on line {}; move that line above this use", info.line),
                        );
                    }
                    self.stack.push(value);
                }
                Op::SetGlobal(i) => {
                    let value = self.pop();
                    self.globals[i as usize] = value;
                }
                Op::Pop => {
                    self.stack.pop();
                }
                Op::Dup => {
                    let value = self.stack.last().cloned().unwrap_or(Value::Void);
                    self.stack.push(value);
                }
                Op::Dup2 => {
                    let n = self.stack.len();
                    let (a, b) = (self.stack[n - 2].clone(), self.stack[n - 1].clone());
                    self.stack.push(a);
                    self.stack.push(b);
                }
                Op::Add => {
                    let (b, a) = (self.pop(), self.pop());
                    let value = add(a, b)?;
                    self.stack.push(value);
                }
                Op::Sub | Op::Mul | Op::Div | Op::Mod => {
                    let (b, a) = (self.pop(), self.pop());
                    let value = arithmetic(op, &a, &b)?;
                    self.stack.push(value);
                }
                Op::Neg => match self.pop() {
                    Value::Num(n) => self.stack.push(Value::Num(-n)),
                    other => return error(format!("cannot negate {}", other.type_name())),
                },
                Op::Not => {
                    let value = self.pop();
                    self.stack.push(Value::Bool(!value.truthy()));
                }
                Op::Eq | Op::Ne => {
                    let (b, a) = (self.pop(), self.pop());
                    let equal = a.equals(&b);
                    self.stack.push(Value::Bool(if matches!(op, Op::Eq) { equal } else { !equal }));
                }
                Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                    let (b, a) = (self.pop(), self.pop());
                    let value = compare(op, &a, &b)?;
                    self.stack.push(Value::Bool(value));
                }
                Op::Jump(target) => self.pc = target as usize,
                Op::JumpIfFalse(target) => {
                    if !self.pop().truthy() {
                        self.pc = target as usize;
                    }
                }
                Op::JumpIfFalseKeep(target) => {
                    if self.stack.last().is_some_and(|v| !v.truthy()) {
                        self.pc = target as usize;
                    } else {
                        self.stack.pop();
                    }
                }
                Op::JumpIfTrueKeep(target) => {
                    if self.stack.last().is_some_and(|v| v.truthy()) {
                        self.pc = target as usize;
                    } else {
                        self.stack.pop();
                    }
                }
                Op::Call(argc) => self.call_value(argc as usize)?,
                Op::CallNative(index, argc) => self.call_native(index as usize, argc as usize)?,
                Op::CallMethod(name, argc, fallback) => self.call_method(name as usize, argc as usize, fallback)?,
                Op::Return => {
                    let result = self.pop();
                    let Some(saved) = self.saved.pop() else {
                        return Ok(Outcome::Finished);
                    };
                    self.stack.truncate(self.base - 1);
                    self.stack.push(result);
                    self.proto = saved.proto;
                    self.pc = saved.pc;
                    self.base = saved.base;
                    self.handlers = saved.handlers;
                }
                Op::MakeArray(n) => {
                    let items = self.stack.split_off(self.stack.len() - n as usize);
                    self.stack.push(Value::array(items));
                }
                Op::MakeDict(n) => {
                    let pairs = self.stack.split_off(self.stack.len() - 2 * n as usize);
                    let mut items = BTreeMap::new();
                    let mut pairs = pairs.into_iter();
                    while let (Some(Value::Str(key)), Some(value)) = (pairs.next(), pairs.next()) {
                        items.insert(key, value);
                    }
                    self.stack.push(Value::Dict(Rc::new(RefCell::new(items))));
                }
                Op::Index => {
                    let (index, obj) = (self.pop(), self.pop());
                    let value = index_value(&obj, &index)?;
                    self.stack.push(value);
                }
                Op::SetIndex => {
                    let (value, index, obj) = (self.pop(), self.pop(), self.pop());
                    set_index(&obj, &index, value)?;
                }
                Op::Member(name) => {
                    let obj = self.pop();
                    let key = self.proto.consts[name as usize].clone();
                    let value = member(&obj, &key)?;
                    self.stack.push(value);
                }
                Op::SetMember(name) => {
                    let (value, obj) = (self.pop(), self.pop());
                    let key = self.proto.consts[name as usize].clone();
                    match &obj {
                        Value::Dict(_) => set_index(&obj, &key, value)?,
                        other => return error(format!("cannot set '.{}' on {}", key.display(), other.type_name())),
                    }
                }
                Op::IterInit => {
                    let value = self.pop();
                    let items = iterable(value)?;
                    self.stack.push(items);
                }
                Op::Len => {
                    let value = self.pop();
                    let len = if let Value::Array(items) = &value { items.borrow().len() } else { 0 };
                    self.stack.push(Value::Num(len as f64));
                }
                Op::TryBegin(catch) => {
                    let stack_len = self.stack.len();
                    self.handlers.push(Handler { catch: catch as usize, stack_len });
                }
                Op::TryEnd => {
                    self.handlers.pop();
                }
            }
        }
    }

    // 呼ぶもの（関数）が、argc 個の引数の下にある
    fn call_value(&mut self, argc: usize) -> R {
        let callee = self.stack.len() - argc - 1;
        match self.stack[callee].clone() {
            Value::Func(proto) => self.enter(proto, argc),
            Value::Native(index) => {
                self.call_native(index as usize, argc)?;
                let result = self.pop();
                self.stack.truncate(callee);
                self.stack.push(result);
                Ok(())
            }
            other => {
                let hint = if matches!(other, Value::Void) { "the value is void: the name holds nothing" } else { "only functions can be called" };
                error_hint(format!("cannot call {} as a function", other.type_name()), hint)
            }
        }
    }

    fn enter(&mut self, proto: Rc<Proto>, argc: usize) -> R {
        if argc != proto.arity as usize {
            let plural = if proto.arity == 1 { "" } else { "s" };
            return error_hint(format!("{} takes {} argument{plural}, got {argc}", proto.name, proto.arity), format!("usage: {}", proto.usage()));
        }
        if self.saved.len() >= MAX_DEPTH {
            return error_hint(format!("call depth exceeded {MAX_DEPTH}"), "a function calls itself without an end?");
        }
        let base = self.stack.len() - argc;
        self.stack.resize(base + proto.nlocals as usize, Value::Void);
        let handlers = core::mem::take(&mut self.handlers);
        let caller = core::mem::replace(&mut self.proto, proto);
        self.saved.push(Saved { proto: caller, pc: self.pc, base: self.base, handlers });
        self.pc = 0;
        self.base = base;
        Ok(())
    }

    // 引数 argc 個を取って、結果を積む
    fn call_native(&mut self, index: usize, argc: usize) -> R {
        let spec = self.program.natives[index];
        if argc < spec.min as usize || argc > spec.max as usize {
            return error_hint(format!("{} takes {}, got {argc}", spec.name, expected(&spec)), format!("usage: {}", spec.usage));
        }
        let start = self.stack.len() - argc;
        let mut args = core::mem::take(&mut self.arg_buf);
        args.clear();
        args.extend(self.stack.drain(start..));
        let result = if index < self.program.core_count {
            let mut ctx = Ctx { host: &mut *self.host, rng: &mut self.rng };
            (CORE[index].func)(&mut ctx, &args).map_err(Fault::Error)
        } else {
            self.host.call(index - self.program.core_count, &args).map_err(|e| match e {
                HostError::Error(error) => Fault::Error(error),
                HostError::Halt => Fault::Halt,
            })
        };
        args.clear();
        self.arg_buf = args;
        self.stack.push(result?);
        Ok(())
    }

    fn call_method(&mut self, name: usize, argc: usize, fallback: Fallback) -> R {
        let obj_at = self.stack.len() - argc - 1;
        let name = self.proto.consts[name].clone();
        let name = name.as_str().unwrap_or("?");
        // 辞書に入っている関数
        if let Value::Dict(items) = &self.stack[obj_at] {
            let item = items.borrow().get(name).cloned();
            if let Some(callee @ (Value::Func(_) | Value::Native(_))) = item {
                self.stack[obj_at] = callee;
                return self.call_value(argc);
            }
        }
        match fallback {
            Fallback::Native(index) => self.call_native(index as usize, argc + 1),
            Fallback::Global(index) => {
                let callee = self.globals[index as usize].clone();
                let Value::Func(proto) = callee else {
                    return error(format!("'{name}' is not a function yet"));
                };
                self.stack.insert(obj_at, Value::Void);
                self.enter(proto, argc + 1)
            }
            Fallback::None => {
                let obj = &self.stack[obj_at];
                let message = format!("{} has no function '{name}'", obj.type_name());
                let similar = suggest(name, self.program.natives.iter().map(|n| n.name));
                match (obj, similar) {
                    (Value::Dict(_), _) => error_hint(message, "call a function as name(dict, ...); the dict has no such key"),
                    (_, Some(similar)) => error_hint(message, format!("did you mean {similar}(...)?")),
                    _ => error_hint(message, "call functions as name(value, ...)"),
                }
            }
        }
    }
}

fn expected(spec: &NativeSpec) -> String {
    let s = |n: u8| if n == 1 { "" } else { "s" };
    if spec.min == spec.max {
        format!("{} argument{}", spec.min, s(spec.min))
    } else if spec.max == 255 {
        format!("at least {} argument{}", spec.min, s(spec.min))
    } else {
        format!("{} to {} arguments", spec.min, spec.max)
    }
}

fn types(a: &Value, b: &Value) -> String {
    format!("{} and {}", a.type_name(), b.type_name())
}

fn void_hint(a: &Value, b: &Value) -> Option<&'static str> {
    if matches!(a, Value::Void) || matches!(b, Value::Void) {
        Some("one side is void: a variable was never set, or a function returned nothing")
    } else {
        None
    }
}

fn add(a: Value, b: Value) -> R<Value> {
    Ok(match (&a, &b) {
        (Value::Num(x), Value::Num(y)) => Value::Num(x + y),
        (Value::Str(_), _) | (_, Value::Str(_)) => {
            let mut text = a.display();
            text.push_str(&b.display());
            Value::str(&text)
        }
        (Value::Array(x), Value::Array(y)) => {
            let mut items = x.borrow().clone();
            items.extend(y.borrow().iter().cloned());
            Value::array(items)
        }
        _ => {
            let message = format!("cannot use '+' on {}", types(&a, &b));
            return match void_hint(&a, &b) {
                Some(hint) => error_hint(message, hint),
                None => error_hint(message, "'+' works on two numbers, a string and anything, or two arrays"),
            };
        }
    })
}

fn arithmetic(op: Op, a: &Value, b: &Value) -> R<Value> {
    let symbol = match op {
        Op::Sub => "-",
        Op::Mul => "*",
        Op::Div => "/",
        _ => "%",
    };
    let (Value::Num(x), Value::Num(y)) = (a, b) else {
        let message = format!("cannot use '{symbol}' on {}", types(a, b));
        return match void_hint(a, b) {
            Some(hint) => error_hint(message, hint),
            None if matches!(a, Value::Str(_)) || matches!(b, Value::Str(_)) => error_hint(message, "convert text to a number with parse(\"number\", text)"),
            None => error(message),
        };
    };
    Ok(Value::Num(match op {
        Op::Sub => x - y,
        Op::Mul => x * y,
        Op::Div | Op::Mod if *y == 0.0 => return error_hint(if matches!(op, Op::Div) { "division by zero" } else { "modulo by zero" }, "check the divisor before dividing"),
        Op::Div => x / y,
        _ => libm::fmod(*x, *y),
    }))
}

fn compare(op: Op, a: &Value, b: &Value) -> R<bool> {
    let ordering = match (a, b) {
        (Value::Num(x), Value::Num(y)) => x.partial_cmp(y),
        (Value::Str(x), Value::Str(y)) => Some(x.cmp(y)),
        _ => {
            let message = format!("cannot compare {}", types(a, b).replace(" and ", " with "));
            return match void_hint(a, b) {
                Some(hint) => error_hint(message, hint),
                None => error(message),
            };
        }
    };
    use core::cmp::Ordering::*;
    Ok(match (op, ordering) {
        (_, None) => false,
        (Op::Lt, Some(o)) => o == Less,
        (Op::Le, Some(o)) => o != Greater,
        (Op::Gt, Some(o)) => o == Greater,
        (_, Some(o)) => o != Less,
    })
}

fn whole(n: f64) -> Option<i64> {
    if n.is_finite() && n == libm::trunc(n) && n.abs() < 9e15 { Some(n as i64) } else { None }
}

fn range_error(index: i64, len: usize, what: &str) -> Fault {
    let hint = if len == 0 { format!("the {what} is empty") } else { format!("valid indexes are 0 to {}", len - 1) };
    Fault::Error(ScriptError::new(format!("index {index} is out of range (len {len})")).hint(hint))
}

fn index_value(obj: &Value, index: &Value) -> R<Value> {
    match (obj, index) {
        (Value::Array(items), Value::Num(n)) => {
            let items = items.borrow();
            let Some(i) = whole(*n) else {
                return error(format!("index must be a whole number, got {}", format_num(*n)));
            };
            if i < 0 || i as usize >= items.len() {
                return Err(range_error(i, items.len(), "array"));
            }
            Ok(items[i as usize].clone())
        }
        (Value::Str(s), Value::Num(n)) => {
            let Some(i) = whole(*n) else {
                return error(format!("index must be a whole number, got {}", format_num(*n)));
            };
            let len = s.chars().count();
            if i < 0 || i as usize >= len {
                return Err(range_error(i, len, "string"));
            }
            Ok(Value::str(s.chars().nth(i as usize).unwrap_or(' ').encode_utf8(&mut [0; 4])))
        }
        (Value::Dict(items), key) => {
            let Some(key) = key.key() else {
                return error(format!("a dict key must be a string or number, got {}", key.type_name()));
            };
            let found = items.borrow().get(&key).cloned();
            match found {
                Some(value) => Ok(value),
                None => Err(missing_key(items, &key)),
            }
        }
        (Value::Void, _) => error_hint("cannot index void", "the value is void: it was never set, or a function returned nothing"),
        _ => error(format!("cannot index {} with {}", obj.type_name(), index.type_name())),
    }
}

fn missing_key(items: &crate::value::Dict, key: &str) -> Fault {
    let items = items.borrow();
    let names: Vec<&str> = items.keys().map(|k| &**k).collect();
    let mut hint = if names.is_empty() { "the dict is empty".to_string() } else { format!("keys: {}", names.iter().take(10).copied().collect::<Vec<_>>().join(", ")) };
    if let Some(similar) = suggest(key, names.iter().copied()) {
        hint = format!("did you mean \"{similar}\"? ({hint})");
    }
    hint.push_str("; test with has(dict, key)");
    Fault::Error(ScriptError::new(format!("dict has no key \"{key}\"")).hint(hint))
}

fn member(obj: &Value, key: &Value) -> R<Value> {
    let name = key.as_str().unwrap_or("?");
    match obj {
        Value::Dict(_) => index_value(obj, key),
        Value::Array(items) if name == "length" => Ok(Value::Num(items.borrow().len() as f64)),
        Value::Str(s) if name == "length" => Ok(Value::Num(s.chars().count() as f64)),
        Value::Void => error_hint(format!("cannot read '.{name}' of void"), "the value is void: it was never set, or a function returned nothing"),
        other => error(format!("cannot read '.{name}' of {}", other.type_name())),
    }
}

fn set_index(obj: &Value, index: &Value, value: Value) -> R {
    match (obj, index) {
        (Value::Array(items), Value::Num(n)) => {
            let mut items = items.borrow_mut();
            let Some(i) = whole(*n) else {
                return error(format!("index must be a whole number, got {}", format_num(*n)));
            };
            if i < 0 || i as usize >= items.len() {
                let len = items.len();
                return Err(Fault::Error(ScriptError::new(format!("index {i} is out of range (len {len})")).hint("to add an item use push(array, value)")));
            }
            items[i as usize] = value;
            Ok(())
        }
        (Value::Dict(items), key) => {
            let Some(key) = key.key() else {
                return error(format!("a dict key must be a string or number, got {}", key.type_name()));
            };
            items.borrow_mut().insert(key, value);
            Ok(())
        }
        (Value::Str(_), _) => error_hint("a string cannot be changed", "build a new string instead"),
        (Value::Void, _) => error_hint("cannot set an item of void", "the value is void: it was never set, or a function returned nothing"),
        _ => error(format!("cannot set an item of {}", obj.type_name())),
    }
}

// for (x in value) で回す対象を、配列にする
fn iterable(value: Value) -> R<Value> {
    match &value {
        Value::Array(_) => Ok(value),
        Value::Dict(items) => Ok(Value::array(items.borrow().keys().map(|k| Value::Str(k.clone())).collect())),
        Value::Str(s) => Ok(Value::array(s.chars().map(|c| Value::str(c.encode_utf8(&mut [0; 4]))).collect())),
        Value::Num(n) => match whole(*n) {
            Some(n) if n <= MAX_ITER => Ok(Value::array((0..n.max(0)).map(|i| Value::Num(i as f64)).collect())),
            _ => error(format!("cannot loop {} times", format_num(*n))),
        },
        Value::Void => error_hint("cannot loop over void", "the value is void: it was never set, or a function returned nothing"),
        other => error_hint(format!("cannot loop over {}", other.type_name()), "loop over an array, a dict (its keys), a string, or a number: for (i in 5)"),
    }
}
