//! バイトコードと、変換した結果

use crate::value::Value;
use alloc::rc::Rc;
use alloc::vec::Vec;

/// obj.name(args) で、辞書に name がなかったときに呼ぶ関数（obj を最初の引数にする）
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fallback {
    None,
    Global(u32),
    Native(u16),
}

#[derive(Clone, Copy, Debug)]
pub enum Op {
    Const(u32),
    Void,
    True,
    False,
    Monkey,
    GetLocal(u16),
    SetLocal(u16),
    GetGlobal(u32),
    SetGlobal(u32),
    Pop,
    Dup,
    Dup2,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Neg,
    Not,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Jump(u32),
    JumpIfFalse(u32),
    JumpIfFalseKeep(u32),
    JumpIfTrueKeep(u32),
    /// 呼ぶものが引数の下にある
    Call(u8),
    CallNative(u16, u8),
    CallMethod(u32, u8, Fallback),
    Return,
    MakeArray(u16),
    MakeDict(u16),
    Index,
    SetIndex,
    Member(u32),
    SetMember(u32),
    IterInit,
    Len,
    TryBegin(u32),
    TryEnd,
}

#[derive(Clone, Copy, Debug)]
pub struct Pos {
    pub line: u32,
    pub col: u32,
    pub len: u32,
}

impl Pos {
    pub const NONE: Pos = Pos { line: 0, col: 0, len: 0 };
}

/// 関数 1 つぶんのコード（トップレベルも 1 つの関数）
pub struct Proto {
    pub name: Rc<str>,
    pub arity: u8,
    pub line: u32,
    pub nlocals: u16,
    pub code: Vec<Op>,
    pub pos: Vec<Pos>,
    pub consts: Vec<Value>,
    pub local_names: Vec<Rc<str>>,
}

impl Proto {
    pub fn usage(&self) -> alloc::string::String {
        use alloc::string::ToString;
        let params: Vec<&str> = self.local_names.iter().take(self.arity as usize).map(|n| &**n).collect();
        alloc::format!("{}({})", self.name, params.join(", ")).to_string()
    }
}

/// 組み込み関数 1 つの仕様。`max` が 255 なら、引数はいくつでもよい
#[derive(Clone, Copy, Debug)]
pub struct NativeSpec {
    pub name: &'static str,
    pub min: u8,
    pub max: u8,
    pub usage: &'static str,
}

pub struct GlobalInfo {
    pub name: Rc<str>,
    /// 宣言している行
    pub line: u32,
}

pub struct Program {
    pub main: Rc<Proto>,
    pub globals: Vec<GlobalInfo>,
    /// 組み込み関数の表（中の組み込み → ホストの順）
    pub natives: Vec<NativeSpec>,
    /// 表のうち、中の組み込みの数
    pub core_count: usize,
}

impl Program {
    /// スクリプトのどこかで、この名前の組み込み関数を呼んでいるか
    pub fn uses(&self, native: &str) -> bool {
        let Some(index) = self.natives.iter().position(|n| n.name == native) else {
            return false;
        };
        fn scan(proto: &Proto, index: u16) -> bool {
            proto.code.iter().any(|op| match op {
                Op::CallNative(i, _) | Op::CallMethod(_, _, Fallback::Native(i)) => *i == index,
                _ => false,
            }) || proto.consts.iter().any(|c| match c {
                Value::Func(p) => scan(p, index),
                Value::Native(i) => *i == index,
                _ => false,
            })
        }
        scan(&self.main, index as u16)
    }
}
