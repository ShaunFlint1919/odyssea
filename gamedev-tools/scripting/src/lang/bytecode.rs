//! Bytecode, runtime values and the disassembler.

use std::cell::RefCell;
use std::fmt::{self, Write};
use std::rc::Rc;

/// Runtime value. 16 bytes: numbers are unboxed, strings and lists are
/// reference counted (lists have reference semantics like most game
/// scripting languages).
#[derive(Clone, Debug, Default)]
pub enum Value {
    #[default]
    Nil,
    Bool(bool),
    Num(f64),
    Str(Rc<String>),
    List(Rc<RefCell<Vec<Value>>>),
}

impl Value {
    #[inline(always)]
    pub fn truthy(&self) -> bool {
        !matches!(self, Value::Nil | Value::Bool(false))
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Nil => "nil",
            Value::Bool(_) => "bool",
            Value::Num(_) => "number",
            Value::Str(_) => "string",
            Value::List(_) => "list",
        }
    }

    pub fn list(v: Vec<Value>) -> Value {
        Value::List(Rc::new(RefCell::new(v)))
    }

    /// Structural equality for scalars, identity for lists.
    pub fn equals(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Nil, Value::Nil) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Num(a), Value::Num(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::List(a), Value::List(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// Convert to JSON (cycles and deep nesting are cut off).
    pub fn to_json(&self) -> serde_json::Value {
        self.to_json_depth(0)
    }

    fn to_json_depth(&self, d: u32) -> serde_json::Value {
        match self {
            Value::Nil => serde_json::Value::Null,
            Value::Bool(b) => (*b).into(),
            Value::Num(n) => serde_json::Number::from_f64(*n)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null),
            Value::Str(s) => s.to_string().into(),
            Value::List(l) if d < 16 => serde_json::Value::Array(
                l.borrow().iter().map(|v| v.to_json_depth(d + 1)).collect(),
            ),
            Value::List(_) => "[...]".into(),
        }
    }

    /// Append the display form to `f` (no intermediate allocation).
    pub(crate) fn fmt_depth<W: Write>(&self, f: &mut W, d: u32) {
        match self {
            Value::Nil => {
                let _ = f.write_str("nil");
            }
            Value::Bool(b) => {
                let _ = write!(f, "{b}");
            }
            Value::Num(n) => write_num(f, *n),
            Value::Str(s) => {
                let _ = f.write_str(s);
            }
            Value::List(l) => {
                if d > 8 {
                    let _ = f.write_str("[...]");
                    return;
                }
                let _ = f.write_char('[');
                for (i, v) in l.borrow().iter().enumerate() {
                    if i > 0 {
                        let _ = f.write_str(", ");
                    }
                    v.fmt_depth(f, d + 1);
                }
                let _ = f.write_char(']');
            }
        }
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Value) -> bool {
        self.equals(other)
    }
}

pub fn fmt_num(n: f64) -> String {
    let mut s = String::new();
    write_num(&mut s, n);
    s
}

/// Integral numbers print without a fraction, everything else as `f64`.
#[inline]
fn write_num<W: Write>(f: &mut W, n: f64) {
    let _ = if n.fract() == 0.0 && n.abs() < 1e15 {
        write!(f, "{}", n as i64)
    } else {
        write!(f, "{n}")
    };
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_depth(f, 0);
        Ok(())
    }
}

/// Comparison used by fused compare-and-branch instructions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

impl Cmp {
    #[inline(always)]
    pub fn num(self, a: f64, b: f64) -> bool {
        match self {
            Cmp::Lt => a < b,
            Cmp::Le => a <= b,
            Cmp::Gt => a > b,
            Cmp::Ge => a >= b,
            Cmp::Eq => a == b,
            Cmp::Ne => a != b,
        }
    }
}

/// One VM instruction. Kept at 16 bytes so the instruction stream stays dense.
/// Jump targets are absolute instruction indices.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Num(f64),
    Const(u32),
    Nil,
    True,
    False,
    Pop,
    GetLocal(u32),
    /// Superinstruction: push two locals.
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
    /// Superinstruction: `top = top + nums[k]`.
    AddNum(u32),
    /// Superinstructions with a constant right operand: `top = top op nums[k]`.
    MulNum(u32),
    DivNum(u32),
    ModNum(u32),
    /// Superinstruction: push `local[slot] + nums[k]` (e.g. `n - 1`).
    LocalAddNum(u16, u16),
    /// Superinstruction: `local[slot] += nums[k]`.
    IncLocal(u16, u16),
    Jump(u32),
    JumpIfFalse(u32),
    /// Short-circuit `and`: jump keeping top if falsy, else pop.
    AndJump(u32),
    /// Short-circuit `or`: jump keeping top if truthy, else pop.
    OrJump(u32),
    /// Pop b, a; jump to target unless `a cmp b`.
    CmpJump(Cmp, u32),
    /// Jump unless `local[slot] cmp nums[k]` (no stack traffic).
    LocalNumJump(Cmp, u16, u16, u32),
    /// Pop a; jump to target unless `a cmp nums[k]`.
    CmpNumJump(Cmp, u16, u32),
    /// Jump unless `local[a] cmp local[b]`.
    LocalsJump(Cmp, u16, u16, u32),
    Call(u32),
    CallBuiltin(Builtin, u16),
    CallHost(u16, u16),
    Return,
    ReturnNil,
    MakeList(u32),
    Index,
    SetIndex,
    Yield,
}

/// Built-in functions, resolved at compile time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builtin {
    Len,
    Push,
    Pop,
    Str,
    Floor,
    Ceil,
    Sqrt,
    Abs,
    Min,
    Max,
    Print,
}

impl Builtin {
    pub const ALL: [(&'static str, Builtin, u16); 11] = [
        ("len", Builtin::Len, 1),
        ("push", Builtin::Push, 2),
        ("pop", Builtin::Pop, 1),
        ("str", Builtin::Str, 1),
        ("floor", Builtin::Floor, 1),
        ("ceil", Builtin::Ceil, 1),
        ("sqrt", Builtin::Sqrt, 1),
        ("abs", Builtin::Abs, 1),
        ("min", Builtin::Min, 2),
        ("max", Builtin::Max, 2),
        ("print", Builtin::Print, 1),
    ];

    pub fn lookup(name: &str) -> Option<(Builtin, u16)> {
        Self::ALL
            .iter()
            .find(|(n, _, _)| *n == name)
            .map(|&(_, b, a)| (b, a))
    }
}

#[derive(Debug, Clone)]
pub struct FuncInfo {
    pub name: String,
    pub entry: u32,
    pub arity: u16,
    /// Total frame slots including parameters.
    pub nlocals: u16,
}

/// A compiled module: one flat instruction stream with function entry points.
#[derive(Debug, Clone, Default)]
pub struct Module {
    pub code: Vec<Op>,
    /// (line, col) for every instruction, for runtime diagnostics.
    pub lines: Vec<(u32, u32)>,
    pub nums: Vec<f64>,
    pub consts: Vec<Value>,
    pub funcs: Vec<FuncInfo>,
    pub globals: Vec<String>,
    pub hosts: Vec<String>,
    /// Index into `funcs` of the top-level main function.
    pub main: u32,
    /// Lowered and fused execution form of `code`, built on first run.
    pub(crate) exec: std::cell::OnceCell<super::exec::Exec>,
}

impl Module {
    /// The executable form of `code` (lowered once, then cached).
    pub(crate) fn exec(&self) -> &super::exec::Exec {
        self.exec.get_or_init(|| super::exec::lower(self))
    }

    /// Human-readable listing of the bytecode.
    pub fn disasm(&self) -> String {
        let mut out = String::new();
        let mut entries: Vec<(u32, &FuncInfo)> = self.funcs.iter().map(|f| (f.entry, f)).collect();
        entries.sort_by_key(|e| e.0);
        let mut ei = 0;
        for (pc, op) in self.code.iter().enumerate() {
            while ei < entries.len() && entries[ei].0 as usize == pc {
                let f = entries[ei].1;
                let _ = writeln!(
                    out,
                    "fn {} (arity {}, locals {}):",
                    f.name, f.arity, f.nlocals
                );
                ei += 1;
            }
            let (l, c) = self.lines[pc];
            let _ = writeln!(out, "  {pc:5}  {:<34} ; {l}:{c}", self.op_text(op));
        }
        out
    }

    fn op_text(&self, op: &Op) -> String {
        match *op {
            Op::Const(i) => format!("Const {:?}", self.consts[i as usize].to_string()),
            Op::GetGlobal(i) => format!("GetGlobal {}", self.globals[i as usize]),
            Op::SetGlobal(i) => format!("SetGlobal {}", self.globals[i as usize]),
            Op::AddNum(k) => format!("AddNum {}", fmt_num(self.nums[k as usize])),
            Op::IncLocal(s, k) => format!("IncLocal {s} {}", fmt_num(self.nums[k as usize])),
            Op::LocalNumJump(c, s, k, t) => format!(
                "LocalNumJump {c:?} {s} {} -> {t}",
                fmt_num(self.nums[k as usize])
            ),
            Op::Call(f) => format!("Call {}", self.funcs[f as usize].name),
            Op::CallHost(h, n) => format!("CallHost host.{} argc={n}", self.hosts[h as usize]),
            other => format!("{other:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn op_and_value_stay_compact() {
        assert!(std::mem::size_of::<Op>() <= 16);
        assert!(std::mem::size_of::<Value>() <= 16);
    }

    #[test]
    fn value_display_and_truthiness() {
        let l = Value::list(vec![Value::Num(1.0), Value::Str(Rc::new("a".into()))]);
        assert_eq!(l.to_string(), "[1, a]");
        assert!(Value::Num(0.0).truthy());
        assert!(!Value::Nil.truthy());
        assert_eq!(fmt_num(2.5), "2.5");
    }
}
