//! Lexer and recursive-descent / precedence-climbing parser for `scr`.

use super::ast::*;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Error)]
#[error("{line}:{col}: {msg}")]
pub struct ParseError {
    pub line: u32,
    pub col: u32,
    pub msg: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Num(f64),
    Str(String),
    Ident(String),
    Let,
    Fn,
    If,
    Else,
    While,
    For,
    In,
    Return,
    Break,
    Continue,
    Yield,
    True,
    False,
    Nil,
    And,
    Or,
    Not,
    Host,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Semi,
    Dot,
    DotDot,
    Assign,
    PlusAssign,
    MinusAssign,
    EqEq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Bang,
    Eof,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
}

/// Tokenize `src`. Supports `//` and `#` line comments.
pub fn lex(src: &str) -> Result<Vec<Token>, ParseError> {
    let b = src.as_bytes();
    let mut out = Vec::with_capacity(src.len() / 3);
    let (mut i, mut line, mut col) = (0usize, 1u32, 1u32);
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            line += 1;
            col = 1;
            i += 1;
            continue;
        }
        if c.is_ascii_whitespace() {
            i += 1;
            col += 1;
            continue;
        }
        if c == b'#' || (c == b'/' && b.get(i + 1) == Some(&b'/')) {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let (start, sl, sc) = (i, line, col);
        let err = |msg: String| ParseError {
            line: sl,
            col: sc,
            msg,
        };
        let tok = if c.is_ascii_digit() {
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            if i + 1 < b.len() && b[i] == b'.' && b[i + 1].is_ascii_digit() {
                i += 1;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            }
            let text = &src[start..i];
            Tok::Num(
                text.parse()
                    .map_err(|_| err(format!("bad number '{text}'")))?,
            )
        } else if c.is_ascii_alphabetic() || c == b'_' {
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            match &src[start..i] {
                "let" => Tok::Let,
                "fn" => Tok::Fn,
                "if" => Tok::If,
                "else" => Tok::Else,
                "while" => Tok::While,
                "for" => Tok::For,
                "in" => Tok::In,
                "return" => Tok::Return,
                "break" => Tok::Break,
                "continue" => Tok::Continue,
                "yield" => Tok::Yield,
                "true" => Tok::True,
                "false" => Tok::False,
                "nil" => Tok::Nil,
                "and" => Tok::And,
                "or" => Tok::Or,
                "not" => Tok::Not,
                "host" => Tok::Host,
                s => Tok::Ident(s.to_string()),
            }
        } else if c == b'"' {
            i += 1;
            let mut s = String::new();
            loop {
                let Some(&ch) = b.get(i) else {
                    return Err(err("unterminated string".into()));
                };
                match ch {
                    b'"' => {
                        i += 1;
                        break;
                    }
                    b'\n' => return Err(err("newline in string literal".into())),
                    b'\\' => {
                        let e = b.get(i + 1).copied().unwrap_or(0);
                        s.push(match e {
                            b'n' => '\n',
                            b't' => '\t',
                            b'"' => '"',
                            b'\\' => '\\',
                            _ => return Err(err(format!("bad escape '\\{}'", e as char))),
                        });
                        i += 2;
                    }
                    _ => {
                        let ch_len = utf8_len(ch);
                        s.push_str(&src[i..i + ch_len]);
                        i += ch_len;
                    }
                }
            }
            Tok::Str(s)
        } else {
            let two = if i + 1 < b.len() { b[i + 1] } else { 0 };
            let (t, n) = match (c, two) {
                (b'.', b'.') => (Tok::DotDot, 2),
                (b'=', b'=') => (Tok::EqEq, 2),
                (b'!', b'=') => (Tok::Ne, 2),
                (b'<', b'=') => (Tok::Le, 2),
                (b'>', b'=') => (Tok::Ge, 2),
                (b'+', b'=') => (Tok::PlusAssign, 2),
                (b'-', b'=') => (Tok::MinusAssign, 2),
                (b'&', b'&') => (Tok::And, 2),
                (b'|', b'|') => (Tok::Or, 2),
                (b'(', _) => (Tok::LParen, 1),
                (b')', _) => (Tok::RParen, 1),
                (b'{', _) => (Tok::LBrace, 1),
                (b'}', _) => (Tok::RBrace, 1),
                (b'[', _) => (Tok::LBracket, 1),
                (b']', _) => (Tok::RBracket, 1),
                (b',', _) => (Tok::Comma, 1),
                (b';', _) => (Tok::Semi, 1),
                (b'.', _) => (Tok::Dot, 1),
                (b'=', _) => (Tok::Assign, 1),
                (b'<', _) => (Tok::Lt, 1),
                (b'>', _) => (Tok::Gt, 1),
                (b'+', _) => (Tok::Plus, 1),
                (b'-', _) => (Tok::Minus, 1),
                (b'*', _) => (Tok::Star, 1),
                (b'/', _) => (Tok::Slash, 1),
                (b'%', _) => (Tok::Percent, 1),
                (b'!', _) => (Tok::Bang, 1),
                _ => {
                    let ch = src[i..].chars().next().unwrap_or('?');
                    return Err(err(format!("unexpected character '{ch}'")));
                }
            };
            i += n;
            t
        };
        col += src[start..i].chars().count() as u32;
        out.push(Token {
            tok,
            span: Span {
                start: start as u32,
                end: i as u32,
                line: sl,
                col: sc,
            },
        });
    }
    out.push(Token {
        tok: Tok::Eof,
        span: Span {
            start: b.len() as u32,
            end: b.len() as u32,
            line,
            col,
        },
    });
    Ok(out)
}

fn utf8_len(first: u8) -> usize {
    match first {
        0xF0..=0xFF => 4,
        0xE0..=0xEF => 3,
        0xC0..=0xDF => 2,
        _ => 1,
    }
}

/// Maximum nesting depth of expressions/blocks; protects the parser (and the
/// recursive passes that follow it) from stack exhaustion on hostile input.
const MAX_DEPTH: u32 = 200;

struct Parser {
    toks: Vec<Token>,
    pos: usize,
    depth: u32,
    in_fn: bool,
    loop_depth: u32,
}

/// Parse a complete program.
pub fn parse(src: &str) -> Result<Program, ParseError> {
    let toks = lex(src)?;
    let mut p = Parser {
        toks,
        pos: 0,
        depth: 0,
        in_fn: false,
        loop_depth: 0,
    };
    let mut stmts = Vec::new();
    while p.peek() != &Tok::Eof {
        stmts.push(p.stmt(true)?);
    }
    Ok(Program { stmts })
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].tok
    }
    fn span(&self) -> Span {
        self.toks[self.pos].span
    }
    fn prev_span(&self) -> Span {
        self.toks[self.pos.saturating_sub(1)].span
    }
    fn bump(&mut self) -> Token {
        let t = self.toks[self.pos].clone();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        t
    }
    fn err<T>(&self, msg: impl Into<String>) -> Result<T, ParseError> {
        let s = self.span();
        Err(ParseError {
            line: s.line,
            col: s.col,
            msg: msg.into(),
        })
    }
    fn eat(&mut self, t: &Tok) -> bool {
        if self.peek() == t {
            self.bump();
            true
        } else {
            false
        }
    }
    fn expect(&mut self, t: Tok, what: &str) -> Result<Span, ParseError> {
        if self.peek() == &t {
            Ok(self.bump().span)
        } else {
            self.err(format!("expected {what}, found {}", describe(self.peek())))
        }
    }
    fn ident(&mut self) -> Result<(String, Span), ParseError> {
        match self.peek().clone() {
            Tok::Ident(s) => Ok((s, self.bump().span)),
            t => self.err(format!("expected identifier, found {}", describe(&t))),
        }
    }
    fn enter(&mut self) -> Result<(), ParseError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.err("nesting too deep");
        }
        Ok(())
    }

    fn block(&mut self) -> Result<Vec<Stmt>, ParseError> {
        self.enter()?;
        self.expect(Tok::LBrace, "'{'")?;
        let mut v = Vec::new();
        while !matches!(self.peek(), Tok::RBrace | Tok::Eof) {
            v.push(self.stmt(false)?);
        }
        self.expect(Tok::RBrace, "'}'")?;
        self.depth -= 1;
        Ok(v)
    }

    fn semi(&mut self) -> Result<(), ParseError> {
        self.expect(Tok::Semi, "';'").map(|_| ())
    }

    fn stmt(&mut self, top: bool) -> Result<Stmt, ParseError> {
        let start = self.span();
        let kind = match self.peek().clone() {
            Tok::Let => {
                self.bump();
                let (name, name_span) = self.ident()?;
                self.expect(Tok::Assign, "'='")?;
                let init = self.expr()?;
                self.semi()?;
                StmtKind::Let {
                    name,
                    name_span,
                    init,
                }
            }
            Tok::Fn => {
                if !top || self.in_fn {
                    return self.err("functions may only be declared at top level");
                }
                self.bump();
                let (name, _) = self.ident()?;
                self.expect(Tok::LParen, "'('")?;
                let mut params = Vec::new();
                if !self.eat(&Tok::RParen) {
                    loop {
                        params.push(self.ident()?);
                        if self.eat(&Tok::RParen) {
                            break;
                        }
                        self.expect(Tok::Comma, "',' or ')'")?;
                    }
                }
                self.in_fn = true;
                let saved_loop = std::mem::replace(&mut self.loop_depth, 0);
                let body = self.block();
                self.in_fn = false;
                self.loop_depth = saved_loop;
                let body = body?;
                StmtKind::Fn(FnDecl {
                    name,
                    params,
                    body,
                    span: start.to(self.prev_span()),
                })
            }
            Tok::If => {
                self.bump();
                self.if_rest()?
            }
            Tok::While => {
                self.bump();
                let cond = self.expr()?;
                self.loop_depth += 1;
                let body = self.block();
                self.loop_depth -= 1;
                StmtKind::While { cond, body: body? }
            }
            Tok::For => {
                self.bump();
                let (var, var_span) = self.ident()?;
                self.expect(Tok::In, "'in'")?;
                let from = self.expr()?;
                self.expect(Tok::DotDot, "'..'")?;
                let to = self.expr()?;
                self.loop_depth += 1;
                let body = self.block();
                self.loop_depth -= 1;
                StmtKind::For {
                    var,
                    var_span,
                    from,
                    to,
                    body: body?,
                }
            }
            Tok::Return => {
                self.bump();
                let v = if self.peek() == &Tok::Semi {
                    None
                } else {
                    Some(self.expr()?)
                };
                self.semi()?;
                StmtKind::Return(v)
            }
            Tok::Break | Tok::Continue => {
                let t = self.bump().tok;
                if self.loop_depth == 0 {
                    return Err(ParseError {
                        line: start.line,
                        col: start.col,
                        msg: format!("{} outside of a loop", describe(&t)),
                    });
                }
                self.semi()?;
                if t == Tok::Break {
                    StmtKind::Break
                } else {
                    StmtKind::Continue
                }
            }
            Tok::Yield => {
                self.bump();
                self.semi()?;
                StmtKind::Yield
            }
            _ => {
                let e = self.expr()?;
                let op = self.peek().clone();
                if matches!(op, Tok::Assign | Tok::PlusAssign | Tok::MinusAssign) {
                    self.bump();
                    let rhs = self.expr()?;
                    let value = match op {
                        Tok::Assign => rhs,
                        _ => {
                            let bop = if op == Tok::PlusAssign {
                                BinOp::Add
                            } else {
                                BinOp::Sub
                            };
                            let span = e.span.to(rhs.span);
                            Expr {
                                kind: ExprKind::Binary(bop, Box::new(e.clone()), Box::new(rhs)),
                                span,
                            }
                        }
                    };
                    self.semi()?;
                    match e.kind {
                        ExprKind::Var(name) => StmtKind::Assign { name, value },
                        ExprKind::Index(target, index) => StmtKind::SetIndex {
                            target: *target,
                            index: *index,
                            value,
                        },
                        _ => {
                            return Err(ParseError {
                                line: e.span.line,
                                col: e.span.col,
                                msg: "invalid assignment target".into(),
                            })
                        }
                    }
                } else {
                    self.semi()?;
                    StmtKind::Expr(e)
                }
            }
        };
        Ok(Stmt {
            kind,
            span: start.to(self.prev_span()),
        })
    }

    fn if_rest(&mut self) -> Result<StmtKind, ParseError> {
        let cond = self.expr()?;
        let then = self.block()?;
        let els = if self.eat(&Tok::Else) {
            if self.peek() == &Tok::If {
                let s = self.span();
                self.bump();
                let k = self.if_rest()?;
                Some(vec![Stmt {
                    kind: k,
                    span: s.to(self.prev_span()),
                }])
            } else {
                Some(self.block()?)
            }
        } else {
            None
        };
        Ok(StmtKind::If { cond, then, els })
    }

    fn expr(&mut self) -> Result<Expr, ParseError> {
        self.enter()?;
        let e = self.binary(1);
        self.depth -= 1;
        e
    }

    fn binary(&mut self, min_prec: u8) -> Result<Expr, ParseError> {
        let mut lhs = self.unary()?;
        loop {
            let (prec, tok) = match self.peek() {
                Tok::Or => (1, Tok::Or),
                Tok::And => (2, Tok::And),
                t @ (Tok::EqEq | Tok::Ne) => (3, t.clone()),
                t @ (Tok::Lt | Tok::Le | Tok::Gt | Tok::Ge) => (4, t.clone()),
                t @ (Tok::Plus | Tok::Minus) => (5, t.clone()),
                t @ (Tok::Star | Tok::Slash | Tok::Percent) => (6, t.clone()),
                _ => break,
            };
            if prec < min_prec {
                break;
            }
            self.bump();
            let rhs = self.binary(prec + 1)?;
            let span = lhs.span.to(rhs.span);
            let (a, b) = (Box::new(lhs), Box::new(rhs));
            let kind = match tok {
                Tok::Or => ExprKind::Or(a, b),
                Tok::And => ExprKind::And(a, b),
                t => ExprKind::Binary(
                    match t {
                        Tok::EqEq => BinOp::Eq,
                        Tok::Ne => BinOp::Ne,
                        Tok::Lt => BinOp::Lt,
                        Tok::Le => BinOp::Le,
                        Tok::Gt => BinOp::Gt,
                        Tok::Ge => BinOp::Ge,
                        Tok::Plus => BinOp::Add,
                        Tok::Minus => BinOp::Sub,
                        Tok::Star => BinOp::Mul,
                        Tok::Slash => BinOp::Div,
                        _ => BinOp::Mod,
                    },
                    a,
                    b,
                ),
            };
            lhs = Expr { kind, span };
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> Result<Expr, ParseError> {
        let s = self.span();
        let op = match self.peek() {
            Tok::Minus => UnOp::Neg,
            Tok::Not | Tok::Bang => UnOp::Not,
            _ => return self.postfix(),
        };
        self.bump();
        self.enter()?;
        let e = self.unary()?;
        self.depth -= 1;
        if let (UnOp::Neg, ExprKind::Num(n)) = (op, &e.kind) {
            return Ok(Expr {
                kind: ExprKind::Num(-n),
                span: s.to(e.span),
            });
        }
        let span = s.to(e.span);
        Ok(Expr {
            kind: ExprKind::Unary(op, Box::new(e)),
            span,
        })
    }

    fn args(&mut self) -> Result<Vec<Expr>, ParseError> {
        self.expect(Tok::LParen, "'('")?;
        let mut v = Vec::new();
        if !self.eat(&Tok::RParen) {
            loop {
                v.push(self.expr()?);
                if self.eat(&Tok::RParen) {
                    break;
                }
                self.expect(Tok::Comma, "',' or ')'")?;
            }
        }
        Ok(v)
    }

    fn postfix(&mut self) -> Result<Expr, ParseError> {
        let mut e = self.primary()?;
        while self.peek() == &Tok::LBracket {
            self.bump();
            let idx = self.expr()?;
            self.expect(Tok::RBracket, "']'")?;
            let span = e.span.to(self.prev_span());
            e = Expr {
                kind: ExprKind::Index(Box::new(e), Box::new(idx)),
                span,
            };
        }
        Ok(e)
    }

    fn primary(&mut self) -> Result<Expr, ParseError> {
        let s = self.span();
        let kind = match self.peek().clone() {
            Tok::Num(n) => {
                self.bump();
                ExprKind::Num(n)
            }
            Tok::Str(st) => {
                self.bump();
                ExprKind::Str(st)
            }
            Tok::True => {
                self.bump();
                ExprKind::Bool(true)
            }
            Tok::False => {
                self.bump();
                ExprKind::Bool(false)
            }
            Tok::Nil => {
                self.bump();
                ExprKind::Nil
            }
            Tok::Ident(name) => {
                self.bump();
                if self.peek() == &Tok::LParen {
                    ExprKind::Call(name, self.args()?)
                } else {
                    ExprKind::Var(name)
                }
            }
            Tok::Host => {
                self.bump();
                self.expect(Tok::Dot, "'.' after 'host'")?;
                let (name, _) = self.ident()?;
                ExprKind::HostCall(name, self.args()?)
            }
            Tok::LParen => {
                self.bump();
                let e = self.expr()?;
                self.expect(Tok::RParen, "')'")?;
                return Ok(Expr {
                    kind: e.kind,
                    span: s.to(self.prev_span()),
                });
            }
            Tok::LBracket => {
                self.bump();
                let mut v = Vec::new();
                if !self.eat(&Tok::RBracket) {
                    loop {
                        v.push(self.expr()?);
                        if self.eat(&Tok::RBracket) {
                            break;
                        }
                        self.expect(Tok::Comma, "',' or ']'")?;
                    }
                }
                ExprKind::List(v)
            }
            t => return self.err(format!("expected expression, found {}", describe(&t))),
        };
        Ok(Expr {
            kind,
            span: s.to(self.prev_span()),
        })
    }
}

fn describe(t: &Tok) -> String {
    match t {
        Tok::Num(n) => format!("number {n}"),
        Tok::Str(_) => "string".into(),
        Tok::Ident(s) => format!("'{s}'"),
        Tok::Eof => "end of file".into(),
        other => format!("{other:?}").to_lowercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_precedence_and_statements() {
        let p = parse("let x = 1 + 2 * 3; fn f(a) { while a > 0 { a -= 1; } return a; }").unwrap();
        assert_eq!(p.stmts.len(), 2);
        let StmtKind::Let { init, .. } = &p.stmts[0].kind else {
            panic!()
        };
        assert!(matches!(init.kind, ExprKind::Binary(BinOp::Add, _, _)));
    }

    #[test]
    fn reports_position_of_errors() {
        let e = parse("let x = 1;\nlet = 2;").unwrap_err();
        assert_eq!((e.line, e.col), (2, 5));
        let e = parse("break;").unwrap_err();
        assert!(e.msg.contains("outside of a loop"));
    }

    #[test]
    fn rejects_deep_nesting() {
        let src = format!("let x = {}1{};", "(".repeat(500), ")".repeat(500));
        assert!(parse(&src).unwrap_err().msg.contains("too deep"));
    }
}
