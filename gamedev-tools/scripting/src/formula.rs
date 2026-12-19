//! Safe designer-formula language: parse once into a flat RPN program,
//! evaluate many times with no allocation, and prove (via interval
//! arithmetic) or refute (via sweeps) the absence of division by zero,
//! NaN and overflow over declared variable ranges.

use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Error)]
#[error("col {col}: {msg}")]
pub struct FormulaError {
    /// 1-based column inside the formula text.
    pub col: u32,
    pub msg: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Func {
    Min,
    Max,
    Clamp,
    Floor,
    Ceil,
    Round,
    Abs,
    Sqrt,
    Pow,
    Lerp,
    Log,
    Exp,
}

const FUNCS: [(&str, Func, usize); 12] = [
    ("min", Func::Min, 2),
    ("max", Func::Max, 2),
    ("clamp", Func::Clamp, 3),
    ("floor", Func::Floor, 1),
    ("ceil", Func::Ceil, 1),
    ("round", Func::Round, 1),
    ("abs", Func::Abs, 1),
    ("sqrt", Func::Sqrt, 1),
    ("pow", Func::Pow, 2),
    ("lerp", Func::Lerp, 3),
    ("log", Func::Log, 1),
    ("exp", Func::Exp, 1),
];

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Num(f64),
    Var(u16),
    Neg(Box<Node>),
    Not(Box<Node>),
    Bin(char, Box<Node>, Box<Node>, u32),
    Cmp(&'static str, Box<Node>, Box<Node>),
    And(Box<Node>, Box<Node>),
    Or(Box<Node>, Box<Node>),
    Cond(Box<Node>, Box<Node>, Box<Node>),
    Call(Func, Vec<Node>, u32),
}

/// Flat instruction for the evaluator.
#[derive(Debug, Clone, Copy, PartialEq)]
enum FOp {
    Num(f64),
    Var(u16),
    Add,
    Sub,
    Mul,
    /// Division/modulo carry the source column for diagnostics.
    Div(u32),
    Mod(u32),
    Pow,
    Neg,
    Not,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    /// Jump if top is zero (pops).
    Jz(u32),
    /// Short-circuit helpers: keep top as 0/1 and jump.
    AndJ(u32),
    OrJ(u32),
    Jmp(u32),
    Call(Func, u32),
}

/// A compiled formula.
#[derive(Debug, Clone)]
pub struct Formula {
    pub source: String,
    pub vars: Vec<String>,
    root: Node,
    code: Vec<FOp>,
    max_stack: usize,
    /// Register form of `code` (absent only for formulas too large for the
    /// 256-register file, which then run on the RPN evaluator).
    reg: Option<RegProg>,
}

/// Evaluation fault with the column of the operator responsible.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Fault {
    DivByZero { col: u32 },
    NaN,
    Overflow,
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fault::DivByZero { col } => write!(f, "division by zero at col {col}"),
            Fault::NaN => f.write_str("result is NaN"),
            Fault::Overflow => f.write_str("result overflows"),
        }
    }
}

struct P<'a> {
    s: &'a [u8],
    i: usize,
    vars: Vec<String>,
    depth: u32,
}

impl Formula {
    pub fn parse(src: &str) -> Result<Formula, FormulaError> {
        let mut p = P {
            s: src.as_bytes(),
            i: 0,
            vars: Vec::new(),
            depth: 0,
        };
        let root = p.ternary()?;
        p.ws();
        if p.i < p.s.len() {
            return Err(p.err("unexpected trailing input"));
        }
        let mut code = Vec::new();
        emit(&root, &mut code);
        let max_stack = stack_need(&code);
        let reg = RegProg::compile(&code, p.vars.len());
        Ok(Formula {
            source: src.to_string(),
            vars: p.vars,
            root,
            code,
            max_stack,
            reg,
        })
    }

    /// Index of a variable in `vars`.
    pub fn var_index(&self, name: &str) -> Option<usize> {
        self.vars.iter().position(|v| v == name)
    }

    /// Evaluate with `vals[i]` bound to `vars[i]`. `stack` is reused scratch.
    #[inline]
    pub fn eval_with(&self, vals: &[f64], stack: &mut Vec<f64>) -> Result<f64, Fault> {
        let r = match &self.reg {
            Some(p) => p.eval(vals, stack)?,
            None => self.eval_rpn(vals, stack)?,
        };
        if r.is_nan() {
            Err(Fault::NaN)
        } else if r.is_infinite() {
            Err(Fault::Overflow)
        } else {
            Ok(r)
        }
    }

    /// Reference evaluator over the flat RPN program (raw result).
    fn eval_rpn(&self, vals: &[f64], stack: &mut Vec<f64>) -> Result<f64, Fault> {
        stack.clear();
        stack.reserve(self.max_stack);
        let code = &self.code[..];
        let mut pc = 0;
        while pc < code.len() {
            let op = code[pc];
            pc += 1;
            macro_rules! bin {
                ($f:expr) => {{
                    let b = stack.pop().unwrap_or(0.0);
                    let a = stack.last_mut().unwrap();
                    *a = $f(*a, b);
                }};
            }
            match op {
                FOp::Num(n) => stack.push(n),
                FOp::Var(v) => stack.push(vals.get(v as usize).copied().unwrap_or(0.0)),
                FOp::Add => bin!(|a, b| a + b),
                FOp::Sub => bin!(|a, b| a - b),
                FOp::Mul => bin!(|a, b| a * b),
                FOp::Div(col) | FOp::Mod(col) => {
                    let b = stack.pop().unwrap_or(0.0);
                    if b == 0.0 {
                        return Err(Fault::DivByZero { col });
                    }
                    let a = stack.last_mut().unwrap();
                    *a = if matches!(op, FOp::Div(_)) {
                        *a / b
                    } else {
                        crate::lang::vm::fast_mod(*a, b)
                    };
                }
                FOp::Pow => bin!(f64::powf),
                FOp::Neg => {
                    let a = stack.last_mut().unwrap();
                    *a = -*a;
                }
                FOp::Not => {
                    let a = stack.last_mut().unwrap();
                    *a = f64::from(*a == 0.0);
                }
                FOp::Lt => bin!(|a, b| f64::from(a < b)),
                FOp::Le => bin!(|a, b| f64::from(a <= b)),
                FOp::Gt => bin!(|a, b| f64::from(a > b)),
                FOp::Ge => bin!(|a, b| f64::from(a >= b)),
                FOp::Eq => bin!(|a: f64, b: f64| f64::from((a - b).abs() < 1e-9)),
                FOp::Ne => bin!(|a: f64, b: f64| f64::from((a - b).abs() >= 1e-9)),
                FOp::Jz(t) => {
                    if stack.pop().unwrap_or(0.0) == 0.0 {
                        pc = t as usize;
                    }
                }
                FOp::AndJ(t) | FOp::OrJ(t) => {
                    let a = stack.last_mut().unwrap();
                    let truth = *a != 0.0;
                    *a = f64::from(truth);
                    if truth == matches!(op, FOp::OrJ(_)) {
                        pc = t as usize;
                    } else {
                        stack.pop();
                    }
                }
                FOp::Jmp(t) => pc = t as usize,
                FOp::Call(f, argc) => {
                    let at = stack.len() - argc as usize;
                    let a = &stack[at..];
                    let r = match f {
                        Func::Min => a[0].min(a[1]),
                        Func::Max => a[0].max(a[1]),
                        Func::Clamp => a[0].max(a[1]).min(a[2]),
                        Func::Floor => a[0].floor(),
                        Func::Ceil => a[0].ceil(),
                        Func::Round => a[0].round(),
                        Func::Abs => a[0].abs(),
                        Func::Sqrt => a[0].sqrt(),
                        Func::Pow => a[0].powf(a[1]),
                        Func::Lerp => a[0] + (a[1] - a[0]) * a[2],
                        Func::Log => a[0].ln(),
                        Func::Exp => a[0].exp(),
                    };
                    stack.truncate(at);
                    stack.push(r);
                }
            }
        }
        Ok(stack.pop().unwrap_or(0.0))
    }

    pub fn eval(&self, vals: &[f64]) -> Result<f64, Fault> {
        self.eval_with(vals, &mut Vec::new())
    }

    /// Evaluate with named bindings (missing names are an error).
    pub fn eval_named(&self, lookup: impl Fn(&str) -> Option<f64>) -> Result<f64, String> {
        let vals = self
            .vars
            .iter()
            .map(|v| lookup(v).ok_or_else(|| format!("unbound variable '{v}'")))
            .collect::<Result<Vec<_>, _>>()?;
        self.eval(&vals).map_err(|f| f.to_string())
    }

    /// Sound interval bound of the result over the given per-variable
    /// ranges, plus every potential fault the bound cannot exclude.
    pub fn bounds(&self, ranges: &[(f64, f64)]) -> (Interval, Vec<String>) {
        let mut warn = Vec::new();
        let iv = interval(&self.root, ranges, &mut warn);
        (iv, warn)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Interval {
    pub lo: f64,
    pub hi: f64,
}

impl Interval {
    fn new(a: f64, b: f64) -> Self {
        Interval {
            lo: a.min(b),
            hi: a.max(b),
        }
    }
    fn of(vals: [f64; 4]) -> Self {
        let lo = vals.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        Interval { lo, hi }
    }
    fn union(self, o: Interval) -> Self {
        Interval {
            lo: self.lo.min(o.lo),
            hi: self.hi.max(o.hi),
        }
    }
    const BOOL: Interval = Interval { lo: 0.0, hi: 1.0 };
    const ALL: Interval = Interval {
        lo: f64::NEG_INFINITY,
        hi: f64::INFINITY,
    };
}

fn interval(n: &Node, r: &[(f64, f64)], warn: &mut Vec<String>) -> Interval {
    match n {
        Node::Num(x) => Interval::new(*x, *x),
        Node::Var(v) => r
            .get(*v as usize)
            .map(|&(a, b)| Interval::new(a, b))
            .unwrap_or(Interval::ALL),
        Node::Neg(a) => {
            let a = interval(a, r, warn);
            Interval::new(-a.hi, -a.lo)
        }
        Node::Not(_) | Node::Cmp(..) | Node::And(..) | Node::Or(..) => {
            if let Node::Not(a) | Node::Cmp(_, a, _) | Node::And(a, _) | Node::Or(a, _) = n {
                interval(a, r, warn);
            }
            if let Node::Cmp(_, _, b) | Node::And(_, b) | Node::Or(_, b) = n {
                interval(b, r, warn);
            }
            Interval::BOOL
        }
        Node::Cond(c, a, b) => {
            interval(c, r, warn);
            interval(a, r, warn).union(interval(b, r, warn))
        }
        Node::Bin(op, a, b, col) => {
            let (a, b) = (interval(a, r, warn), interval(b, r, warn));
            match op {
                '+' => Interval::new(a.lo + b.lo, a.hi + b.hi),
                '-' => Interval::new(a.lo - b.hi, a.hi - b.lo),
                '*' => Interval::of([a.lo * b.lo, a.lo * b.hi, a.hi * b.lo, a.hi * b.hi]),
                '/' | '%' => {
                    if b.lo <= 0.0 && b.hi >= 0.0 {
                        warn.push(format!(
                            "col {col}: divisor may be zero (divisor range [{}, {}])",
                            b.lo, b.hi
                        ));
                        Interval::ALL
                    } else if *op == '%' {
                        let m = b.lo.abs().max(b.hi.abs());
                        Interval::new(0.0, m)
                    } else {
                        Interval::of([a.lo / b.lo, a.lo / b.hi, a.hi / b.lo, a.hi / b.hi])
                    }
                }
                _ => pow_iv(a, b),
            }
        }
        Node::Call(f, args, col) => {
            let a: Vec<Interval> = args.iter().map(|x| interval(x, r, warn)).collect();
            match f {
                Func::Min => Interval::new(a[0].lo.min(a[1].lo), a[0].hi.min(a[1].hi)),
                Func::Max => Interval::new(a[0].lo.max(a[1].lo), a[0].hi.max(a[1].hi)),
                Func::Clamp => Interval::new(
                    a[0].lo.max(a[1].lo).min(a[2].hi),
                    a[0].hi.max(a[1].lo).min(a[2].hi),
                ),
                Func::Floor => Interval::new(a[0].lo.floor(), a[0].hi.floor()),
                Func::Ceil => Interval::new(a[0].lo.ceil(), a[0].hi.ceil()),
                Func::Round => Interval::new(a[0].lo.round(), a[0].hi.round()),
                Func::Abs => {
                    if a[0].lo >= 0.0 {
                        a[0]
                    } else if a[0].hi <= 0.0 {
                        Interval::new(-a[0].hi, -a[0].lo)
                    } else {
                        Interval::new(0.0, (-a[0].lo).max(a[0].hi))
                    }
                }
                Func::Sqrt => {
                    if a[0].lo < 0.0 {
                        warn.push(format!("col {col}: sqrt argument may be negative (NaN)"));
                    }
                    Interval::new(a[0].lo.max(0.0).sqrt(), a[0].hi.max(0.0).sqrt())
                }
                Func::Log => {
                    if a[0].lo <= 0.0 {
                        warn.push(format!("col {col}: log argument may be <= 0"));
                    }
                    Interval::new(a[0].lo.max(0.0).ln(), a[0].hi.max(0.0).ln())
                }
                Func::Exp => Interval::new(a[0].lo.exp(), a[0].hi.exp()),
                Func::Pow => pow_iv(a[0], a[1]),
                Func::Lerp => {
                    let span = Interval::new(a[1].lo - a[0].hi, a[1].hi - a[0].lo);
                    let t = Interval::of([
                        span.lo * a[2].lo,
                        span.lo * a[2].hi,
                        span.hi * a[2].lo,
                        span.hi * a[2].hi,
                    ]);
                    Interval::new(a[0].lo + t.lo, a[0].hi + t.hi)
                }
            }
        }
    }
}

fn pow_iv(a: Interval, b: Interval) -> Interval {
    if a.lo > 0.0 {
        let c = [
            a.lo.powf(b.lo),
            a.lo.powf(b.hi),
            a.hi.powf(b.lo),
            a.hi.powf(b.hi),
        ];
        Interval::of(c)
    } else {
        Interval::ALL
    }
}

/// Register-machine form of a formula: one instruction per operator, with
/// operands addressing a 256-entry register file laid out as
/// `[variables | constants | stack temporaries]`. Variable and constant
/// pushes of the RPN program become operand references, so evaluation does
/// no stack traffic and no bounds checks (`u8` indices into a `[f64; 256]`).
/// Operators run in the same order on the same values as the RPN program,
/// so results and faults are identical.
#[derive(Debug, Clone)]
struct RegProg {
    ops: Vec<R>,
    nvars: usize,
    consts: Vec<f64>,
    result: u8,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum R {
    Add(u8, u8, u8),
    Sub(u8, u8, u8),
    Mul(u8, u8, u8),
    Div(u8, u8, u8, u32),
    Mod(u8, u8, u8, u32),
    Pow(u8, u8, u8),
    Neg(u8, u8),
    Not(u8, u8),
    Lt(u8, u8, u8),
    Le(u8, u8, u8),
    Gt(u8, u8, u8),
    Ge(u8, u8, u8),
    Eq(u8, u8, u8),
    Ne(u8, u8, u8),
    Mov(u8, u8),
    /// Jump to the target if the register is zero.
    Jz(u8, u32),
    /// `d = (a != 0)`; jump if that equals `or` (short-circuit).
    Sc(u8, u8, bool, u32),
    Jmp(u32),
    Min(u8, u8, u8),
    Max(u8, u8, u8),
    Clamp(u8, u8, u8, u8),
    Lerp(u8, u8, u8, u8),
    F1(Func, u8, u8),
}

const NREGS: usize = 256;

/// `%` is rare in formulas: keeping it out of line keeps the evaluator's
/// dispatch loop small.
#[inline(never)]
fn formula_mod(a: f64, b: f64) -> f64 {
    crate::lang::vm::fast_mod(a, b)
}

impl RegProg {
    fn compile(code: &[FOp], nvars: usize) -> Option<RegProg> {
        let mut consts: Vec<f64> = Vec::new();
        for op in code {
            if let FOp::Num(x) = op {
                if !consts.iter().any(|c| c.to_bits() == x.to_bits()) {
                    consts.push(*x);
                }
            }
        }
        let tbase = nvars + consts.len();
        if tbase + stack_need(code) > NREGS {
            return None;
        }
        let home = |depth: usize| (tbase + depth) as u8;
        let cidx = |x: f64| {
            let i = consts
                .iter()
                .position(|c| c.to_bits() == x.to_bits())
                .unwrap_or(0);
            (nvars + i) as u8
        };
        // Stack depth at every jump target.
        let mut target_depth: Vec<Option<usize>> = vec![None; code.len() + 1];
        let mut label = vec![u32::MAX; code.len() + 1];
        let mut fixups: Vec<(usize, usize)> = Vec::new(); // (ops index, rpn target)
        let mut ops: Vec<R> = Vec::new();
        // Compile-time stack of operand locations.
        let mut st: Vec<u8> = Vec::new();
        let mut live = true; // fall-through reachable
        let flush = |st: &mut Vec<u8>, ops: &mut Vec<R>| {
            for (k, loc) in st.iter_mut().enumerate() {
                if *loc != home(k) {
                    ops.push(R::Mov(home(k), *loc));
                    *loc = home(k);
                }
            }
        };
        for p in 0..=code.len() {
            if let Some(d) = target_depth[p] {
                if live {
                    flush(&mut st, &mut ops);
                    if st.len() != d {
                        return None;
                    }
                } else {
                    st = (0..d).map(home).collect();
                }
                live = true;
                label[p] = ops.len() as u32;
            }
            let Some(&op) = code.get(p) else { break };
            if !live {
                return None; // unreachable code: not produced by `emit`
            }
            let mut jump_to = |t: u32, depth: usize, ops: &Vec<R>| -> Option<()> {
                let t = t as usize;
                match target_depth.get(t)? {
                    Some(d) if *d != depth => return None,
                    _ => target_depth[t] = Some(depth),
                }
                fixups.push((ops.len(), t));
                Some(())
            };
            macro_rules! bin {
                ($v:ident $(, $extra:expr)?) => {{
                    let b = st.pop()?;
                    let a = st.pop()?;
                    let d = home(st.len());
                    ops.push(R::$v(d, a, b $(, $extra)?));
                    st.push(d);
                }};
            }
            match op {
                FOp::Num(x) => st.push(cidx(x)),
                FOp::Var(v) => {
                    if v as usize >= nvars {
                        return None;
                    }
                    st.push(v as u8)
                }
                FOp::Add => bin!(Add),
                FOp::Sub => bin!(Sub),
                FOp::Mul => bin!(Mul),
                FOp::Div(col) => bin!(Div, col),
                FOp::Mod(col) => bin!(Mod, col),
                FOp::Pow => bin!(Pow),
                FOp::Lt => bin!(Lt),
                FOp::Le => bin!(Le),
                FOp::Gt => bin!(Gt),
                FOp::Ge => bin!(Ge),
                FOp::Eq => bin!(Eq),
                FOp::Ne => bin!(Ne),
                FOp::Neg | FOp::Not => {
                    let a = st.pop()?;
                    let d = home(st.len());
                    ops.push(if op == FOp::Neg {
                        R::Neg(d, a)
                    } else {
                        R::Not(d, a)
                    });
                    st.push(d);
                }
                FOp::Jz(t) => {
                    let c = st.pop()?;
                    flush(&mut st, &mut ops);
                    jump_to(t, st.len(), &ops)?;
                    ops.push(R::Jz(c, 0));
                }
                FOp::AndJ(t) | FOp::OrJ(t) => {
                    let a = st.pop()?;
                    flush(&mut st, &mut ops);
                    let d = home(st.len());
                    jump_to(t, st.len() + 1, &ops)?;
                    ops.push(R::Sc(d, a, matches!(op, FOp::OrJ(_)), 0));
                }
                FOp::Jmp(t) => {
                    flush(&mut st, &mut ops);
                    jump_to(t, st.len(), &ops)?;
                    ops.push(R::Jmp(0));
                    live = false;
                }
                FOp::Call(f, argc) => {
                    let argc = argc as usize;
                    if st.len() < argc {
                        return None;
                    }
                    let args = st.split_off(st.len() - argc);
                    let d = home(st.len());
                    let a = |i: usize| args.get(i).copied();
                    ops.push(match f {
                        Func::Min => R::Min(d, a(0)?, a(1)?),
                        Func::Max => R::Max(d, a(0)?, a(1)?),
                        Func::Pow => R::Pow(d, a(0)?, a(1)?),
                        Func::Clamp => R::Clamp(d, a(0)?, a(1)?, a(2)?),
                        Func::Lerp => R::Lerp(d, a(0)?, a(1)?, a(2)?),
                        _ => R::F1(f, d, a(0)?),
                    });
                    st.push(d);
                }
            }
        }
        let result = *st.last()?;
        if st.len() != 1 {
            return None;
        }
        for (at, t) in fixups {
            let l = label[t];
            if l == u32::MAX {
                return None;
            }
            match &mut ops[at] {
                R::Jz(_, x) | R::Sc(_, _, _, x) | R::Jmp(x) => *x = l,
                _ => return None,
            }
        }
        Some(RegProg {
            ops,
            nvars,
            consts,
            result,
        })
    }

    /// Raw result (before the NaN / overflow checks).
    #[inline]
    fn eval(&self, vals: &[f64], scratch: &mut Vec<f64>) -> Result<f64, Fault> {
        if scratch.len() < NREGS {
            scratch.resize(NREGS, 0.0);
        }
        let Ok(r) = <&mut [f64; NREGS]>::try_from(&mut scratch[..NREGS]) else {
            return Ok(0.0); // unreachable: the slice has exactly NREGS items
        };
        for (i, slot) in r[..self.nvars].iter_mut().enumerate() {
            *slot = vals.get(i).copied().unwrap_or(0.0);
        }
        r[self.nvars..self.nvars + self.consts.len()].copy_from_slice(&self.consts);
        let ops = &self.ops[..];
        let mut pc = 0;
        while let Some(&op) = ops.get(pc) {
            pc += 1;
            match op {
                R::Add(d, a, b) => r[d as usize] = r[a as usize] + r[b as usize],
                R::Sub(d, a, b) => r[d as usize] = r[a as usize] - r[b as usize],
                R::Mul(d, a, b) => r[d as usize] = r[a as usize] * r[b as usize],
                R::Div(d, a, b, col) => {
                    let y = r[b as usize];
                    if y == 0.0 {
                        return Err(Fault::DivByZero { col });
                    }
                    r[d as usize] = r[a as usize] / y;
                }
                R::Mod(d, a, b, col) => {
                    let y = r[b as usize];
                    if y == 0.0 {
                        return Err(Fault::DivByZero { col });
                    }
                    r[d as usize] = formula_mod(r[a as usize], y);
                }
                R::Pow(d, a, b) => r[d as usize] = r[a as usize].powf(r[b as usize]),
                R::Neg(d, a) => r[d as usize] = -r[a as usize],
                R::Not(d, a) => r[d as usize] = f64::from(r[a as usize] == 0.0),
                R::Lt(d, a, b) => r[d as usize] = f64::from(r[a as usize] < r[b as usize]),
                R::Le(d, a, b) => r[d as usize] = f64::from(r[a as usize] <= r[b as usize]),
                R::Gt(d, a, b) => r[d as usize] = f64::from(r[a as usize] > r[b as usize]),
                R::Ge(d, a, b) => r[d as usize] = f64::from(r[a as usize] >= r[b as usize]),
                R::Eq(d, a, b) => {
                    r[d as usize] = f64::from((r[a as usize] - r[b as usize]).abs() < 1e-9)
                }
                R::Ne(d, a, b) => {
                    r[d as usize] = f64::from((r[a as usize] - r[b as usize]).abs() >= 1e-9)
                }
                R::Mov(d, a) => r[d as usize] = r[a as usize],
                R::Jz(a, t) => {
                    if r[a as usize] == 0.0 {
                        pc = t as usize;
                    }
                }
                R::Sc(d, a, or, t) => {
                    let truth = r[a as usize] != 0.0;
                    r[d as usize] = f64::from(truth);
                    if truth == or {
                        pc = t as usize;
                    }
                }
                R::Jmp(t) => pc = t as usize,
                R::Min(d, a, b) => r[d as usize] = r[a as usize].min(r[b as usize]),
                R::Max(d, a, b) => r[d as usize] = r[a as usize].max(r[b as usize]),
                R::Clamp(d, a, b, c) => {
                    r[d as usize] = r[a as usize].max(r[b as usize]).min(r[c as usize])
                }
                R::Lerp(d, a, b, c) => {
                    let (x, y, t) = (r[a as usize], r[b as usize], r[c as usize]);
                    r[d as usize] = x + (y - x) * t;
                }
                R::F1(f, d, a) => {
                    let x = r[a as usize];
                    r[d as usize] = match f {
                        Func::Floor => x.floor(),
                        Func::Ceil => x.ceil(),
                        Func::Round => x.round(),
                        Func::Abs => x.abs(),
                        Func::Sqrt => x.sqrt(),
                        Func::Log => x.ln(),
                        Func::Exp => x.exp(),
                        // two- and three-argument functions have their own ops
                        Func::Min | Func::Max | Func::Clamp | Func::Pow | Func::Lerp => x,
                    };
                }
            }
        }
        Ok(r[self.result as usize])
    }
}

fn emit(n: &Node, out: &mut Vec<FOp>) {
    match n {
        Node::Num(x) => out.push(FOp::Num(*x)),
        Node::Var(v) => out.push(FOp::Var(*v)),
        Node::Neg(a) => {
            emit(a, out);
            out.push(FOp::Neg);
        }
        Node::Not(a) => {
            emit(a, out);
            out.push(FOp::Not);
        }
        Node::Bin(op, a, b, col) => {
            emit(a, out);
            emit(b, out);
            out.push(match op {
                '+' => FOp::Add,
                '-' => FOp::Sub,
                '*' => FOp::Mul,
                '/' => FOp::Div(*col),
                '%' => FOp::Mod(*col),
                _ => FOp::Pow,
            });
        }
        Node::Cmp(op, a, b) => {
            emit(a, out);
            emit(b, out);
            out.push(match *op {
                "<" => FOp::Lt,
                "<=" => FOp::Le,
                ">" => FOp::Gt,
                ">=" => FOp::Ge,
                "==" => FOp::Eq,
                _ => FOp::Ne,
            });
        }
        Node::And(a, b) | Node::Or(a, b) => {
            emit(a, out);
            let j = out.len();
            out.push(if matches!(n, Node::And(..)) {
                FOp::AndJ(0)
            } else {
                FOp::OrJ(0)
            });
            emit(b, out);
            out.push(FOp::Not);
            out.push(FOp::Not); // normalise to 0/1
            let t = out.len() as u32;
            match &mut out[j] {
                FOp::AndJ(x) | FOp::OrJ(x) => *x = t,
                _ => unreachable!(),
            }
        }
        Node::Cond(c, a, b) => {
            emit(c, out);
            let jz = out.len();
            out.push(FOp::Jz(0));
            emit(a, out);
            let jmp = out.len();
            out.push(FOp::Jmp(0));
            out[jz] = FOp::Jz(out.len() as u32);
            emit(b, out);
            out[jmp] = FOp::Jmp(out.len() as u32);
        }
        Node::Call(f, args, _) => {
            for a in args {
                emit(a, out);
            }
            out.push(FOp::Call(*f, args.len() as u32));
        }
    }
}

fn stack_need(code: &[FOp]) -> usize {
    // Linear upper bound: every push counts once.
    code.iter()
        .filter(|o| matches!(o, FOp::Num(_) | FOp::Var(_)))
        .count()
        .max(1)
}

impl P<'_> {
    fn err(&self, msg: &str) -> FormulaError {
        FormulaError {
            col: self.i as u32 + 1,
            msg: msg.to_string(),
        }
    }
    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn eat(&mut self, tok: &str) -> bool {
        self.ws();
        if self.s[self.i..].starts_with(tok.as_bytes()) {
            // don't split "<=" into "<" or treat "and" inside an identifier
            let next = self.s.get(self.i + tok.len()).copied().unwrap_or(b' ');
            if tok.bytes().all(|c| c.is_ascii_alphabetic())
                && (next.is_ascii_alphanumeric() || next == b'_')
            {
                return false;
            }
            if (tok == "<" || tok == ">" || tok == "=" || tok == "!") && next == b'=' {
                return false;
            }
            self.i += tok.len();
            true
        } else {
            false
        }
    }
    fn ternary(&mut self) -> Result<Node, FormulaError> {
        self.depth += 1;
        if self.depth > 100 {
            return Err(self.err("formula nested too deeply"));
        }
        let c = self.or()?;
        let r = if self.eat("?") {
            let a = self.ternary()?;
            if !self.eat(":") {
                return Err(self.err("expected ':' in conditional"));
            }
            let b = self.ternary()?;
            Node::Cond(Box::new(c), Box::new(a), Box::new(b))
        } else {
            c
        };
        self.depth -= 1;
        Ok(r)
    }
    fn or(&mut self) -> Result<Node, FormulaError> {
        let mut a = self.and()?;
        while self.eat("||") || self.eat("or") {
            a = Node::Or(Box::new(a), Box::new(self.and()?));
        }
        Ok(a)
    }
    fn and(&mut self) -> Result<Node, FormulaError> {
        let mut a = self.cmp()?;
        while self.eat("&&") || self.eat("and") {
            a = Node::And(Box::new(a), Box::new(self.cmp()?));
        }
        Ok(a)
    }
    fn cmp(&mut self) -> Result<Node, FormulaError> {
        let a = self.add()?;
        for op in ["<=", ">=", "==", "!=", "<", ">"] {
            if self.eat(op) {
                let b = self.add()?;
                return Ok(Node::Cmp(op, Box::new(a), Box::new(b)));
            }
        }
        Ok(a)
    }
    fn add(&mut self) -> Result<Node, FormulaError> {
        let mut a = self.mul()?;
        loop {
            self.ws();
            let col = self.i as u32 + 1;
            let op = if self.eat("+") {
                '+'
            } else if self.eat("-") {
                '-'
            } else {
                return Ok(a);
            };
            a = Node::Bin(op, Box::new(a), Box::new(self.mul()?), col);
        }
    }
    fn mul(&mut self) -> Result<Node, FormulaError> {
        let mut a = self.unary()?;
        loop {
            self.ws();
            let col = self.i as u32 + 1;
            let op = if self.eat("*") {
                '*'
            } else if self.eat("/") {
                '/'
            } else if self.eat("%") {
                '%'
            } else {
                return Ok(a);
            };
            a = Node::Bin(op, Box::new(a), Box::new(self.unary()?), col);
        }
    }
    fn unary(&mut self) -> Result<Node, FormulaError> {
        if self.eat("-") {
            return Ok(match self.unary()? {
                Node::Num(x) => Node::Num(-x),
                n => Node::Neg(Box::new(n)),
            });
        }
        if self.eat("!") || self.eat("not") {
            return Ok(Node::Not(Box::new(self.unary()?)));
        }
        self.power()
    }
    fn power(&mut self) -> Result<Node, FormulaError> {
        let base = self.atom()?;
        self.ws();
        let col = self.i as u32 + 1;
        if self.eat("^") {
            let exp = self.unary()?; // right associative
            return Ok(Node::Bin('^', Box::new(base), Box::new(exp), col));
        }
        Ok(base)
    }
    fn atom(&mut self) -> Result<Node, FormulaError> {
        self.ws();
        let start = self.i;
        let Some(&c) = self.s.get(self.i) else {
            return Err(self.err("unexpected end of formula"));
        };
        if c.is_ascii_digit() || c == b'.' {
            while self.i < self.s.len()
                && (self.s[self.i].is_ascii_digit() || self.s[self.i] == b'.')
            {
                self.i += 1;
            }
            if self.i < self.s.len() && (self.s[self.i] == b'e' || self.s[self.i] == b'E') {
                self.i += 1;
                if self.i < self.s.len() && (self.s[self.i] == b'-' || self.s[self.i] == b'+') {
                    self.i += 1;
                }
                while self.i < self.s.len() && self.s[self.i].is_ascii_digit() {
                    self.i += 1;
                }
            }
            let t = std::str::from_utf8(&self.s[start..self.i]).unwrap_or("");
            return t.parse().map(Node::Num).map_err(|_| FormulaError {
                col: start as u32 + 1,
                msg: format!("bad number '{t}'"),
            });
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            while self.i < self.s.len()
                && (self.s[self.i].is_ascii_alphanumeric() || matches!(self.s[self.i], b'_' | b'.'))
            {
                self.i += 1;
            }
            let name = std::str::from_utf8(&self.s[start..self.i])
                .unwrap_or("")
                .to_string();
            if self.eat("(") {
                let Some(&(_, f, arity)) = FUNCS.iter().find(|(n, _, _)| *n == name) else {
                    return Err(FormulaError {
                        col: start as u32 + 1,
                        msg: format!("unknown function '{name}'"),
                    });
                };
                let mut args = Vec::new();
                if !self.eat(")") {
                    loop {
                        args.push(self.ternary()?);
                        if self.eat(")") {
                            break;
                        }
                        if !self.eat(",") {
                            return Err(self.err("expected ',' or ')'"));
                        }
                    }
                }
                if args.len() != arity {
                    return Err(FormulaError {
                        col: start as u32 + 1,
                        msg: format!("{name}() takes {arity} argument(s), got {}", args.len()),
                    });
                }
                return Ok(Node::Call(f, args, start as u32 + 1));
            }
            match name.as_str() {
                "true" => return Ok(Node::Num(1.0)),
                "false" => return Ok(Node::Num(0.0)),
                "pi" => return Ok(Node::Num(std::f64::consts::PI)),
                _ => {}
            }
            let idx = match self.vars.iter().position(|v| *v == name) {
                Some(i) => i,
                None => {
                    self.vars.push(name);
                    self.vars.len() - 1
                }
            };
            return Ok(Node::Var(idx as u16));
        }
        if self.eat("(") {
            let e = self.ternary()?;
            if !self.eat(")") {
                return Err(self.err("expected ')'"));
            }
            return Ok(e);
        }
        Err(self.err(&format!("unexpected character '{}'", c as char)))
    }
}

/// Parse `name=lo..hi[:step]` or `name=value`.
pub fn parse_range(spec: &str) -> Result<(String, f64, f64, f64), String> {
    let (name, rest) = spec
        .split_once('=')
        .ok_or_else(|| format!("expected name=lo..hi[:step], got '{spec}'"))?;
    let num = |s: &str| {
        s.trim()
            .parse::<f64>()
            .map_err(|_| format!("bad number '{s}' in '{spec}'"))
    };
    let (range, step) = match rest.split_once(':') {
        Some((r, s)) => (r, Some(num(s)?)),
        None => (rest, None),
    };
    let (lo, hi) = match range.split_once("..") {
        Some((a, b)) => (num(a)?, num(b)?),
        None => {
            let v = num(range)?;
            (v, v)
        }
    };
    if hi < lo {
        return Err(format!("empty range in '{spec}'"));
    }
    let step = step.unwrap_or(if hi > lo { (hi - lo) / 10.0 } else { 1.0 });
    if step <= 0.0 {
        return Err(format!("step must be positive in '{spec}'"));
    }
    Ok((name.trim().to_string(), lo, hi, step))
}

/// Grid values for a range, always including both endpoints.
pub fn grid(lo: f64, hi: f64, step: f64, max_points: usize) -> Vec<f64> {
    let mut v = Vec::new();
    let mut x = lo;
    while x <= hi + step * 1e-9 && v.len() < max_points {
        v.push(x);
        x = lo + step * v.len() as f64;
    }
    if v.last().is_some_and(|&l| (l - hi).abs() > 1e-9) && v.len() < max_points + 1 {
        v.push(hi);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_form_matches_rpn_bit_for_bit() {
        let srcs = [
            "clamp(base * (1 + level * 0.1) - armor / (armor + 100) * 50, 1, 9999)",
            "a > 1 and b < 1 or not c",
            "(a ? b : c) + (b == 2 ? (c != 1 ? 3 : a % b) : -a)",
            "lerp(a, b, c) ^ 0.5 + pow(a, 2) - sqrt(b) * floor(c) / ceil(a + 0.5)",
            "min(a, max(b, c)) + round(a / 3) + abs(-b) + log(c + 2) + exp(a / 10)",
            "a and b ? (c or a) : not (a or b)",
            "1 + 2 * 3 - 4 / 2 + a % 0.75",
            "a / (b - 2) + c % (a - 1)",
            "x",
            "7",
        ];
        let mut stack = Vec::new();
        for src in srcs {
            let f = Formula::parse(src).unwrap();
            assert!(f.reg.is_some(), "{src}");
            for i in 0..400 {
                let v: Vec<f64> = (0..f.vars.len())
                    .map(|j| ((i * 7 + j * 13) % 11) as f64 * 0.5 - 1.0)
                    .collect();
                let fast = f.reg.as_ref().unwrap().eval(&v, &mut stack);
                let slow = f.eval_rpn(&v, &mut Vec::new());
                match (fast, slow) {
                    (Ok(x), Ok(y)) => assert_eq!(x.to_bits(), y.to_bits(), "{src} {v:?}"),
                    (x, y) => assert_eq!(x, y, "{src} {v:?}"),
                }
            }
        }
    }

    #[test]
    fn evaluates_designer_formulas() {
        let f = Formula::parse("base * (1 + level * 0.1)").unwrap();
        assert_eq!(f.vars, vec!["base", "level"]);
        assert!((f.eval(&[10.0, 5.0]).unwrap() - 15.0).abs() < 1e-9);
        let f = Formula::parse("clamp(x, 0, 1) + (x > 2 ? 10 : 20) + 2 ^ 3 ^ 2").unwrap();
        assert_eq!(f.eval(&[5.0]).unwrap(), 1.0 + 10.0 + 512.0);
        let f = Formula::parse("a > 1 and b < 1 or not c").unwrap();
        assert_eq!(f.eval(&[2.0, 0.0, 1.0]).unwrap(), 1.0);
        assert_eq!(f.eval(&[0.0, 0.0, 1.0]).unwrap(), 0.0);
    }

    #[test]
    fn detects_faults() {
        let f = Formula::parse("10 / (level - 3)").unwrap();
        assert_eq!(f.eval(&[3.0]), Err(Fault::DivByZero { col: 4 }));
        assert_eq!(
            Formula::parse("sqrt(x)").unwrap().eval(&[-1.0]),
            Err(Fault::NaN)
        );
        assert_eq!(
            Formula::parse("exp(x)").unwrap().eval(&[1e6]),
            Err(Fault::Overflow)
        );
    }

    #[test]
    fn interval_analysis_flags_possible_zero_divisors() {
        let f = Formula::parse("100 / (level - 10)").unwrap();
        let (_, w) = f.bounds(&[(1.0, 50.0)]);
        assert_eq!(w.len(), 1);
        let (iv, w) = f.bounds(&[(11.0, 50.0)]);
        assert!(w.is_empty());
        assert!(iv.lo > 2.0 && iv.hi <= 100.0);
    }

    #[test]
    fn parse_errors_have_columns() {
        let e = Formula::parse("1 + foo(2)").unwrap_err();
        assert_eq!(e.col, 5);
        assert!(Formula::parse("min(1)").is_err());
        assert!(Formula::parse("(1 + 2").is_err());
    }

    #[test]
    fn ranges_and_grids() {
        assert_eq!(
            parse_range("lvl=1..3:1").unwrap(),
            ("lvl".into(), 1.0, 3.0, 1.0)
        );
        assert_eq!(grid(0.0, 1.0, 0.4, 100), vec![0.0, 0.4, 0.8, 1.0]);
    }
}
