//! 構文解析。間違いを見つけても止まらず、次の文から読み直して、まとめて返す

use crate::ast::*;
use crate::code::Pos;
use crate::diag::{Diagnostic, Status};
use crate::lexer::{Tok, Token};
use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

const MAX_ERRORS: usize = 8;

type P<T> = Result<T, Diagnostic>;

pub fn parse(tokens: Vec<Token>) -> (Vec<Stmt>, Vec<Diagnostic>) {
    let mut parser = Parser { toks: tokens, i: 0, ignore_nl: 0, errors: Vec::new() };
    let mut stmts = Vec::new();
    loop {
        parser.skip_separators();
        match parser.peek().tok {
            Tok::Eof => break,
            Tok::RBrace => {
                let t = parser.next();
                parser.report(Diagnostic::new(Status::SyntaxError, "unexpected '}'", t.line, t.col, 1).hint("there is no matching '{'"));
                continue;
            }
            _ => {}
        }
        let start = parser.i;
        match parser.statement() {
            Ok(stmt) => stmts.push(stmt),
            Err(error) => {
                parser.report(error);
                parser.synchronize(start);
            }
        }
    }
    (stmts, parser.errors)
}

struct Parser {
    toks: Vec<Token>,
    i: usize,
    /// 0 でないあいだ（() [] {} の中）は、改行を読み飛ばす
    ignore_nl: u32,
    errors: Vec<Diagnostic>,
}

// JS などの書き方で、ここでは使えないもの → 代わりの書き方
const FOREIGN: &[(&str, &str)] = &[
    ("throw", "use fail(message) to stop with an error"),
    ("switch", "use if / elif / else"),
    ("class", "classes are not supported; use dicts and fn"),
    ("import", "import is not supported yet"),
    ("export", "export is not supported; just define fn"),
    ("async", "async is not supported; scripts run in order"),
    ("await", "await is not supported; scripts run in order"),
    ("do", "do-while is not supported; use while"),
    ("new", "new is not supported; call a fn that returns a dict"),
    ("delete", "use remove(dict, key)"),
    ("typeof", "use type(value)"),
    ("finally", "finally is not supported"),
];

impl Parser {
    fn peek(&mut self) -> &Token {
        if self.ignore_nl > 0 {
            while self.toks[self.i].tok == Tok::Newline {
                self.i += 1;
            }
        }
        &self.toks[self.i]
    }

    fn next(&mut self) -> Token {
        let token = self.peek().clone();
        if token.tok != Tok::Eof {
            self.i += 1;
        }
        token
    }

    fn check(&mut self, tok: &Tok) -> bool {
        self.peek().tok == *tok
    }

    fn eat(&mut self, tok: &Tok) -> bool {
        if self.check(tok) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn skip_newlines(&mut self) {
        while self.toks[self.i].tok == Tok::Newline {
            self.i += 1;
        }
    }

    fn skip_separators(&mut self) {
        while matches!(self.toks[self.i].tok, Tok::Newline | Tok::Semi) {
            self.i += 1;
        }
    }

    /// 次の行が && || + ? で始まるときは、式の続きとして読む
    fn skip_continuation(&mut self) {
        if self.toks[self.i].tok != Tok::Newline {
            return;
        }
        let mut j = self.i;
        while self.toks[j].tok == Tok::Newline {
            j += 1;
        }
        if matches!(self.toks[j].tok, Tok::AndAnd | Tok::OrOr | Tok::Plus | Tok::Question | Tok::Dot) {
            self.i = j;
        }
    }

    fn report(&mut self, error: Diagnostic) {
        let repeated = self.errors.last().is_some_and(|last| error.line <= last.line);
        if !repeated && self.errors.len() < MAX_ERRORS {
            self.errors.push(error);
        }
    }

    // エラーのあと、次の文の頭まで進む
    fn synchronize(&mut self, start: usize) {
        self.ignore_nl = 0;
        loop {
            match self.toks[self.i].tok {
                Tok::Eof | Tok::RBrace => break,
                Tok::Newline | Tok::Semi => {
                    self.i += 1;
                    break;
                }
                _ => self.i += 1,
            }
        }
        if self.i == start && !matches!(self.toks[self.i].tok, Tok::Eof | Tok::RBrace) {
            self.i += 1;
        }
    }

    // 今のトークンを指す SyntaxError。行末のときは、前のトークンの直後を指す
    fn error_here(&mut self, message: String) -> Diagnostic {
        let token = self.peek().clone();
        if matches!(token.tok, Tok::Newline | Tok::Eof) {
            if let Some(prev) = self.toks[..self.i].iter().rev().find(|t| t.tok != Tok::Newline) {
                return Diagnostic::new(Status::SyntaxError, message, prev.line, prev.col + prev.len, 1);
            }
        }
        Diagnostic::new(Status::SyntaxError, message, token.line, token.col, token.len.max(1))
    }

    fn expect(&mut self, tok: Tok, what: &str) -> P<Token> {
        if self.check(&tok) {
            return Ok(self.next());
        }
        let found = self.peek().tok.describe();
        Err(self.error_here(format!("expected {what}, found {found}")))
    }

    fn ident(&mut self, what: &str) -> P<(String, Token)> {
        if let Tok::Ident(name) = self.peek().tok.clone() {
            let token = self.next();
            return Ok((name, token));
        }
        let found = self.peek().tok.describe();
        Err(self.error_here(format!("expected {what}, found {found}")))
    }

    // ---- 文 ----

    fn block(&mut self, after: &str) -> P<Vec<Stmt>> {
        if !self.check(&Tok::LBrace) {
            let found = self.peek().tok.describe();
            return Err(self.error_here(format!("expected '{{' {after}, found {found}")).hint("bodies need braces: if (x) { ... }"));
        }
        let open = self.next();
        let saved = self.ignore_nl;
        self.ignore_nl = 0;
        let mut stmts = Vec::new();
        loop {
            self.skip_separators();
            match self.toks[self.i].tok {
                Tok::RBrace => {
                    self.i += 1;
                    break;
                }
                Tok::Eof => {
                    self.ignore_nl = saved;
                    return Err(Diagnostic::new(Status::SyntaxError, "this '{' is never closed", open.line, open.col, 1).hint("add } to close it"));
                }
                _ => {}
            }
            let start = self.i;
            match self.statement() {
                Ok(stmt) => stmts.push(stmt),
                Err(error) => {
                    self.report(error);
                    self.synchronize(start);
                }
            }
        }
        self.ignore_nl = saved;
        Ok(stmts)
    }

    fn end_statement(&mut self) -> P<()> {
        match self.toks[self.i].tok {
            Tok::Newline | Tok::Semi => {
                self.i += 1;
                Ok(())
            }
            Tok::RBrace | Tok::Eof => Ok(()),
            _ => {
                let found = self.toks[self.i].tok.describe();
                let mut error = self.error_here(format!("expected end of line, found {found}"));
                if matches!(self.toks[self.i].tok, Tok::PlusPlus | Tok::MinusMinus) {
                    error = error.hint("write a - -b or a + b; ++ and -- only work as statements like i++");
                } else if matches!(self.toks[self.i].tok, Tok::Ident(_) | Tok::Num(_) | Tok::Str(_)) {
                    error = error.hint("two values in a row: a ',' or an operator is missing");
                }
                Err(error)
            }
        }
    }

    fn statement(&mut self) -> P<Stmt> {
        let token = self.peek().clone();
        let pos = Pos { line: token.line, col: token.col, len: token.len };
        let kind = match &token.tok {
            Tok::Var => {
                let kind = self.var_decl()?;
                self.end_statement()?;
                kind
            }
            Tok::Fn => self.fn_decl()?,
            Tok::If => self.if_stmt()?,
            Tok::While => {
                self.next();
                let cond = self.paren_condition("while")?;
                let body = self.block("after the condition")?;
                StmtKind::While(cond, body)
            }
            Tok::For => self.for_stmt()?,
            Tok::Try => self.try_stmt()?,
            Tok::LBrace => StmtKind::Block(self.block("")?),
            Tok::Break => {
                self.next();
                self.end_statement()?;
                StmtKind::Break
            }
            Tok::Continue => {
                self.next();
                self.end_statement()?;
                StmtKind::Continue
            }
            Tok::Return => {
                self.next();
                let value = if matches!(self.toks[self.i].tok, Tok::Newline | Tok::Semi | Tok::RBrace | Tok::Eof) {
                    None
                } else {
                    Some(self.expr()?)
                };
                self.end_statement()?;
                StmtKind::Return(value)
            }
            Tok::Elif | Tok::Else => {
                let what = token.tok.describe();
                return Err(self.error_here(format!("unexpected {what}")).hint("elif/else must follow the closing } of an if"));
            }
            Tok::Ident(name) => {
                if let Some((_, hint)) = FOREIGN.iter().find(|(word, _)| word == name) {
                    if !matches!(self.toks[self.i + 1].tok, Tok::Assign | Tok::LParen | Tok::Dot | Tok::LBracket) {
                        return Err(Diagnostic::new(Status::SyntaxError, format!("'{name}' is not supported"), token.line, token.col, token.len).hint(*hint));
                    }
                }
                let kind = self.simple()?;
                self.end_statement()?;
                kind
            }
            _ => {
                let kind = self.simple()?;
                self.end_statement()?;
                kind
            }
        };
        Ok(Stmt { kind, pos })
    }

    fn paren_condition(&mut self, word: &str) -> P<Expr> {
        if !self.check(&Tok::LParen) {
            let found = self.peek().tok.describe();
            return Err(self.error_here(format!("expected '(' after {word}, found {found}")).hint(format!("{word} needs parentheses: {word} (x) {{ ... }}")));
        }
        self.next();
        self.ignore_nl += 1;
        let cond = self.expr()?;
        self.expect(Tok::RParen, "')' after the condition")?;
        self.ignore_nl -= 1;
        Ok(cond)
    }

    fn var_decl(&mut self) -> P<StmtKind> {
        self.next();
        let (name, _) = self.ident("a variable name after var")?;
        let init = if self.eat(&Tok::Assign) {
            self.skip_newlines();
            Some(self.expr()?)
        } else {
            None
        };
        Ok(StmtKind::Var(name, init))
    }

    fn fn_decl(&mut self) -> P<StmtKind> {
        self.next();
        let (name, _) = self.ident("a function name after fn")?;
        self.expect(Tok::LParen, "'(' after the function name")?;
        self.ignore_nl += 1;
        let mut params = Vec::new();
        while !self.check(&Tok::RParen) {
            let (param, _) = self.ident("a parameter name")?;
            params.push(param);
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::RParen, "')' after the parameters")?;
        self.ignore_nl -= 1;
        let body = self.block("before the function body")?;
        Ok(StmtKind::Fn(FnDecl { name, params, body }))
    }

    fn if_stmt(&mut self) -> P<StmtKind> {
        self.next();
        let mut arms = Vec::new();
        let cond = self.paren_condition("if")?;
        arms.push((cond, self.block("after the condition")?));
        let mut otherwise = None;
        loop {
            let mut j = self.i;
            while self.toks[j].tok == Tok::Newline {
                j += 1;
            }
            match self.toks[j].tok {
                Tok::Elif => {
                    self.i = j + 1;
                    let cond = self.paren_condition("elif")?;
                    arms.push((cond, self.block("after the condition")?));
                }
                Tok::Else => {
                    self.i = j + 1;
                    if self.check(&Tok::If) {
                        self.next();
                        let cond = self.paren_condition("if")?;
                        arms.push((cond, self.block("after the condition")?));
                    } else {
                        otherwise = Some(self.block("after else")?);
                        break;
                    }
                }
                _ => break,
            }
        }
        Ok(StmtKind::If(arms, otherwise))
    }

    fn for_stmt(&mut self) -> P<StmtKind> {
        self.next();
        self.expect(Tok::LParen, "'(' after for")?;
        self.ignore_nl += 1;
        let has_var = self.check(&Tok::Var);
        let at = if has_var { self.i + 1 } else { self.i };
        if let (Tok::Ident(name), Tok::In) = (self.toks[at].tok.clone(), self.toks[at + 1].tok.clone()) {
            self.i = at + 2;
            let iter = self.expr()?;
            self.expect(Tok::RParen, "')' after the loop header")?;
            self.ignore_nl -= 1;
            let body = self.block("after the loop header")?;
            return Ok(StmtKind::ForIn(name, iter, body));
        }
        let init = if self.check(&Tok::Semi) { None } else { Some(Box::new(self.for_part(true)?)) };
        self.expect(Tok::Semi, "';' after the loop initializer")?;
        let cond = if self.check(&Tok::Semi) { None } else { Some(self.expr()?) };
        self.expect(Tok::Semi, "';' after the loop condition")?;
        let step = if self.check(&Tok::RParen) { None } else { Some(Box::new(self.for_part(false)?)) };
        self.expect(Tok::RParen, "')' after the loop header")?;
        self.ignore_nl -= 1;
        let body = self.block("after the loop header")?;
        Ok(StmtKind::For(init, cond, step, body))
    }

    fn for_part(&mut self, allow_var: bool) -> P<Stmt> {
        let token = self.peek().clone();
        let pos = Pos { line: token.line, col: token.col, len: token.len };
        let kind = if allow_var && token.tok == Tok::Var { self.var_decl()? } else { self.simple()? };
        Ok(Stmt { kind, pos })
    }

    fn try_stmt(&mut self) -> P<StmtKind> {
        self.next();
        let body = self.block("after try")?;
        let mut j = self.i;
        while self.toks[j].tok == Tok::Newline {
            j += 1;
        }
        if self.toks[j].tok != Tok::Catch {
            return Err(self.error_here("try needs a catch".to_string()).hint("try { ... } catch (e) { ... }"));
        }
        self.i = j + 1;
        let mut name = None;
        if self.eat(&Tok::LParen) {
            name = Some(self.ident("a variable name")?.0);
            self.expect(Tok::RParen, "')' after the catch variable")?;
        }
        let handler = self.block("after catch")?;
        Ok(StmtKind::Try(body, name, handler))
    }

    // 代入・++・--・式の文（; や改行は読まない）
    fn simple(&mut self) -> P<StmtKind> {
        let expr = self.expr()?;
        let op = match self.peek().tok {
            Tok::Assign => Some(None),
            Tok::PlusEq => Some(Some(BinOp::Add)),
            Tok::MinusEq => Some(Some(BinOp::Sub)),
            Tok::StarEq => Some(Some(BinOp::Mul)),
            Tok::SlashEq => Some(Some(BinOp::Div)),
            Tok::PercentEq => Some(Some(BinOp::Mod)),
            Tok::PlusPlus | Tok::MinusMinus => {
                let step = if self.next().tok == Tok::PlusPlus { BinOp::Add } else { BinOp::Sub };
                Self::check_target(&expr)?;
                let one = Expr { kind: ExprKind::Num(1.0), pos: expr.pos };
                return Ok(StmtKind::Assign(expr, Some(step), one));
            }
            _ => None,
        };
        let Some(op) = op else {
            return if matches!(expr.kind, ExprKind::Call(..) | ExprKind::MethodCall(..)) {
                Ok(StmtKind::Expr(expr))
            } else {
                Err(Diagnostic::new(Status::SyntaxError, "this expression does nothing", expr.pos.line, expr.pos.col, expr.pos.len.max(1))
                    .hint("to call a function write f(); to store a value write name = value"))
            };
        };
        Self::check_target(&expr)?;
        self.next();
        self.skip_newlines();
        let value = self.expr()?;
        Ok(StmtKind::Assign(expr, op, value))
    }

    fn check_target(expr: &Expr) -> P<()> {
        match expr.kind {
            ExprKind::Var(_) | ExprKind::Index(..) | ExprKind::Member(..) => Ok(()),
            _ => Err(Diagnostic::new(Status::SyntaxError, "cannot assign to this", expr.pos.line, expr.pos.col, expr.pos.len.max(1))
                .hint("the left side must be a variable, a[i] or a.name")),
        }
    }

    // ---- 式 ----

    fn expr(&mut self) -> P<Expr> {
        self.ternary()
    }

    fn ternary(&mut self) -> P<Expr> {
        let cond = self.binary(1)?;
        self.skip_continuation();
        if self.check(&Tok::Question) {
            let q = self.next();
            self.skip_newlines();
            let yes = self.ternary()?;
            self.skip_continuation();
            self.expect(Tok::Colon, "':' in the ?: expression")?;
            self.skip_newlines();
            let no = self.ternary()?;
            let pos = Pos { line: q.line, col: q.col, len: 1 };
            return Ok(Expr { kind: ExprKind::Ternary(Box::new(cond), Box::new(yes), Box::new(no)), pos });
        }
        Ok(cond)
    }

    fn binary(&mut self, min: u8) -> P<Expr> {
        let mut lhs = self.unary()?;
        loop {
            self.skip_continuation();
            let tok = self.peek().tok.clone();
            let Some((prec, op)) = binary_op(&tok) else {
                break;
            };
            if prec < min {
                break;
            }
            let token = self.next();
            self.skip_newlines();
            let rhs = self.binary(prec + 1)?;
            let pos = Pos { line: token.line, col: token.col, len: token.len };
            let (l, r) = (Box::new(lhs), Box::new(rhs));
            let kind = match op {
                Op2::And => ExprKind::And(l, r),
                Op2::Or => ExprKind::Or(l, r),
                Op2::Bin(op) => ExprKind::Binary(op, l, r),
            };
            lhs = Expr { kind, pos };
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> P<Expr> {
        let token = self.peek().clone();
        let pos = Pos { line: token.line, col: token.col, len: token.len };
        match token.tok {
            Tok::Bang => {
                self.next();
                let inner = self.unary()?;
                Ok(Expr { kind: ExprKind::Unary(UnOp::Not, Box::new(inner)), pos })
            }
            Tok::Minus => {
                self.next();
                let inner = self.unary()?;
                Ok(Expr { kind: ExprKind::Unary(UnOp::Neg, Box::new(inner)), pos })
            }
            Tok::Plus => {
                self.next();
                self.unary()
            }
            _ => self.postfix(),
        }
    }

    fn postfix(&mut self) -> P<Expr> {
        let mut expr = self.primary()?;
        loop {
            self.skip_continuation_dot();
            let token = self.peek().clone();
            match token.tok {
                Tok::LParen => {
                    self.next();
                    let args = self.arguments()?;
                    expr = match expr.kind {
                        ExprKind::Member(obj, name) => {
                            Expr { kind: ExprKind::MethodCall(obj, name, args), pos: expr.pos }
                        }
                        _ => {
                            let pos = if matches!(expr.kind, ExprKind::Var(_)) {
                                expr.pos
                            } else {
                                Pos { line: token.line, col: token.col, len: 1 }
                            };
                            Expr { kind: ExprKind::Call(Box::new(expr), args), pos }
                        }
                    };
                }
                Tok::LBracket => {
                    self.next();
                    self.ignore_nl += 1;
                    let index = self.expr()?;
                    self.expect(Tok::RBracket, "']'")?;
                    self.ignore_nl -= 1;
                    let pos = Pos { line: token.line, col: token.col, len: 1 };
                    expr = Expr { kind: ExprKind::Index(Box::new(expr), Box::new(index)), pos };
                }
                Tok::Dot => {
                    self.next();
                    let (name, name_token) = self.ident("a name after '.'")?;
                    let pos = Pos { line: name_token.line, col: name_token.col, len: name_token.len };
                    expr = Expr { kind: ExprKind::Member(Box::new(expr), Rc::from(name.as_str())), pos };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    // 行頭の . は、前の行の続き
    fn skip_continuation_dot(&mut self) {
        if self.toks[self.i].tok == Tok::Newline {
            let mut j = self.i;
            while self.toks[j].tok == Tok::Newline {
                j += 1;
            }
            if self.toks[j].tok == Tok::Dot {
                self.i = j;
            }
        }
    }

    fn arguments(&mut self) -> P<Vec<Expr>> {
        self.ignore_nl += 1;
        let mut args = Vec::new();
        while !self.check(&Tok::RParen) {
            args.push(self.expr()?);
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::RParen, "')' after the arguments")?;
        self.ignore_nl -= 1;
        Ok(args)
    }

    fn primary(&mut self) -> P<Expr> {
        let token = self.peek().clone();
        let pos = Pos { line: token.line, col: token.col, len: token.len };
        let kind = match token.tok {
            Tok::Num(n) => ExprKind::Num(n),
            Tok::Str(s) => ExprKind::Str(Rc::from(s.as_str())),
            Tok::True => ExprKind::Bool(true),
            Tok::False => ExprKind::Bool(false),
            Tok::Void => ExprKind::Void,
            Tok::Monkey => ExprKind::Monkey,
            Tok::Ident(name) => ExprKind::Var(name),
            Tok::LParen => {
                self.next();
                self.ignore_nl += 1;
                let inner = self.expr()?;
                self.expect(Tok::RParen, "')'")?;
                self.ignore_nl -= 1;
                return Ok(inner);
            }
            Tok::LBracket => {
                self.next();
                self.ignore_nl += 1;
                let mut items = Vec::new();
                while !self.check(&Tok::RBracket) {
                    items.push(self.expr()?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                self.expect(Tok::RBracket, "']' or ','")?;
                self.ignore_nl -= 1;
                return Ok(Expr { kind: ExprKind::Array(items), pos });
            }
            Tok::LBrace => return self.dict(pos),
            other => {
                let found = other.describe();
                let mut error = self.error_here(format!("expected a value, found {found}"));
                if matches!(other, Tok::RParen | Tok::RBracket | Tok::Comma) {
                    error = error.hint("a value is missing before this");
                }
                return Err(error);
            }
        };
        self.next();
        Ok(Expr { kind, pos })
    }

    fn dict(&mut self, pos: Pos) -> P<Expr> {
        self.next();
        self.ignore_nl += 1;
        let mut items = Vec::new();
        while !self.check(&Tok::RBrace) {
            let token = self.next();
            let key: Rc<str> = match &token.tok {
                Tok::Ident(name) => Rc::from(name.as_str()),
                Tok::Str(s) => Rc::from(s.as_str()),
                Tok::Num(n) => Rc::from(crate::value::format_num(*n).as_str()),
                other => {
                    let found = other.describe();
                    return Err(Diagnostic::new(Status::SyntaxError, format!("expected a key, found {found}"), token.line, token.col, token.len.max(1))
                        .hint("dict keys are names or strings: {x: 1, \"y\": 2}"));
                }
            };
            let value = if self.eat(&Tok::Colon) {
                self.expr()?
            } else if let Tok::Ident(name) = &token.tok {
                Expr { kind: ExprKind::Var(name.clone()), pos: Pos { line: token.line, col: token.col, len: token.len } }
            } else {
                let found = self.peek().tok.describe();
                return Err(self.error_here(format!("expected ':' after the key, found {found}")));
            };
            items.push((key, value));
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::RBrace, "'}' or ','")?;
        self.ignore_nl -= 1;
        Ok(Expr { kind: ExprKind::Dict(items), pos })
    }
}

enum Op2 {
    And,
    Or,
    Bin(BinOp),
}

fn binary_op(tok: &Tok) -> Option<(u8, Op2)> {
    Some(match tok {
        Tok::OrOr => (1, Op2::Or),
        Tok::AndAnd => (2, Op2::And),
        Tok::EqEq => (3, Op2::Bin(BinOp::Eq)),
        Tok::NotEq => (3, Op2::Bin(BinOp::Ne)),
        Tok::Lt => (4, Op2::Bin(BinOp::Lt)),
        Tok::Le => (4, Op2::Bin(BinOp::Le)),
        Tok::Gt => (4, Op2::Bin(BinOp::Gt)),
        Tok::Ge => (4, Op2::Bin(BinOp::Ge)),
        Tok::Plus => (5, Op2::Bin(BinOp::Add)),
        Tok::Minus => (5, Op2::Bin(BinOp::Sub)),
        Tok::Star => (6, Op2::Bin(BinOp::Mul)),
        Tok::Slash => (6, Op2::Bin(BinOp::Div)),
        Tok::Percent => (6, Op2::Bin(BinOp::Mod)),
        _ => return None,
    })
}
