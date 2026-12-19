//! Abstract syntax tree for the `scr` gameplay scripting language.

/// Source span: byte range plus the 1-based line/column of its start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub start: u32,
    pub end: u32,
    pub line: u32,
    pub col: u32,
}

impl Span {
    pub fn to(self, other: Span) -> Span {
        Span {
            start: self.start,
            end: other.end.max(self.end),
            line: self.line,
            col: self.col,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

impl BinOp {
    pub fn is_comparison(self) -> bool {
        matches!(
            self,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Num(f64),
    Str(String),
    Bool(bool),
    Nil,
    Var(String),
    List(Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    /// Call of a script function or builtin.
    Call(String, Vec<Expr>),
    /// `host.name(args)`: a call into the embedding game.
    HostCall(String, Vec<Expr>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

impl Expr {
    /// Constant value of a literal expression, if trivially known.
    pub fn const_truthiness(&self) -> Option<bool> {
        match &self.kind {
            ExprKind::Bool(b) => Some(*b),
            ExprKind::Nil => Some(false),
            ExprKind::Num(_) | ExprKind::Str(_) => Some(true),
            ExprKind::Unary(UnOp::Not, e) => e.const_truthiness().map(|b| !b),
            _ => None,
        }
    }

    /// True if evaluating the expression cannot have side effects.
    pub fn is_pure(&self) -> bool {
        match &self.kind {
            ExprKind::Call(..) | ExprKind::HostCall(..) => false,
            ExprKind::List(xs) => xs.iter().all(Expr::is_pure),
            ExprKind::Index(a, b)
            | ExprKind::Binary(_, a, b)
            | ExprKind::And(a, b)
            | ExprKind::Or(a, b) => a.is_pure() && b.is_pure(),
            ExprKind::Unary(_, a) => a.is_pure(),
            _ => true,
        }
    }

    /// Visit this expression and all sub-expressions (pre-order).
    pub fn walk(&self, f: &mut dyn FnMut(&Expr)) {
        f(self);
        match &self.kind {
            ExprKind::List(xs) | ExprKind::Call(_, xs) | ExprKind::HostCall(_, xs) => {
                xs.iter().for_each(|x| x.walk(f))
            }
            ExprKind::Index(a, b)
            | ExprKind::Binary(_, a, b)
            | ExprKind::And(a, b)
            | ExprKind::Or(a, b) => {
                a.walk(f);
                b.walk(f);
            }
            ExprKind::Unary(_, a) => a.walk(f),
            _ => {}
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FnDecl {
    pub name: String,
    pub params: Vec<(String, Span)>,
    pub body: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StmtKind {
    Let {
        name: String,
        name_span: Span,
        init: Expr,
    },
    Assign {
        name: String,
        value: Expr,
    },
    SetIndex {
        target: Expr,
        index: Expr,
        value: Expr,
    },
    Expr(Expr),
    If {
        cond: Expr,
        then: Vec<Stmt>,
        els: Option<Vec<Stmt>>,
    },
    While {
        cond: Expr,
        body: Vec<Stmt>,
    },
    For {
        var: String,
        var_span: Span,
        from: Expr,
        to: Expr,
        body: Vec<Stmt>,
    },
    Return(Option<Expr>),
    Break,
    Continue,
    Yield,
    Fn(FnDecl),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

impl Stmt {
    /// True if control never falls through this statement.
    pub fn diverges(&self) -> bool {
        match &self.kind {
            StmtKind::Return(_) | StmtKind::Break | StmtKind::Continue => true,
            StmtKind::If {
                then,
                els: Some(els),
                ..
            } => block_diverges(then) && block_diverges(els),
            _ => false,
        }
    }

    /// Expressions directly owned by this statement (not nested blocks).
    pub fn exprs(&self) -> Vec<&Expr> {
        match &self.kind {
            StmtKind::Let { init, .. } => vec![init],
            StmtKind::Assign { value, .. } => vec![value],
            StmtKind::SetIndex {
                target,
                index,
                value,
            } => vec![target, index, value],
            StmtKind::Expr(e) => vec![e],
            StmtKind::If { cond, .. } | StmtKind::While { cond, .. } => vec![cond],
            StmtKind::For { from, to, .. } => vec![from, to],
            StmtKind::Return(Some(e)) => vec![e],
            _ => vec![],
        }
    }

    /// Nested blocks owned by this statement.
    pub fn blocks(&self) -> Vec<&[Stmt]> {
        match &self.kind {
            StmtKind::If { then, els, .. } => {
                let mut v: Vec<&[Stmt]> = vec![then];
                if let Some(e) = els {
                    v.push(e);
                }
                v
            }
            StmtKind::While { body, .. } | StmtKind::For { body, .. } => vec![body],
            StmtKind::Fn(f) => vec![&f.body],
            _ => vec![],
        }
    }
}

pub fn block_diverges(b: &[Stmt]) -> bool {
    b.iter().any(Stmt::diverges)
}

/// Visit every statement in a block tree (pre-order).
pub fn walk_stmts(stmts: &[Stmt], f: &mut dyn FnMut(&Stmt)) {
    for s in stmts {
        f(s);
        for b in s.blocks() {
            walk_stmts(b, f);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Program {
    pub stmts: Vec<Stmt>,
}

impl Program {
    pub fn functions(&self) -> impl Iterator<Item = &FnDecl> {
        self.stmts.iter().filter_map(|s| match &s.kind {
            StmtKind::Fn(f) => Some(f),
            _ => None,
        })
    }
}
