//! Execution form of a [`Module`]: the bytecode lowered 1:1 into `X` ops
//! (constant operands inlined, call targets resolved), plus a second stream
//! in which an instruction may be replaced by a *superinstruction* that
//! performs it together with the next one or two instructions of the trace.
//!
//! Fusion never changes observable behavior:
//!
//! * Positions are preserved. A superinstruction at `i` covers the trace
//!   `i, i+1, ...`; position `i+1` still holds its own op, so jumps into
//!   the middle of a fused window work unchanged and runtime error locations
//!   still refer to the original instruction.
//! * Instruction accounting is preserved. A superinstruction of weight `w`
//!   adds `w` to the instruction count, and it only runs when all `w`
//!   instructions fit in the remaining budget; otherwise the VM executes the
//!   plain op at `i`, so the budget trips at exactly the same instruction.
//! * Superinstructions only implement the all-numbers (or valid list index)
//!   fast path. Whenever a precondition fails (a string operand, division by
//!   zero, an out-of-range index, ...) the VM runs the plain op instead, which
//!   produces the same result or error as before.

use super::bytecode::{Builtin, Cmp, Module, Op};

/// Arithmetic operator inside a superinstruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arith {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
}

impl Arith {
    /// The number fast path of the operator, or `None` when the plain
    /// instruction must handle it (division or modulo by zero).
    #[inline(always)]
    pub fn apply(self, a: f64, b: f64) -> Option<f64> {
        match self {
            Arith::Add => Some(a + b),
            Arith::Sub => Some(a - b),
            Arith::Mul => Some(a * b),
            Arith::Div => (b != 0.0).then(|| a / b),
            Arith::Mod => (b != 0.0).then(|| super::vm::fast_mod(a, b)),
        }
    }

    fn of_binary(op: Op) -> Option<Arith> {
        Some(match op {
            Op::Add => Arith::Add,
            Op::Sub => Arith::Sub,
            Op::Mul => Arith::Mul,
            Op::Div => Arith::Div,
            Op::Mod => Arith::Mod,
            _ => return None,
        })
    }

    /// `top op nums[k]` instructions.
    fn of_num(op: Op) -> Option<(Arith, u16)> {
        let (a, k) = match op {
            Op::AddNum(k) => (Arith::Add, k),
            Op::MulNum(k) => (Arith::Mul, k),
            Op::DivNum(k) => (Arith::Div, k),
            Op::ModNum(k) => (Arith::Mod, k),
            _ => return None,
        };
        u16::try_from(k).ok().map(|k| (a, k))
    }
}

/// One executable instruction. `nums` indices are kept as `u16` where an
/// inline `f64` would not fit in 16 bytes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum X {
    // ---- plain ops (1:1 with `Op`) ----
    Num(f64),
    Const(u32),
    Nil,
    True,
    False,
    Pop,
    GetLocal(u32),
    GetLocal2(u16, u16),
    SetLocal(u32),
    GetGlobal(u32),
    SetGlobal(u32),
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
    AddNum(f64),
    MulNum(f64),
    DivNum(f64),
    ModNum(f64),
    LocalAddNum(u16, f64),
    IncLocal(u16, f64),
    Jump(u32),
    JumpIfFalse(u32),
    AndJump(u32),
    OrJump(u32),
    CmpJump(Cmp, u32),
    /// `(cmp, slot, target, constant)`
    LocalNumJump(Cmp, u16, u32, f64),
    /// `(cmp, target, constant)`
    CmpNumJump(Cmp, u32, f64),
    LocalsJump(Cmp, u16, u16, u32),
    /// `(entry, arity, nlocals)`
    Call(u32, u16, u16),
    CallBuiltin(Builtin, u16),
    CallHost(u16, u16),
    Return,
    ReturnNil,
    MakeList(u32),
    Index,
    SetIndex,
    Yield,

    // ---- superinstructions; [w] is the instruction weight ----
    /// [3] `IncLocal(s,k); Jump(top); LocalsJump(c,s,b,exit)`: loop back-edge.
    ForLocals {
        c: Cmp,
        s: u16,
        b: u16,
        k: u16,
        body: u32,
        exit: u32,
    },
    /// [3] `IncLocal(s,k); Jump(top); LocalNumJump(c,s,lim,exit)`.
    ForNum {
        c: Cmp,
        s: u16,
        k: u16,
        lim: u16,
        body: u32,
        exit: u32,
    },
    /// [2] `IncLocal(s,k); Jump(t)`.
    IncJump {
        s: u16,
        k: u16,
        t: u32,
    },
    /// [2] `Jump(top); LocalsJump(c,a,b,exit)`: while-loop back-edge.
    JumpLocals {
        c: Cmp,
        a: u16,
        b: u16,
        body: u32,
        exit: u32,
    },
    /// [2] `Jump(top); LocalNumJump(c,s,k,exit)`.
    JumpLocalNum {
        c: Cmp,
        s: u16,
        k: u16,
        body: u32,
        exit: u32,
    },
    /// [3] `GetLocal2(a,b); op; SetLocal(d)`.
    LocalsArithSet {
        op: Arith,
        a: u16,
        b: u16,
        d: u16,
    },
    /// [2] `GetLocal2(a,b); op`.
    LocalsArith {
        op: Arith,
        a: u16,
        b: u16,
    },
    /// [2] `op; SetLocal(d)`.
    ArithSet {
        op: Arith,
        d: u16,
    },
    /// [w] `GetLocal(s); opNum(k); SetLocal(d)` (w=3) or
    /// `LocalAddNum(s,k); SetLocal(d)` (w=2).
    LocalNumArithSet {
        op: Arith,
        w: u8,
        s: u16,
        k: u16,
        d: u16,
    },
    /// [2] `GetLocal(s); opNum(k)`.
    LocalNumArith {
        op: Arith,
        s: u16,
        k: u16,
    },
    /// [2] `op1Num(k1); op2Num(k2)`.
    NumArith2 {
        op1: Arith,
        op2: Arith,
        k1: u16,
        k2: u16,
    },
    /// [w] `GetLocal(s); opNum(k); CmpNumJump(c,k2,t)` (w=3) or
    /// `LocalAddNum(s,k); CmpNumJump(c,k2,t)` (w=2).
    LocalNumArithCmpJump {
        op: Arith,
        c: Cmp,
        w: u8,
        s: u16,
        k: u16,
        k2: u16,
        t: u32,
    },
    /// [2] `GetLocal(s); Return`.
    ReturnLocal(u16),
    /// [2] `op; Return`.
    ArithReturn(Arith),
    /// [2] `GetLocal2(l,i); Index`.
    LocalsIndex {
        l: u16,
        i: u16,
    },
    /// [3] `GetLocal2(a,l); GetLocal(i); Index`.
    LocalLocalsIndex {
        a: u16,
        l: u16,
        i: u16,
    },
    /// [2] `GetLocal(i); Index`.
    IndexLocal(u16),
    /// [3] `GetLocal2(l,i); GetLocal(v); SetIndex`.
    LocalsSetIndex {
        l: u16,
        i: u16,
        v: u16,
    },
    /// [2] `CallBuiltin(b,argc); Pop`.
    BuiltinPop(Builtin, u16),
    /// [2] `CallHost(h,argc); Pop`.
    HostPop(u16, u16),
    /// [2] `GetLocal(s); CallBuiltin(b,1)`.
    LocalBuiltin1(Builtin, u16),
    /// [2] `LocalAddNum(s,k); Call(f)`: call with `local + constant` as the
    /// last argument (e.g. `fib(n - 1)`).
    CallLocalAddNum {
        s: u16,
        k: u16,
        entry: u32,
        arity: u16,
        nlocals: u16,
    },
    /// [2] `GetLocal(s); Call(f)`.
    CallLocal {
        s: u16,
        entry: u32,
        arity: u16,
        nlocals: u16,
    },
}

/// The two instruction streams of a module.
#[derive(Debug, Clone, Default)]
pub struct Exec {
    /// 1:1 lowering of `Module::code`.
    pub plain: Vec<X>,
    /// `plain` with superinstructions substituted where a pattern starts.
    pub fused: Vec<X>,
}

fn small(v: u32) -> Option<u16> {
    u16::try_from(v).ok()
}

/// Lower `m.code` into its executable streams.
pub fn lower(m: &Module) -> Exec {
    let num = |k: u32| m.nums[k as usize];
    let plain: Vec<X> = m
        .code
        .iter()
        .map(|&op| match op {
            Op::Num(n) => X::Num(n),
            Op::Const(k) => X::Const(k),
            Op::Nil => X::Nil,
            Op::True => X::True,
            Op::False => X::False,
            Op::Pop => X::Pop,
            Op::GetLocal(s) => X::GetLocal(s),
            Op::GetLocal2(a, b) => X::GetLocal2(a, b),
            Op::SetLocal(s) => X::SetLocal(s),
            Op::GetGlobal(g) => X::GetGlobal(g),
            Op::SetGlobal(g) => X::SetGlobal(g),
            Op::Add => X::Add,
            Op::Sub => X::Sub,
            Op::Mul => X::Mul,
            Op::Div => X::Div,
            Op::Mod => X::Mod,
            Op::Neg => X::Neg,
            Op::Not => X::Not,
            Op::Eq => X::Eq,
            Op::Ne => X::Ne,
            Op::Lt => X::Lt,
            Op::Le => X::Le,
            Op::Gt => X::Gt,
            Op::Ge => X::Ge,
            Op::AddNum(k) => X::AddNum(num(k)),
            Op::MulNum(k) => X::MulNum(num(k)),
            Op::DivNum(k) => X::DivNum(num(k)),
            Op::ModNum(k) => X::ModNum(num(k)),
            Op::LocalAddNum(s, k) => X::LocalAddNum(s, num(k as u32)),
            Op::IncLocal(s, k) => X::IncLocal(s, num(k as u32)),
            Op::Jump(t) => X::Jump(t),
            Op::JumpIfFalse(t) => X::JumpIfFalse(t),
            Op::AndJump(t) => X::AndJump(t),
            Op::OrJump(t) => X::OrJump(t),
            Op::CmpJump(c, t) => X::CmpJump(c, t),
            Op::LocalNumJump(c, s, k, t) => X::LocalNumJump(c, s, t, num(k as u32)),
            Op::CmpNumJump(c, k, t) => X::CmpNumJump(c, t, num(k as u32)),
            Op::LocalsJump(c, a, b, t) => X::LocalsJump(c, a, b, t),
            Op::Call(f) => {
                let f = &m.funcs[f as usize];
                X::Call(f.entry, f.arity, f.nlocals)
            }
            Op::CallBuiltin(b, n) => X::CallBuiltin(b, n),
            Op::CallHost(h, n) => X::CallHost(h, n),
            Op::Return => X::Return,
            Op::ReturnNil => X::ReturnNil,
            Op::MakeList(n) => X::MakeList(n),
            Op::Index => X::Index,
            Op::SetIndex => X::SetIndex,
            Op::Yield => X::Yield,
        })
        .collect();
    let code = &m.code;
    let at = |i: usize| code.get(i).copied();
    let call = |f: u32| {
        let f = &m.funcs[f as usize];
        (f.entry, f.arity, f.nlocals)
    };
    let fused = (0..code.len())
        .map(|i| fuse(code[i], at(i + 1), at(i + 2), &at, &call).unwrap_or(plain[i]))
        .collect();
    Exec { plain, fused }
}

/// The superinstruction starting with `op` (followed by `n1`, `n2`), if any.
fn fuse(
    op: Op,
    n1: Option<Op>,
    n2: Option<Op>,
    at: &dyn Fn(usize) -> Option<Op>,
    call: &dyn Fn(u32) -> (u32, u16, u16),
) -> Option<X> {
    let set = |o: Option<Op>| match o {
        Some(Op::SetLocal(d)) => small(d),
        _ => None,
    };
    let arith = |o: Option<Op>| o.and_then(Arith::of_binary);
    let numop = |o: Option<Op>| o.and_then(Arith::of_num);
    match op {
        Op::IncLocal(s, k) => {
            let Some(Op::Jump(top)) = n1 else {
                return None;
            };
            let body = top + 1;
            Some(match at(top as usize) {
                Some(Op::LocalsJump(c, a, b, exit)) if a == s => X::ForLocals {
                    c,
                    s,
                    b,
                    k,
                    body,
                    exit,
                },
                Some(Op::LocalNumJump(c, a, lim, exit)) if a == s => X::ForNum {
                    c,
                    s,
                    k,
                    lim,
                    body,
                    exit,
                },
                _ => X::IncJump { s, k, t: top },
            })
        }
        Op::Jump(top) => {
            let body = top + 1;
            match at(top as usize) {
                Some(Op::LocalsJump(c, a, b, exit)) => Some(X::JumpLocals {
                    c,
                    a,
                    b,
                    body,
                    exit,
                }),
                Some(Op::LocalNumJump(c, s, k, exit)) => Some(X::JumpLocalNum {
                    c,
                    s,
                    k,
                    body,
                    exit,
                }),
                _ => None,
            }
        }
        Op::GetLocal2(a, b) => {
            if let Some(op) = arith(n1) {
                return Some(match set(n2) {
                    Some(d) => X::LocalsArithSet { op, a, b, d },
                    None => X::LocalsArith { op, a, b },
                });
            }
            match (n1, n2) {
                (Some(Op::Index), _) => Some(X::LocalsIndex { l: a, i: b }),
                (Some(Op::GetLocal(i)), Some(Op::Index)) => Some(X::LocalLocalsIndex {
                    a,
                    l: b,
                    i: small(i)?,
                }),
                (Some(Op::GetLocal(v)), Some(Op::SetIndex)) => Some(X::LocalsSetIndex {
                    l: a,
                    i: b,
                    v: small(v)?,
                }),
                _ => None,
            }
        }
        Op::GetLocal(s) => {
            let s = small(s)?;
            if let Some((op, k)) = numop(n1) {
                if let Some(d) = set(n2) {
                    return Some(X::LocalNumArithSet { op, w: 3, s, k, d });
                }
                if let Some(Op::CmpNumJump(c, k2, t)) = n2 {
                    return Some(X::LocalNumArithCmpJump {
                        op,
                        c,
                        w: 3,
                        s,
                        k,
                        k2,
                        t,
                    });
                }
                return Some(X::LocalNumArith { op, s, k });
            }
            match n1 {
                Some(Op::Call(f)) => {
                    let (entry, arity, nlocals) = call(f);
                    Some(X::CallLocal {
                        s,
                        entry,
                        arity,
                        nlocals,
                    })
                }
                Some(Op::Return) => Some(X::ReturnLocal(s)),
                Some(Op::Index) => Some(X::IndexLocal(s)),
                Some(Op::CallBuiltin(b, 1)) => Some(X::LocalBuiltin1(b, s)),
                _ => None,
            }
        }
        Op::LocalAddNum(s, k) => match n1 {
            Some(Op::Call(f)) => {
                let (entry, arity, nlocals) = call(f);
                Some(X::CallLocalAddNum {
                    s,
                    k,
                    entry,
                    arity,
                    nlocals,
                })
            }
            Some(Op::SetLocal(d)) => Some(X::LocalNumArithSet {
                op: Arith::Add,
                w: 2,
                s,
                k,
                d: small(d)?,
            }),
            Some(Op::CmpNumJump(c, k2, t)) => Some(X::LocalNumArithCmpJump {
                op: Arith::Add,
                c,
                w: 2,
                s,
                k,
                k2,
                t,
            }),
            _ => None,
        },
        Op::AddNum(_) | Op::MulNum(_) | Op::DivNum(_) | Op::ModNum(_) => {
            let (op1, k1) = Arith::of_num(op)?;
            let (op2, k2) = numop(n1)?;
            Some(X::NumArith2 { op1, op2, k1, k2 })
        }
        Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Mod => {
            let op = Arith::of_binary(op)?;
            match n1 {
                Some(Op::SetLocal(d)) => Some(X::ArithSet { op, d: small(d)? }),
                Some(Op::Return) => Some(X::ArithReturn(op)),
                _ => None,
            }
        }
        Op::CallBuiltin(b, n) if n1 == Some(Op::Pop) => Some(X::BuiltinPop(b, n)),
        Op::CallHost(h, n) if n1 == Some(Op::Pop) => Some(X::HostPop(h, n)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_ops_stay_compact() {
        assert!(
            std::mem::size_of::<X>() <= 16,
            "{}",
            std::mem::size_of::<X>()
        );
    }

    #[test]
    fn fuses_loop_back_edges_and_accumulators() {
        let prog = crate::lang::parser::parse(
            "fn f(n) { let s = 0; for i in 0..n { if i % 3 == 0 { s += i; } } return s; }",
        )
        .unwrap();
        let m = crate::lang::compiler::compile(&prog).unwrap();
        let e = lower(&m);
        assert_eq!(e.plain.len(), m.code.len());
        assert_eq!(e.fused.len(), m.code.len());
        assert!(e.fused.iter().any(|x| matches!(x, X::ForLocals { .. })));
        assert!(e
            .fused
            .iter()
            .any(|x| matches!(x, X::LocalNumArithCmpJump { w: 3, .. })));
        assert!(e
            .fused
            .iter()
            .any(|x| matches!(x, X::LocalsArithSet { .. })));
    }
}
