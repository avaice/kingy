//! 構文木

use crate::code::Pos;
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UnOp {
    Neg,
    Not,
}

pub struct Expr {
    pub kind: ExprKind,
    pub pos: Pos,
}

pub enum ExprKind {
    Num(f64),
    Str(Rc<str>),
    Bool(bool),
    Void,
    Monkey,
    Var(String),
    Array(Vec<Expr>),
    Dict(Vec<(Rc<str>, Expr)>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Member(Box<Expr>, Rc<str>),
    Call(Box<Expr>, Vec<Expr>),
    MethodCall(Box<Expr>, Rc<str>, Vec<Expr>),
}

pub struct Stmt {
    pub kind: StmtKind,
    pub pos: Pos,
}

pub struct FnDecl {
    pub name: String,
    pub params: Vec<String>,
    pub body: Vec<Stmt>,
}

pub enum StmtKind {
    Var(String, Option<Expr>),
    Fn(FnDecl),
    Expr(Expr),
    /// `target op= value`（op がなければ `=`）。`i++` は `i += 1`
    Assign(Expr, Option<BinOp>, Expr),
    If(Vec<(Expr, Vec<Stmt>)>, Option<Vec<Stmt>>),
    While(Expr, Vec<Stmt>),
    For(Option<Box<Stmt>>, Option<Expr>, Option<Box<Stmt>>, Vec<Stmt>),
    ForIn(String, Expr, Vec<Stmt>),
    Break,
    Continue,
    Return(Option<Expr>),
    Try(Vec<Stmt>, Option<String>, Vec<Stmt>),
    Block(Vec<Stmt>),
}
