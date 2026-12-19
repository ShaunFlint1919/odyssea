//! Sandboxed stack VM. Every run is bounded by an instruction budget, a
//! heap-allocation budget, a call-depth limit and a value-stack limit, so
//! untrusted mod scripts can neither hang nor exhaust the game's memory.

use super::bytecode::*;
use super::exec::X;
use std::rc::Rc;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Error)]
pub enum RuntimeErrorKind {
    #[error("instruction budget of {0} exhausted")]
    Budget(u64),
    #[error("memory budget of {0} bytes exhausted")]
    Memory(u64),
    #[error("call depth limit of {0} exceeded")]
    Depth(u32),
    #[error("{0}")]
    Type(String),
    #[error("division by zero")]
    DivZero,
    #[error("index {0} out of bounds (len {1})")]
    Bounds(f64, usize),
    #[error("host call host.{0} failed: {1}")]
    Host(String, String),
}

#[derive(Debug, Clone, PartialEq, Error)]
#[error("{line}:{col}: runtime error: {kind}")]
pub struct RuntimeError {
    pub line: u32,
    pub col: u32,
    pub kind: RuntimeErrorKind,
}

/// Interface to the embedding game. `name` is the host function name as
/// written in `host.name(...)`.
pub trait Host {
    fn call(&mut self, name: &str, args: &[Value]) -> Result<Value, String>;
}

/// A host that rejects every call (pure computation only).
pub struct NoHost;
impl Host for NoHost {
    fn call(&mut self, name: &str, _: &[Value]) -> Result<Value, String> {
        Err(format!("no host function '{name}'"))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_instructions: u64,
    pub max_memory: u64,
    pub max_depth: u32,
    pub max_stack: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_instructions: 10_000_000,
            max_memory: 16 << 20,
            max_depth: 256,
            max_stack: 1 << 16,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// The script ran to completion with this value.
    Done(Value),
    /// The script executed `yield`; call `resume` to continue.
    Yielded,
}

#[derive(Debug, Clone, Copy)]
struct Frame {
    ret_pc: u32,
    base: u32,
}

#[derive(Debug)]
pub struct Vm {
    pub limits: Limits,
    stack: Vec<Value>,
    frames: Vec<Frame>,
    globals: Vec<Value>,
    pc: usize,
    pub instructions: u64,
    pub heap_bytes: u64,
    pub output: Vec<String>,
    finished: bool,
}

const LIST_OVERHEAD: u64 = 48;
const SLOT: u64 = std::mem::size_of::<Value>() as u64;

impl Vm {
    /// Prepare to run `m` from its main function.
    pub fn new(m: &Module, limits: Limits) -> Vm {
        let main = &m.funcs[m.main as usize];
        Vm {
            limits,
            stack: vec![Value::Nil; main.nlocals as usize],
            frames: vec![Frame {
                ret_pc: u32::MAX,
                base: 0,
            }],
            globals: vec![Value::Nil; m.globals.len()],
            pc: main.entry as usize,
            instructions: 0,
            heap_bytes: 0,
            output: Vec::new(),
            finished: false,
        }
    }

    pub fn global(&self, m: &Module, name: &str) -> Option<&Value> {
        m.globals
            .iter()
            .position(|g| g == name)
            .map(|i| &self.globals[i])
    }

    /// Call script function `name` with `args` on a fresh frame stack,
    /// reusing globals. Used for event handlers and benchmarks.
    pub fn call_function(
        &mut self,
        m: &Module,
        name: &str,
        args: &[Value],
        host: &mut dyn Host,
    ) -> Result<Value, RuntimeError> {
        let Some(fi) = m.funcs.iter().position(|f| f.name == name) else {
            return Err(self.err_at(
                m,
                0,
                RuntimeErrorKind::Type(format!("no function '{name}'")),
            ));
        };
        let f = &m.funcs[fi];
        if f.arity as usize != args.len() {
            return Err(self.err_at(
                m,
                f.entry as usize,
                RuntimeErrorKind::Type(format!("'{name}' expects {} arguments", f.arity)),
            ));
        }
        self.stack.clear();
        self.stack.extend_from_slice(args);
        self.stack
            .resize(f.nlocals.max(f.arity) as usize, Value::Nil);
        self.frames.clear();
        self.frames.push(Frame {
            ret_pc: u32::MAX,
            base: 0,
        });
        self.pc = f.entry as usize;
        self.finished = false;
        loop {
            match self.resume(m, host)? {
                Outcome::Done(v) => return Ok(v),
                Outcome::Yielded => continue,
            }
        }
    }

    fn err_at(&self, m: &Module, pc: usize, kind: RuntimeErrorKind) -> RuntimeError {
        let (line, col) = m.lines.get(pc).copied().unwrap_or((0, 0));
        RuntimeError { line, col, kind }
    }

    #[inline]
    fn charge(&mut self, bytes: u64) -> Result<(), RuntimeErrorKind> {
        self.heap_bytes += bytes;
        if self.heap_bytes > self.limits.max_memory {
            Err(RuntimeErrorKind::Memory(self.limits.max_memory))
        } else {
            Ok(())
        }
    }

    /// Run until completion, a `yield`, or an error.
    pub fn resume(&mut self, m: &Module, host: &mut dyn Host) -> Result<Outcome, RuntimeError> {
        if self.finished {
            return Ok(Outcome::Done(Value::Nil));
        }
        let mut pc = self.pc;
        let r = self.exec(m, host, &mut pc);
        self.pc = pc;
        match r {
            Ok(o) => {
                if matches!(o, Outcome::Done(_)) {
                    self.finished = true;
                }
                Ok(o)
            }
            Err(kind) => {
                self.finished = true;
                // pc already advanced past the faulting instruction
                Err(self.err_at(m, pc.saturating_sub(1), kind))
            }
        }
    }

    /// Run with the value stack moved into a local: the hot loop then works
    /// on a `noalias` `&mut Vec`, so pointer and length stay in registers.
    fn exec(
        &mut self,
        m: &Module,
        host: &mut dyn Host,
        pc_out: &mut usize,
    ) -> Result<Outcome, RuntimeErrorKind> {
        let mut stack = std::mem::take(&mut self.stack);
        let r = self.exec_inner(m, host, pc_out, &mut stack);
        self.stack = stack;
        r
    }

    /// The interpreter hot loop. It runs the fused stream; a superinstruction
    /// whose fast-path preconditions (numbers, enough budget, ...) do not
    /// hold re-dispatches the plain op at the same position instead.
    fn exec_inner(
        &mut self,
        m: &Module,
        host: &mut dyn Host,
        pc_out: &mut usize,
        stack: &mut Vec<Value>,
    ) -> Result<Outcome, RuntimeErrorKind> {
        let ex = m.exec();
        let fused = &ex.fused[..];
        let plain = &ex.plain[..];
        let nums = &m.nums[..];
        let mut pc = *pc_out;
        let mut base = self.frames.last().map_or(0, |f| f.base as usize);
        let budget = self.limits.max_instructions;
        let mut count = self.instructions;
        stack.reserve(256);

        macro_rules! bail {
            ($e:expr) => {{
                *pc_out = pc;
                self.instructions = count;
                return Err($e);
            }};
        }
        // Enter the function at `entry` with its `arity` arguments on the stack.
        macro_rules! call {
            ($entry:expr, $arity:expr, $nlocals:expr) => {{
                if self.frames.len() as u32 >= self.limits.max_depth {
                    bail!(RuntimeErrorKind::Depth(self.limits.max_depth));
                }
                let new_base = stack.len() - $arity as usize;
                let top = new_base + $nlocals as usize;
                if top > self.limits.max_stack {
                    bail!(RuntimeErrorKind::Depth(self.limits.max_depth));
                }
                stack.resize(top, Value::Nil);
                self.frames.push(Frame {
                    ret_pc: pc as u32,
                    base: new_base as u32,
                });
                base = new_base;
                pc = $entry as usize;
            }};
        }
        // A superinstruction of weight `w` may run only if all `w` original
        // instructions fit in the budget (`count` already includes the first).
        macro_rules! room {
            ($w:expr) => {
                budget - count >= ($w as u64) - 1
            };
        }
        macro_rules! slot {
            ($s:expr) => {
                base + $s as usize
            };
        }
        macro_rules! num_at {
            ($s:expr) => {
                match stack[slot!($s)] {
                    Value::Num(x) => Some(x),
                    _ => None,
                }
            };
        }
        // Element `l[i]` for locals `l` (a list) and `i` (a valid index).
        macro_rules! elem {
            ($l:expr, $i:expr) => {
                match (&stack[slot!($l)], &stack[slot!($i)]) {
                    (Value::List(l), Value::Num(n)) => {
                        let l = l.borrow();
                        slot_index(*n, l.len()).map(|ix| l[ix].clone())
                    }
                    _ => None,
                }
            };
        }

        'run: loop {
            if count >= budget {
                bail!(RuntimeErrorKind::Budget(budget));
            }
            count += 1;
            let mut op = fused[pc];
            pc += 1;
            'redo: loop {
                // Binary operator with an inline number fast path; everything else
                // (strings, type errors, division by zero) goes to `slow_binary`.
                macro_rules! binop {
                    ($op:expr, |$a:ident, $b:ident| $guard:expr => $fast:expr) => {{
                        let len = stack.len();
                        if let [.., Value::Num($a), Value::Num($b)] = &mut stack[..] {
                            if $guard {
                                *$a = $fast;
                                stack.truncate(len - 1);
                                continue 'run;
                            }
                        }
                        let b = stack.pop().unwrap_or_default();
                        let a = stack.pop().unwrap_or_default();
                        match self.slow_binary($op, &a, &b) {
                            Ok(v) => stack.push(v),
                            Err(e) => bail!(e),
                        }
                    }};
                }
                // `top = top op constant` with the same fast/slow split.
                macro_rules! numop {
                    ($op:expr, $k:expr, |$a:ident, $b:ident| $guard:expr => $fast:expr) => {{
                        let $b = $k;
                        if let Some(Value::Num($a)) = stack.last_mut() {
                            if $guard {
                                *$a = $fast;
                                continue 'run;
                            }
                        }
                        let a = stack.pop().unwrap_or_default();
                        match self.slow_binary($op, &a, &Value::Num($b)) {
                            Ok(v) => stack.push(v),
                            Err(e) => bail!(e),
                        }
                    }};
                }
                macro_rules! cmpop {
                    ($op:expr, $cmp:expr) => {{
                        let len = stack.len();
                        if let [.., a, Value::Num(y)] = &mut stack[..] {
                            if let Value::Num(x) = *a {
                                *a = Value::Bool($cmp.num(x, *y));
                                stack.truncate(len - 1);
                                continue 'run;
                            }
                        }
                        let b = stack.pop().unwrap_or_default();
                        let a = stack.pop().unwrap_or_default();
                        match self.slow_binary($op, &a, &b) {
                            Ok(v) => stack.push(v),
                            Err(e) => bail!(e),
                        }
                    }};
                }
                // Return `$v` from the current frame.
                macro_rules! ret {
                    ($v:expr) => {{
                        let v = $v;
                        let fr = self.frames.pop().unwrap_or(Frame { ret_pc: 0, base: 0 });
                        stack.truncate(fr.base as usize);
                        if self.frames.is_empty() {
                            *pc_out = pc;
                            self.instructions = count;
                            return Ok(Outcome::Done(v));
                        }
                        stack.push(v);
                        pc = fr.ret_pc as usize;
                        base = self.frames.last().map_or(0, |f| f.base as usize);
                        continue 'run;
                    }};
                }
                // Fast-path precondition of a superinstruction failed: run the plain
                // instruction at the same position instead.
                macro_rules! fallback {
                    () => {{
                        op = plain[pc - 1];
                        continue 'redo;
                    }};
                }

                match op {
                    // ---------------- superinstructions ----------------
                    X::ForLocals {
                        c,
                        s,
                        b,
                        k,
                        body,
                        exit,
                    } => {
                        if room!(3) {
                            let (si, bi) = (slot!(s), slot!(b));
                            if let Value::Num(y) = stack[bi] {
                                if let Value::Num(x) = &mut stack[si] {
                                    *x += nums[k as usize];
                                    let x = *x;
                                    let y = if si == bi { x } else { y };
                                    count += 2;
                                    pc = if c.num(x, y) { body } else { exit } as usize;
                                    continue 'run;
                                }
                            }
                        }
                        fallback!();
                    }
                    X::ForNum {
                        c,
                        s,
                        k,
                        lim,
                        body,
                        exit,
                    } => {
                        if room!(3) {
                            if let Value::Num(x) = &mut stack[slot!(s)] {
                                *x += nums[k as usize];
                                count += 2;
                                pc = if c.num(*x, nums[lim as usize]) {
                                    body
                                } else {
                                    exit
                                } as usize;
                                continue 'run;
                            }
                        }
                        fallback!();
                    }
                    X::IncJump { s, k, t } => {
                        if room!(2) {
                            if let Value::Num(x) = &mut stack[slot!(s)] {
                                *x += nums[k as usize];
                                count += 1;
                                pc = t as usize;
                                continue 'run;
                            }
                        }
                        fallback!();
                    }
                    X::JumpLocals {
                        c,
                        a,
                        b,
                        body,
                        exit,
                    } => {
                        if room!(2) {
                            if let (Some(x), Some(y)) = (num_at!(a), num_at!(b)) {
                                count += 1;
                                pc = if c.num(x, y) { body } else { exit } as usize;
                                continue 'run;
                            }
                        }
                        fallback!();
                    }
                    X::JumpLocalNum {
                        c,
                        s,
                        k,
                        body,
                        exit,
                    } => {
                        if room!(2) {
                            if let Some(x) = num_at!(s) {
                                count += 1;
                                pc = if c.num(x, nums[k as usize]) {
                                    body
                                } else {
                                    exit
                                } as usize;
                                continue 'run;
                            }
                        }
                        fallback!();
                    }
                    X::LocalsArithSet { op: o, a, b, d } => {
                        if room!(3) {
                            if let (Some(x), Some(y)) = (num_at!(a), num_at!(b)) {
                                if let Some(r) = o.apply(x, y) {
                                    stack[slot!(d)] = Value::Num(r);
                                    count += 2;
                                    pc += 2;
                                    continue 'run;
                                }
                            }
                        }
                        fallback!();
                    }
                    X::LocalsArith { op: o, a, b } => {
                        if room!(2) {
                            if let (Some(x), Some(y)) = (num_at!(a), num_at!(b)) {
                                if let Some(r) = o.apply(x, y) {
                                    stack.push(Value::Num(r));
                                    count += 1;
                                    pc += 1;
                                    continue 'run;
                                }
                            }
                        }
                        fallback!();
                    }
                    X::ArithSet { op: o, d } => {
                        if room!(2) {
                            if let [.., Value::Num(x), Value::Num(y)] = stack[..] {
                                if let Some(r) = o.apply(x, y) {
                                    stack.truncate(stack.len() - 2);
                                    stack[slot!(d)] = Value::Num(r);
                                    count += 1;
                                    pc += 1;
                                    continue 'run;
                                }
                            }
                        }
                        fallback!();
                    }
                    X::LocalNumArithSet { op: o, w, s, k, d } => {
                        if room!(w) {
                            if let Some(x) = num_at!(s) {
                                if let Some(r) = o.apply(x, nums[k as usize]) {
                                    stack[slot!(d)] = Value::Num(r);
                                    count += w as u64 - 1;
                                    pc += w as usize - 1;
                                    continue 'run;
                                }
                            }
                        }
                        fallback!();
                    }
                    X::LocalNumArith { op: o, s, k } => {
                        if room!(2) {
                            if let Some(x) = num_at!(s) {
                                if let Some(r) = o.apply(x, nums[k as usize]) {
                                    stack.push(Value::Num(r));
                                    count += 1;
                                    pc += 1;
                                    continue 'run;
                                }
                            }
                        }
                        fallback!();
                    }
                    X::NumArith2 { op1, op2, k1, k2 } => {
                        if room!(2) {
                            if let Some(Value::Num(x)) = stack.last_mut() {
                                if let Some(r) = op1
                                    .apply(*x, nums[k1 as usize])
                                    .and_then(|r| op2.apply(r, nums[k2 as usize]))
                                {
                                    *x = r;
                                    count += 1;
                                    pc += 1;
                                    continue 'run;
                                }
                            }
                        }
                        fallback!();
                    }
                    X::LocalNumArithCmpJump {
                        op: o,
                        c,
                        w,
                        s,
                        k,
                        k2,
                        t,
                    } => {
                        if room!(w) {
                            if let Some(x) = num_at!(s) {
                                if let Some(r) = o.apply(x, nums[k as usize]) {
                                    count += w as u64 - 1;
                                    pc = if c.num(r, nums[k2 as usize]) {
                                        pc + w as usize - 1
                                    } else {
                                        t as usize
                                    };
                                    continue 'run;
                                }
                            }
                        }
                        fallback!();
                    }
                    X::ReturnLocal(s) => {
                        if room!(2) {
                            count += 1;
                            pc += 1;
                            ret!(stack[slot!(s)].clone());
                        }
                        fallback!();
                    }
                    X::ArithReturn(o) => {
                        if room!(2) {
                            if let [.., Value::Num(x), Value::Num(y)] = stack[..] {
                                if let Some(r) = o.apply(x, y) {
                                    stack.truncate(stack.len() - 2);
                                    count += 1;
                                    pc += 1;
                                    ret!(Value::Num(r));
                                }
                            }
                        }
                        fallback!();
                    }
                    X::LocalsIndex { l, i } => {
                        if room!(2) {
                            if let Some(e) = elem!(l, i) {
                                stack.push(e);
                                count += 1;
                                pc += 1;
                                continue 'run;
                            }
                        }
                        fallback!();
                    }
                    X::LocalLocalsIndex { a, l, i } => {
                        if room!(3) {
                            if let Some(e) = elem!(l, i) {
                                let va = stack[slot!(a)].clone();
                                stack.push(va);
                                stack.push(e);
                                count += 2;
                                pc += 2;
                                continue 'run;
                            }
                        }
                        fallback!();
                    }
                    X::IndexLocal(i) => {
                        if room!(2) {
                            let e = match (stack.last(), &stack[slot!(i)]) {
                                (Some(Value::List(l)), Value::Num(n)) => {
                                    let l = l.borrow();
                                    slot_index(*n, l.len()).map(|ix| l[ix].clone())
                                }
                                _ => None,
                            };
                            if let Some(e) = e {
                                if let Some(top) = stack.last_mut() {
                                    *top = e;
                                }
                                count += 1;
                                pc += 1;
                                continue 'run;
                            }
                        }
                        fallback!();
                    }
                    X::LocalsSetIndex { l, i, v } => {
                        if room!(3) {
                            if let (Value::List(lst), Value::Num(n)) =
                                (&stack[slot!(l)], &stack[slot!(i)])
                            {
                                let len = lst.borrow().len();
                                if let Some(ix) = slot_index(*n, len) {
                                    let val = stack[slot!(v)].clone();
                                    lst.borrow_mut()[ix] = val;
                                    count += 2;
                                    pc += 2;
                                    continue 'run;
                                }
                            }
                        }
                        fallback!();
                    }
                    X::BuiltinPop(b, argc) => {
                        if room!(2) {
                            let at = stack.len() - argc as usize;
                            match self.builtin(b, &stack[at..]) {
                                Ok(_) => {
                                    stack.truncate(at);
                                    count += 1;
                                    pc += 1;
                                    continue 'run;
                                }
                                Err(e) => bail!(e),
                            }
                        }
                        fallback!();
                    }
                    X::HostPop(h, argc) => {
                        if room!(2) {
                            let at = stack.len() - argc as usize;
                            let name = &m.hosts[h as usize];
                            let r = match host.call(name, &stack[at..]) {
                                Ok(r) => r,
                                Err(e) => bail!(RuntimeErrorKind::Host(name.clone(), e)),
                            };
                            if let Value::Str(s) = &r {
                                if let Err(e) = self.charge(s.len() as u64) {
                                    bail!(e)
                                }
                            }
                            stack.truncate(at);
                            count += 1;
                            pc += 1;
                            continue 'run;
                        }
                        fallback!();
                    }
                    X::LocalBuiltin1(b, s) => {
                        if room!(2) {
                            let si = slot!(s);
                            match self.builtin(b, std::slice::from_ref(&stack[si])) {
                                Ok(r) => {
                                    stack.push(r);
                                    count += 1;
                                    pc += 1;
                                    continue 'run;
                                }
                                Err(e) => {
                                    // fault in the second instruction: replay the first
                                    let v = stack[si].clone();
                                    stack.push(v);
                                    count += 1;
                                    pc += 1;
                                    bail!(e)
                                }
                            }
                        }
                        fallback!();
                    }

                    X::CallLocalAddNum {
                        s,
                        k,
                        entry,
                        arity,
                        nlocals,
                    } => {
                        if room!(2) {
                            if let Some(x) = num_at!(s) {
                                // the push cannot fail; only the call can
                                stack.push(Value::Num(x + nums[k as usize]));
                                count += 1;
                                pc += 1;
                                call!(entry, arity, nlocals);
                                continue 'run;
                            }
                        }
                        fallback!();
                    }
                    X::CallLocal {
                        s,
                        entry,
                        arity,
                        nlocals,
                    } => {
                        if room!(2) {
                            let v = stack[slot!(s)].clone();
                            stack.push(v);
                            count += 1;
                            pc += 1;
                            call!(entry, arity, nlocals);
                            continue 'run;
                        }
                        fallback!();
                    }

                    // ---------------- plain instructions ----------------
                    X::Num(n) => stack.push(Value::Num(n)),
                    X::GetLocal(s) => {
                        let v = stack[slot!(s)].clone();
                        stack.push(v);
                    }
                    X::GetLocal2(a, b) => {
                        let va = stack[slot!(a)].clone();
                        let vb = stack[slot!(b)].clone();
                        stack.push(va);
                        stack.push(vb);
                    }
                    X::SetLocal(s) => {
                        let v = stack.pop().unwrap_or_default();
                        stack[slot!(s)] = v;
                    }
                    X::LocalNumJump(c, s, t, k) => {
                        let ok = match &stack[slot!(s)] {
                            Value::Num(x) => c.num(*x, k),
                            other => match compare_values(c, other, &Value::Num(k)) {
                                Ok(r) => r,
                                Err(e) => bail!(e),
                            },
                        };
                        if !ok {
                            pc = t as usize;
                        }
                    }
                    X::LocalsJump(c, a, b, t) => {
                        let ok = match (&stack[slot!(a)], &stack[slot!(b)]) {
                            (Value::Num(x), Value::Num(y)) => c.num(*x, *y),
                            (x, y) => match compare_values(c, x, y) {
                                Ok(r) => r,
                                Err(e) => bail!(e),
                            },
                        };
                        if !ok {
                            pc = t as usize;
                        }
                    }
                    X::CmpJump(c, t) => {
                        let len = stack.len();
                        let ok = if let [.., Value::Num(x), Value::Num(y)] = &stack[..] {
                            let r = c.num(*x, *y);
                            stack.truncate(len - 2);
                            r
                        } else {
                            let b = stack.pop().unwrap_or_default();
                            let a = stack.pop().unwrap_or_default();
                            match compare_values(c, &a, &b) {
                                Ok(r) => r,
                                Err(e) => bail!(e),
                            }
                        };
                        if !ok {
                            pc = t as usize;
                        }
                    }
                    X::IncLocal(s, k) => match &mut stack[slot!(s)] {
                        Value::Num(x) => *x += k,
                        other => {
                            let msg = format!("cannot add number to {}", other.type_name());
                            bail!(RuntimeErrorKind::Type(msg))
                        }
                    },
                    X::AddNum(k) => {
                        if let Some(Value::Num(x)) = stack.last_mut() {
                            *x += k;
                        } else {
                            let a = stack.pop().unwrap_or_default();
                            match self.slow_binary(Op::Add, &a, &Value::Num(k)) {
                                Ok(v) => stack.push(v),
                                Err(e) => bail!(e),
                            }
                        }
                    }
                    X::MulNum(k) => numop!(Op::Mul, k, |x, y| true => *x * y),
                    X::DivNum(k) => numop!(Op::Div, k, |x, y| y != 0.0 => *x / y),
                    X::ModNum(k) => numop!(Op::Mod, k, |x, y| y != 0.0 => fast_mod(*x, y)),
                    X::LocalAddNum(s, k) => {
                        let v = match &stack[slot!(s)] {
                            Value::Num(x) => Value::Num(*x + k),
                            other => {
                                let a = other.clone();
                                match self.slow_binary(Op::Add, &a, &Value::Num(k)) {
                                    Ok(v) => v,
                                    Err(e) => bail!(e),
                                }
                            }
                        };
                        stack.push(v);
                    }
                    X::CmpNumJump(c, t, k) => {
                        let ok = if let Some(Value::Num(x)) = stack.last() {
                            let r = c.num(*x, k);
                            stack.pop();
                            r
                        } else {
                            let a = stack.pop().unwrap_or_default();
                            match compare_values(c, &a, &Value::Num(k)) {
                                Ok(r) => r,
                                Err(e) => bail!(e),
                            }
                        };
                        if !ok {
                            pc = t as usize;
                        }
                    }
                    X::Add => binop!(Op::Add, |x, y| true => *x + *y),
                    X::Sub => binop!(Op::Sub, |x, y| true => *x - *y),
                    X::Mul => binop!(Op::Mul, |x, y| true => *x * *y),
                    X::Div => binop!(Op::Div, |x, y| *y != 0.0 => *x / *y),
                    X::Mod => binop!(Op::Mod, |x, y| *y != 0.0 => fast_mod(*x, *y)),
                    X::Lt => cmpop!(Op::Lt, Cmp::Lt),
                    X::Le => cmpop!(Op::Le, Cmp::Le),
                    X::Gt => cmpop!(Op::Gt, Cmp::Gt),
                    X::Ge => cmpop!(Op::Ge, Cmp::Ge),
                    X::Eq => cmpop!(Op::Eq, Cmp::Eq),
                    X::Ne => cmpop!(Op::Ne, Cmp::Ne),
                    X::Jump(t) => pc = t as usize,
                    X::JumpIfFalse(t) => {
                        if !stack.pop().unwrap_or_default().truthy() {
                            pc = t as usize;
                        }
                    }
                    X::AndJump(t) => {
                        if !stack.last().is_some_and(Value::truthy) {
                            pc = t as usize;
                        } else {
                            stack.pop();
                        }
                    }
                    X::OrJump(t) => {
                        if stack.last().is_some_and(Value::truthy) {
                            pc = t as usize;
                        } else {
                            stack.pop();
                        }
                    }
                    X::Call(entry, arity, nlocals) => call!(entry, arity, nlocals),
                    X::Return => ret!(stack.pop().unwrap_or_default()),
                    X::ReturnNil => ret!(Value::Nil),
                    X::GetGlobal(g) => stack.push(self.globals[g as usize].clone()),
                    X::SetGlobal(g) => self.globals[g as usize] = stack.pop().unwrap_or_default(),
                    X::Const(k) => stack.push(m.consts[k as usize].clone()),
                    X::Nil => stack.push(Value::Nil),
                    X::True => stack.push(Value::Bool(true)),
                    X::False => stack.push(Value::Bool(false)),
                    X::Pop => {
                        stack.pop();
                    }
                    X::Neg => match stack.last_mut() {
                        Some(Value::Num(x)) => *x = -*x,
                        other => {
                            let msg = format!(
                                "cannot negate {}",
                                other.map_or("nothing", |v| v.type_name())
                            );
                            bail!(RuntimeErrorKind::Type(msg))
                        }
                    },
                    X::Not => {
                        if let Some(a) = stack.last_mut() {
                            *a = Value::Bool(!a.truthy());
                        }
                    }
                    X::MakeList(n) => {
                        if let Err(e) = self.charge(LIST_OVERHEAD + n as u64 * SLOT) {
                            bail!(e)
                        }
                        let at = stack.len() - n as usize;
                        let items = stack.split_off(at);
                        stack.push(Value::list(items));
                    }
                    X::Index => {
                        let i = stack.pop().unwrap_or_default();
                        let l = stack.pop().unwrap_or_default();
                        match index(&l, &i) {
                            Ok(v) => stack.push(v),
                            Err(e) => bail!(e),
                        }
                    }
                    X::SetIndex => {
                        let v = stack.pop().unwrap_or_default();
                        let i = stack.pop().unwrap_or_default();
                        let l = stack.pop().unwrap_or_default();
                        match (&l, &i) {
                            (Value::List(l), Value::Num(n)) => {
                                let mut l = l.borrow_mut();
                                let len = l.len();
                                match slot_index(*n, len) {
                                    Some(ix) => l[ix] = v,
                                    None => bail!(RuntimeErrorKind::Bounds(*n, len)),
                                }
                            }
                            _ => {
                                let msg = format!(
                                    "cannot index-assign {} with {}",
                                    l.type_name(),
                                    i.type_name()
                                );
                                bail!(RuntimeErrorKind::Type(msg))
                            }
                        }
                    }
                    X::CallBuiltin(b, argc) => {
                        let at = stack.len() - argc as usize;
                        match self.builtin(b, &stack[at..]) {
                            Ok(r) => {
                                stack.truncate(at);
                                stack.push(r);
                            }
                            Err(e) => bail!(e),
                        }
                    }
                    X::CallHost(h, argc) => {
                        let at = stack.len() - argc as usize;
                        let name = &m.hosts[h as usize];
                        let r = match host.call(name, &stack[at..]) {
                            Ok(r) => r,
                            Err(e) => bail!(RuntimeErrorKind::Host(name.clone(), e)),
                        };
                        if let Value::Str(s) = &r {
                            if let Err(e) = self.charge(s.len() as u64) {
                                bail!(e)
                            }
                        }
                        stack.truncate(at);
                        stack.push(r);
                    }
                    X::Yield => {
                        *pc_out = pc;
                        self.instructions = count;
                        return Ok(Outcome::Yielded);
                    }
                }
                continue 'run;
            }
        }
    }

    /// Non-numeric / exceptional cases of binary operators.
    #[cold]
    fn slow_binary(&mut self, op: Op, a: &Value, b: &Value) -> Result<Value, RuntimeErrorKind> {
        let cmp = match op {
            Op::Lt => Some(Cmp::Lt),
            Op::Le => Some(Cmp::Le),
            Op::Gt => Some(Cmp::Gt),
            Op::Ge => Some(Cmp::Ge),
            Op::Eq => Some(Cmp::Eq),
            Op::Ne => Some(Cmp::Ne),
            _ => None,
        };
        if let Some(c) = cmp {
            return compare_values(c, a, b).map(Value::Bool);
        }
        match (op, a, b) {
            (Op::Add, Value::Str(_), _) | (Op::Add, _, Value::Str(_)) => {
                let mut r = String::new();
                a.fmt_depth(&mut r, 0);
                b.fmt_depth(&mut r, 0);
                self.charge(r.len() as u64 + 16)?;
                Ok(Value::Str(Rc::new(r)))
            }
            (Op::Div | Op::Mod, Value::Num(_), Value::Num(y)) if *y == 0.0 => {
                Err(RuntimeErrorKind::DivZero)
            }
            (_, Value::Num(x), Value::Num(y)) => Ok(Value::Num(match op {
                Op::Add => x + y,
                Op::Sub => x - y,
                Op::Mul => x * y,
                Op::Div => x / y,
                _ => fast_mod(*x, *y),
            })),
            _ => {
                let verb = match op {
                    Op::Add => "add",
                    Op::Sub => "subtract",
                    Op::Mul => "multiply",
                    _ => "divide",
                };
                Err(RuntimeErrorKind::Type(format!(
                    "cannot {verb} {} and {}",
                    a.type_name(),
                    b.type_name()
                )))
            }
        }
    }

    fn builtin(&mut self, b: Builtin, args: &[Value]) -> Result<Value, RuntimeErrorKind> {
        let num = |i: usize| match &args[i] {
            Value::Num(n) => Ok(*n),
            v => Err(RuntimeErrorKind::Type(format!(
                "expected number, got {}",
                v.type_name()
            ))),
        };
        Ok(match b {
            Builtin::Len => match &args[0] {
                Value::List(l) => Value::Num(l.borrow().len() as f64),
                Value::Str(s) => Value::Num(s.chars().count() as f64),
                v => return Err(RuntimeErrorKind::Type(format!("len of {}", v.type_name()))),
            },
            Builtin::Push => match &args[0] {
                Value::List(l) => {
                    self.charge(SLOT)?;
                    l.borrow_mut().push(args[1].clone());
                    Value::Nil
                }
                v => return Err(RuntimeErrorKind::Type(format!("push to {}", v.type_name()))),
            },
            Builtin::Pop => match &args[0] {
                Value::List(l) => l.borrow_mut().pop().unwrap_or_default(),
                v => {
                    return Err(RuntimeErrorKind::Type(format!(
                        "pop from {}",
                        v.type_name()
                    )))
                }
            },
            Builtin::Str => {
                let s = args[0].to_string();
                self.charge(s.len() as u64 + 16)?;
                Value::Str(Rc::new(s))
            }
            Builtin::Floor => Value::Num(num(0)?.floor()),
            Builtin::Ceil => Value::Num(num(0)?.ceil()),
            Builtin::Sqrt => Value::Num(num(0)?.sqrt()),
            Builtin::Abs => Value::Num(num(0)?.abs()),
            Builtin::Min => Value::Num(num(0)?.min(num(1)?)),
            Builtin::Max => Value::Num(num(0)?.max(num(1)?)),
            Builtin::Print => {
                let s = args[0].to_string();
                self.charge(s.len() as u64)?;
                self.output.push(s);
                Value::Nil
            }
        })
    }
}

/// Euclidean modulo with an integer fast path (f64 `%` is a libm call, and
/// so is `fract` on baseline x86-64, hence the cast round-trip test).
#[inline(always)]
pub fn fast_mod(x: f64, y: f64) -> f64 {
    let (xi, yi) = (x as i64, y as i64);
    if xi as f64 == x && yi as f64 == y && yi != 0 && xi != i64::MIN {
        if (xi | yi) as u64 <= u32::MAX as u64 {
            // both non-negative and 32-bit: rem_euclid == %, and the 32-bit
            // divide is much cheaper than the 64-bit one
            (xi as u32 % yi as u32) as f64
        } else {
            xi.rem_euclid(yi) as f64
        }
    } else {
        x.rem_euclid(y)
    }
}

#[inline]
fn slot_index(n: f64, len: usize) -> Option<usize> {
    let i = n as usize; // saturating cast: negatives become 0
    if n >= 0.0 && i as f64 == n && i < len {
        Some(i)
    } else {
        None
    }
}

fn index(l: &Value, i: &Value) -> Result<Value, RuntimeErrorKind> {
    match (l, i) {
        (Value::List(l), Value::Num(n)) => {
            let l = l.borrow();
            slot_index(*n, l.len())
                .map(|ix| l[ix].clone())
                .ok_or(RuntimeErrorKind::Bounds(*n, l.len()))
        }
        _ => Err(RuntimeErrorKind::Type(format!(
            "cannot index {} with {}",
            l.type_name(),
            i.type_name()
        ))),
    }
}

fn compare_values(c: Cmp, a: &Value, b: &Value) -> Result<bool, RuntimeErrorKind> {
    match (c, a, b) {
        (Cmp::Eq, _, _) => Ok(a.equals(b)),
        (Cmp::Ne, _, _) => Ok(!a.equals(b)),
        (_, Value::Num(x), Value::Num(y)) => Ok(c.num(*x, *y)),
        (_, Value::Str(x), Value::Str(y)) => Ok(match c {
            Cmp::Lt => x < y,
            Cmp::Le => x <= y,
            Cmp::Gt => x > y,
            _ => x >= y,
        }),
        _ => Err(RuntimeErrorKind::Type(format!(
            "cannot compare {} with {}",
            a.type_name(),
            b.type_name()
        ))),
    }
}

/// Convenience: parse, compile and run `src` to completion (yields resume
/// immediately).
pub fn run_source(src: &str, limits: Limits, host: &mut dyn Host) -> Result<(Value, Vm), String> {
    let prog = super::parser::parse(src).map_err(|e| e.to_string())?;
    let m = super::compiler::compile(&prog).map_err(|es| es[0].to_string())?;
    let mut vm = Vm::new(&m, limits);
    loop {
        match vm.resume(&m, host).map_err(|e| e.to_string())? {
            Outcome::Done(v) => return Ok((v, vm)),
            Outcome::Yielded => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &str) -> Value {
        run_source(src, Limits::default(), &mut NoHost).unwrap().0
    }

    #[test]
    fn computes_fib_and_loops() {
        let v = run(
            "fn fib(n) { if n < 2 { return n; } return fib(n - 1) + fib(n - 2); } return fib(15);",
        );
        assert!(v.equals(&Value::Num(610.0)));
        let v = run("let s = 0; for i in 0..10 { if i == 3 { continue; } if i == 8 { break; } s += i; } return s;");
        assert!(v.equals(&Value::Num(25.0)));
    }

    #[test]
    fn lists_strings_and_logic() {
        let v = run("let l = [1, 2]; push(l, 3); l[0] = 10; return str(l) + \" \" + len(l);");
        assert_eq!(v.to_string(), "[10, 2, 3] 3");
        let v = run("let a = nil; return a or 5 and 6;");
        assert!(v.equals(&Value::Num(6.0)));
    }

    #[test]
    fn constant_operand_superinstructions() {
        let v = run("let a = -7; let b = a % 3; let c = a * 2; let d = c / 4; if b == 2 { return [b, c, d]; } return nil;");
        assert_eq!(v.to_string(), "[2, -14, -3.5]");
        let v = run("fn f(n) { return n - 1; } fn g(s) { return s + 1; } return g(\"x\") + f(1);");
        assert_eq!(v.to_string(), "x10");
        let e = run_source(
            "let s = \"a\";\nlet t = s * 2;",
            Limits::default(),
            &mut NoHost,
        )
        .unwrap_err();
        assert!(
            e.starts_with("2:1:") && e.contains("cannot multiply"),
            "{e}"
        );
        let e =
            run_source("let x = 5; let y = x % 0;", Limits::default(), &mut NoHost).unwrap_err();
        assert!(e.contains("division by zero"), "{e}");
    }

    #[test]
    fn fast_mod_matches_euclidean_remainder() {
        let vals = [
            0.0,
            -0.0,
            1.0,
            2.0,
            3.0,
            7.0,
            -7.0,
            2.5,
            -2.5,
            4294967295.0,
            4294967296.0,
            1e15,
            -1e15,
            9007199254740992.0,
            f64::NAN,
            f64::INFINITY,
            -3.0,
            0.75,
        ];
        for &x in &vals {
            for &y in &vals {
                let (xi, yi) = (x as i64, y as i64);
                let want = if xi as f64 == x && yi as f64 == y && yi != 0 && xi != i64::MIN {
                    xi.rem_euclid(yi) as f64
                } else {
                    x.rem_euclid(y)
                };
                let got = fast_mod(x, y);
                assert!(got.to_bits() == want.to_bits() || (got.is_nan() && want.is_nan()));
            }
        }
    }

    #[test]
    fn enforces_instruction_budget() {
        let lim = Limits {
            max_instructions: 1000,
            ..Limits::default()
        };
        let e = run_source("while true { }", lim, &mut NoHost).unwrap_err();
        assert!(e.contains("instruction budget"));
    }

    #[test]
    fn enforces_memory_and_depth() {
        let lim = Limits {
            max_memory: 4096,
            ..Limits::default()
        };
        let e = run_source("let l = []; while true { push(l, 1); }", lim, &mut NoHost).unwrap_err();
        assert!(e.contains("memory budget"), "{e}");
        let e = run_source(
            "fn r(n) { return r(n + 1); } r(0);",
            Limits::default(),
            &mut NoHost,
        )
        .unwrap_err();
        assert!(e.contains("call depth"), "{e}");
    }

    #[test]
    fn runtime_errors_carry_location() {
        let e =
            run_source("let a = 1;\nlet b = a / 0;", Limits::default(), &mut NoHost).unwrap_err();
        assert!(e.starts_with("2:1:"), "{e}");
    }

    #[test]
    fn yields_and_resumes() {
        let m = super::super::compiler::compile(
            &super::super::parser::parse("let n = 0; while n < 3 { n += 1; yield; }").unwrap(),
        )
        .unwrap();
        let mut vm = Vm::new(&m, Limits::default());
        let mut ticks = 0;
        while vm.resume(&m, &mut NoHost).unwrap() == Outcome::Yielded {
            ticks += 1;
        }
        assert_eq!(ticks, 3);
    }
}
