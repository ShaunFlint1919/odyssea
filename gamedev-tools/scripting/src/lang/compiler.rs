//! AST → bytecode compiler with static name resolution, local slot
//! allocation and peephole superinstruction fusion.

use super::ast::*;
use super::bytecode::*;
use std::collections::HashMap;
use std::rc::Rc;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Error)]
#[error("{line}:{col}: {msg}")]
pub struct CompileError {
    pub line: u32,
    pub col: u32,
    pub msg: String,
}

#[derive(Clone, Copy)]
enum Var {
    Local(u16),
    Global(u32),
}

struct LoopCtx {
    breaks: Vec<usize>,
    continues: Vec<usize>,
}

struct FnCtx {
    scopes: Vec<Vec<(String, u16)>>,
    next: u16,
    max: u16,
    is_main: bool,
    loops: Vec<LoopCtx>,
}

struct Compiler {
    m: Module,
    fn_index: HashMap<String, u32>,
    global_index: HashMap<String, u32>,
    host_index: HashMap<String, u16>,
    num_index: HashMap<u64, u16>,
    str_index: HashMap<String, u32>,
    ctx: FnCtx,
    /// Instruction index that is a jump target; fusion may not cross it.
    barrier: usize,
    errors: Vec<CompileError>,
    pos: (u32, u32),
}

/// Compile a parsed program. Returns every resolution error found.
pub fn compile(prog: &Program) -> Result<Module, Vec<CompileError>> {
    let mut c = Compiler {
        m: Module::default(),
        fn_index: HashMap::new(),
        global_index: HashMap::new(),
        host_index: HashMap::new(),
        num_index: HashMap::new(),
        str_index: HashMap::new(),
        ctx: new_ctx(true),
        barrier: 0,
        errors: Vec::new(),
        pos: (1, 1),
    };
    // Pass 1: declare functions and top-level globals so that forward
    // references resolve.
    for s in &prog.stmts {
        match &s.kind {
            StmtKind::Fn(f) => {
                if c.fn_index.contains_key(&f.name) || Builtin::lookup(&f.name).is_some() {
                    c.error(s.span, format!("function '{}' is already defined", f.name));
                    continue;
                }
                c.fn_index.insert(f.name.clone(), c.m.funcs.len() as u32);
                c.m.funcs.push(FuncInfo {
                    name: f.name.clone(),
                    entry: 0,
                    arity: f.params.len() as u16,
                    nlocals: 0,
                });
            }
            StmtKind::Let { name, .. } if !c.global_index.contains_key(name) => {
                c.global_index
                    .insert(name.clone(), c.m.globals.len() as u32);
                c.m.globals.push(name.clone());
            }
            _ => {}
        }
    }
    c.m.main = c.m.funcs.len() as u32;
    c.m.funcs.push(FuncInfo {
        name: "<main>".into(),
        entry: 0,
        arity: 0,
        nlocals: 0,
    });
    // Main body first, so execution starts at pc 0.
    c.ctx.scopes.push(Vec::new());
    for s in &prog.stmts {
        if !matches!(s.kind, StmtKind::Fn(_)) {
            c.stmt(s);
        }
    }
    c.emit(Op::ReturnNil);
    let main = c.m.main as usize;
    c.m.funcs[main].nlocals = c.ctx.max;
    for s in &prog.stmts {
        if let StmtKind::Fn(f) = &s.kind {
            c.function(f);
        }
    }
    if c.errors.is_empty() {
        Ok(c.m)
    } else {
        Err(c.errors)
    }
}

fn new_ctx(is_main: bool) -> FnCtx {
    FnCtx {
        scopes: Vec::new(),
        next: 0,
        max: 0,
        is_main,
        loops: Vec::new(),
    }
}

impl Compiler {
    fn error(&mut self, span: Span, msg: String) {
        self.errors.push(CompileError {
            line: span.line,
            col: span.col,
            msg,
        });
    }

    fn emit(&mut self, op: Op) -> usize {
        // Peephole: GetLocal a; GetLocal b  =>  GetLocal2 a b
        if let Op::GetLocal(b) = op {
            let n = self.m.code.len();
            if n > 0 && self.barrier < n && b <= u16::MAX as u32 {
                if let Op::GetLocal(a) = self.m.code[n - 1] {
                    if a <= u16::MAX as u32 {
                        self.m.code[n - 1] = Op::GetLocal2(a as u16, b as u16);
                        return n - 1;
                    }
                }
            }
        }
        // Peephole: GetLocal s; AddNum k  =>  LocalAddNum s k
        if let Op::AddNum(k) = op {
            let n = self.m.code.len();
            if n > 0 && self.barrier < n && k <= u16::MAX as u32 {
                if let Op::GetLocal(s) = self.m.code[n - 1] {
                    if s <= u16::MAX as u32 {
                        self.m.code[n - 1] = Op::LocalAddNum(s as u16, k as u16);
                        return n - 1;
                    }
                }
            }
        }
        self.m.code.push(op);
        self.m.lines.push(self.pos);
        self.m.code.len() - 1
    }

    /// Mark the current position as a jump target and return it.
    fn label(&mut self) -> u32 {
        self.barrier = self.m.code.len();
        self.m.code.len() as u32
    }

    fn patch(&mut self, at: usize) {
        let target = self.label();
        set_target(&mut self.m.code[at], target);
    }

    fn num(&mut self, n: f64) -> u16 {
        if let Some(&k) = self.num_index.get(&n.to_bits()) {
            return k;
        }
        let k = self.m.nums.len() as u16;
        self.m.nums.push(n);
        self.num_index.insert(n.to_bits(), k);
        k
    }

    fn string(&mut self, s: &str) -> u32 {
        if let Some(&k) = self.str_index.get(s) {
            return k;
        }
        let k = self.m.consts.len() as u32;
        self.m.consts.push(Value::Str(Rc::new(s.to_string())));
        self.str_index.insert(s.to_string(), k);
        k
    }

    fn resolve(&self, name: &str) -> Option<Var> {
        for scope in self.ctx.scopes.iter().rev() {
            if let Some(&(_, slot)) = scope.iter().rev().find(|(n, _)| n == name) {
                return Some(Var::Local(slot));
            }
        }
        self.global_index.get(name).map(|&g| Var::Global(g))
    }

    fn declare_local(&mut self, name: &str) -> u16 {
        let slot = self.ctx.next;
        self.ctx.next += 1;
        self.ctx.max = self.ctx.max.max(self.ctx.next);
        self.ctx
            .scopes
            .last_mut()
            .unwrap()
            .push((name.to_string(), slot));
        slot
    }

    fn push_scope(&mut self) {
        self.ctx.scopes.push(Vec::new());
    }

    fn pop_scope(&mut self) {
        let s = self.ctx.scopes.pop().unwrap();
        self.ctx.next -= s.len() as u16;
    }

    fn function(&mut self, f: &FnDecl) {
        let idx = self.fn_index[&f.name] as usize;
        self.ctx = new_ctx(false);
        self.ctx.scopes.push(Vec::new());
        self.pos = (f.span.line, f.span.col);
        let entry = self.label();
        self.m.funcs[idx].entry = entry;
        for (p, sp) in &f.params {
            if self.ctx.scopes[0].iter().any(|(n, _)| n == p) {
                self.error(*sp, format!("duplicate parameter '{p}'"));
            }
            self.declare_local(p);
        }
        self.block_stmts(&f.body);
        self.emit(Op::ReturnNil);
        self.m.funcs[idx].nlocals = self.ctx.max;
    }

    fn block(&mut self, b: &[Stmt]) {
        self.push_scope();
        self.block_stmts(b);
        self.pop_scope();
    }

    fn block_stmts(&mut self, b: &[Stmt]) {
        for s in b {
            self.stmt(s);
            if s.diverges() {
                break; // dead code is never emitted
            }
        }
    }

    fn store(&mut self, var: Var) {
        match var {
            Var::Local(s) => self.emit(Op::SetLocal(s as u32)),
            Var::Global(g) => self.emit(Op::SetGlobal(g)),
        };
    }

    fn stmt(&mut self, s: &Stmt) {
        self.pos = (s.span.line, s.span.col);
        match &s.kind {
            StmtKind::Let { name, init, .. } => {
                self.expr(init);
                let top_global = self.ctx.is_main && self.ctx.scopes.len() == 1;
                if top_global {
                    let g = self.global_index[name];
                    self.emit(Op::SetGlobal(g));
                } else {
                    let slot = self.declare_local(name);
                    self.emit(Op::SetLocal(slot as u32));
                }
            }
            StmtKind::Assign { name, value } => {
                let Some(var) = self.resolve(name) else {
                    self.error(
                        s.span,
                        format!("assignment to undeclared variable '{name}'"),
                    );
                    return;
                };
                // Fuse `x = x + k` / `x = x - k` on locals.
                if let (Var::Local(slot), ExprKind::Binary(op @ (BinOp::Add | BinOp::Sub), a, b)) =
                    (var, &value.kind)
                {
                    if let (ExprKind::Var(n), ExprKind::Num(k)) = (&a.kind, &b.kind) {
                        if n == name {
                            let k = if *op == BinOp::Add { *k } else { -*k };
                            let k = self.num(k);
                            self.emit(Op::IncLocal(slot, k));
                            return;
                        }
                    }
                }
                self.expr(value);
                self.store(var);
            }
            StmtKind::SetIndex {
                target,
                index,
                value,
            } => {
                self.expr(target);
                self.expr(index);
                self.expr(value);
                self.emit(Op::SetIndex);
            }
            StmtKind::Expr(e) => {
                self.expr(e);
                self.emit(Op::Pop);
            }
            StmtKind::If { cond, then, els } => {
                let jf = self.cond_jump(cond);
                self.block(then);
                match els {
                    Some(els) => {
                        let jend = self.emit(Op::Jump(0));
                        self.patch(jf);
                        self.block(els);
                        self.patch(jend);
                    }
                    None => self.patch(jf),
                }
            }
            StmtKind::While { cond, body } => {
                let top = self.label();
                let exit = if cond.const_truthiness() == Some(true) {
                    None
                } else {
                    Some(self.cond_jump(cond))
                };
                self.ctx.loops.push(LoopCtx {
                    breaks: vec![],
                    continues: vec![],
                });
                self.block(body);
                let lp = self.ctx.loops.pop().unwrap();
                for c in lp.continues {
                    set_target(&mut self.m.code[c], top);
                }
                self.emit(Op::Jump(top));
                if let Some(e) = exit {
                    self.patch(e);
                }
                for b in lp.breaks {
                    self.patch(b);
                }
            }
            StmtKind::For {
                var,
                from,
                to,
                body,
                ..
            } => {
                self.push_scope();
                self.expr(from);
                let i = self.declare_local(var);
                self.emit(Op::SetLocal(i as u32));
                self.expr(to);
                let end = self.declare_local(" end");
                self.emit(Op::SetLocal(end as u32));
                let top = self.label();
                let exit = self.emit(Op::LocalsJump(Cmp::Lt, i, end, 0));
                self.ctx.loops.push(LoopCtx {
                    breaks: vec![],
                    continues: vec![],
                });
                // The body gets its own scope so `let` inside cannot clobber
                // the hidden end slot.
                self.block(body);
                let lp = self.ctx.loops.pop().unwrap();
                let step = self.label();
                for c in lp.continues {
                    set_target(&mut self.m.code[c], step);
                }
                let one = self.num(1.0);
                self.emit(Op::IncLocal(i, one));
                self.emit(Op::Jump(top));
                self.patch(exit);
                for b in lp.breaks {
                    self.patch(b);
                }
                self.pop_scope();
            }
            StmtKind::Return(v) => match v {
                Some(e) => {
                    self.expr(e);
                    self.emit(Op::Return);
                }
                None => {
                    self.emit(Op::ReturnNil);
                }
            },
            StmtKind::Break => {
                let j = self.emit(Op::Jump(0));
                self.ctx.loops.last_mut().unwrap().breaks.push(j);
            }
            StmtKind::Continue => {
                let j = self.emit(Op::Jump(0));
                self.ctx.loops.last_mut().unwrap().continues.push(j);
            }
            StmtKind::Yield => {
                self.emit(Op::Yield);
            }
            StmtKind::Fn(_) => {}
        }
    }

    /// Compile a condition and emit a jump taken when it is false. Returns
    /// the index of the jump to patch. Comparisons fuse into a single
    /// compare-and-branch instruction.
    fn cond_jump(&mut self, cond: &Expr) -> usize {
        if let ExprKind::Binary(op, a, b) = &cond.kind {
            if let Some(cmp) = to_cmp(*op) {
                let la = self.local_of(a);
                match (la, &b.kind) {
                    (Some(slot), ExprKind::Num(k)) => {
                        let k = self.num(*k);
                        return self.emit(Op::LocalNumJump(cmp, slot, k, 0));
                    }
                    (Some(sa), _) => {
                        if let Some(sb) = self.local_of(b) {
                            return self.emit(Op::LocalsJump(cmp, sa, sb, 0));
                        }
                    }
                    _ => {}
                }
                self.expr(a);
                if let ExprKind::Num(k) = &b.kind {
                    let k = self.num(*k);
                    return self.emit(Op::CmpNumJump(cmp, k, 0));
                }
                self.expr(b);
                return self.emit(Op::CmpJump(cmp, 0));
            }
        }
        self.expr(cond);
        self.emit(Op::JumpIfFalse(0))
    }

    fn local_of(&self, e: &Expr) -> Option<u16> {
        if let ExprKind::Var(n) = &e.kind {
            if let Some(Var::Local(s)) = self.resolve(n) {
                return Some(s);
            }
        }
        None
    }

    fn args(&mut self, args: &[Expr]) {
        for a in args {
            self.expr(a);
        }
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Num(n) => {
                self.emit(Op::Num(*n));
            }
            ExprKind::Str(s) => {
                let k = self.string(s);
                self.emit(Op::Const(k));
            }
            ExprKind::Bool(true) => {
                self.emit(Op::True);
            }
            ExprKind::Bool(false) => {
                self.emit(Op::False);
            }
            ExprKind::Nil => {
                self.emit(Op::Nil);
            }
            ExprKind::Var(name) => match self.resolve(name) {
                Some(Var::Local(s)) => {
                    self.emit(Op::GetLocal(s as u32));
                }
                Some(Var::Global(g)) => {
                    self.emit(Op::GetGlobal(g));
                }
                None => {
                    let mut cands: Vec<&str> =
                        self.global_index.keys().map(String::as_str).collect();
                    for sc in &self.ctx.scopes {
                        cands.extend(sc.iter().map(|(n, _)| n.as_str()));
                    }
                    let hint = crate::diag::suggest(name, cands)
                        .map(|s| format!(" (did you mean '{s}'?)"))
                        .unwrap_or_default();
                    self.error(e.span, format!("undefined variable '{name}'{hint}"));
                }
            },
            ExprKind::List(xs) => {
                self.args(xs);
                self.emit(Op::MakeList(xs.len() as u32));
            }
            ExprKind::Index(a, i) => {
                self.expr(a);
                self.expr(i);
                self.emit(Op::Index);
            }
            ExprKind::Unary(op, a) => {
                self.expr(a);
                self.emit(match op {
                    UnOp::Neg => Op::Neg,
                    UnOp::Not => Op::Not,
                });
            }
            ExprKind::Binary(op, a, b) => {
                self.expr(a);
                if let (BinOp::Add | BinOp::Sub, ExprKind::Num(k)) = (op, &b.kind) {
                    let k = if *op == BinOp::Add { *k } else { -*k };
                    let k = self.num(k);
                    self.emit(Op::AddNum(k as u32));
                    return;
                }
                if let (BinOp::Mul | BinOp::Div | BinOp::Mod, ExprKind::Num(k)) = (op, &b.kind) {
                    let k = self.num(*k) as u32;
                    self.emit(match op {
                        BinOp::Mul => Op::MulNum(k),
                        BinOp::Div => Op::DivNum(k),
                        _ => Op::ModNum(k),
                    });
                    return;
                }
                self.expr(b);
                self.emit(match op {
                    BinOp::Add => Op::Add,
                    BinOp::Sub => Op::Sub,
                    BinOp::Mul => Op::Mul,
                    BinOp::Div => Op::Div,
                    BinOp::Mod => Op::Mod,
                    BinOp::Eq => Op::Eq,
                    BinOp::Ne => Op::Ne,
                    BinOp::Lt => Op::Lt,
                    BinOp::Le => Op::Le,
                    BinOp::Gt => Op::Gt,
                    BinOp::Ge => Op::Ge,
                });
            }
            ExprKind::And(a, b) | ExprKind::Or(a, b) => {
                self.expr(a);
                let j = self.emit(if matches!(e.kind, ExprKind::And(..)) {
                    Op::AndJump(0)
                } else {
                    Op::OrJump(0)
                });
                self.expr(b);
                self.patch(j);
            }
            ExprKind::Call(name, args) => {
                if let Some(&f) = self.fn_index.get(name) {
                    let arity = self.m.funcs[f as usize].arity as usize;
                    if arity != args.len() {
                        self.error(
                            e.span,
                            format!("'{name}' expects {arity} argument(s), got {}", args.len()),
                        );
                    }
                    self.args(args);
                    self.emit(Op::Call(f));
                } else if let Some((b, arity)) = Builtin::lookup(name) {
                    if arity as usize != args.len() {
                        self.error(
                            e.span,
                            format!(
                                "builtin '{name}' expects {arity} argument(s), got {}",
                                args.len()
                            ),
                        );
                    }
                    self.args(args);
                    self.emit(Op::CallBuiltin(b, args.len() as u16));
                } else {
                    self.error(
                        e.span,
                        format!("unknown function '{name}' (use host.{name}(...) for host calls)"),
                    );
                }
            }
            ExprKind::HostCall(name, args) => {
                let id = match self.host_index.get(name) {
                    Some(&id) => id,
                    None => {
                        let id = self.m.hosts.len() as u16;
                        self.m.hosts.push(name.clone());
                        self.host_index.insert(name.clone(), id);
                        id
                    }
                };
                self.args(args);
                self.emit(Op::CallHost(id, args.len() as u16));
            }
        }
    }
}

fn to_cmp(op: BinOp) -> Option<Cmp> {
    Some(match op {
        BinOp::Lt => Cmp::Lt,
        BinOp::Le => Cmp::Le,
        BinOp::Gt => Cmp::Gt,
        BinOp::Ge => Cmp::Ge,
        BinOp::Eq => Cmp::Eq,
        BinOp::Ne => Cmp::Ne,
        _ => return None,
    })
}

fn set_target(op: &mut Op, t: u32) {
    match op {
        Op::Jump(x)
        | Op::JumpIfFalse(x)
        | Op::AndJump(x)
        | Op::OrJump(x)
        | Op::CmpJump(_, x)
        | Op::CmpNumJump(_, _, x)
        | Op::LocalNumJump(_, _, _, x)
        | Op::LocalsJump(_, _, _, x) => *x = t,
        _ => unreachable!("patching a non-jump"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::parser::parse;

    #[test]
    fn fuses_loop_counters() {
        let m = compile(
            &parse("fn f(n) { let i = 0; while i < 10 { i = i + 1; } return i; }").unwrap(),
        )
        .unwrap();
        assert!(m
            .code
            .iter()
            .any(|o| matches!(o, Op::LocalNumJump(Cmp::Lt, ..))));
        assert!(m.code.iter().any(|o| matches!(o, Op::IncLocal(..))));
    }

    #[test]
    fn reports_undefined_names_with_hint() {
        let errs =
            compile(&parse("let health = 3;\nlet y = helth + 1;\nfoo();").unwrap()).unwrap_err();
        assert_eq!(errs.len(), 2);
        assert!(errs[0].msg.contains("did you mean 'health'"));
        assert_eq!(errs[0].line, 2);
    }

    #[test]
    fn checks_arity() {
        let errs = compile(&parse("fn f(a, b) { return a; } f(1);").unwrap()).unwrap_err();
        assert!(errs[0].msg.contains("expects 2"));
    }
}
