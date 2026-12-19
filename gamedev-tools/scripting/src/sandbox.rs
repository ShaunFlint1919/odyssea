//! Static mod-script policy checker: host-call capability allow-lists,
//! loops that can spin without yielding, recursion, constant-data limits.
//! Produces a capability manifest a mod loader can verify at install time.

use crate::diag::Diagnostic;
use crate::lang::ast::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    /// Host functions the mod may call; `prefix*` globs are allowed.
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    #[serde(default = "d_const")]
    pub max_constant_bytes: usize,
    #[serde(default = "d_list")]
    pub max_list_literal: usize,
    /// `while` loops must contain `yield` (or be provably finite).
    #[serde(default = "d_true")]
    pub require_yield_in_loops: bool,
    #[serde(default)]
    pub allow_recursion: bool,
    #[serde(default = "d_iters")]
    pub max_for_iterations: f64,
    #[serde(default = "d_nest")]
    pub max_loop_nesting: usize,
}

fn d_const() -> usize {
    16 * 1024
}
fn d_list() -> usize {
    256
}
fn d_true() -> bool {
    true
}
fn d_iters() -> f64 {
    100_000.0
}
fn d_nest() -> usize {
    3
}

impl Default for Policy {
    fn default() -> Self {
        toml::from_str("").expect("defaults")
    }
}

impl Policy {
    pub fn allows(&self, host: &str) -> bool {
        self.allowed_hosts
            .iter()
            .any(|p| match p.strip_suffix('*') {
                Some(prefix) => host.starts_with(prefix),
                None => p == host,
            })
    }
}

#[derive(Debug, Default, Serialize)]
pub struct Manifest {
    pub script: String,
    pub verdict: String,
    pub capabilities: Vec<String>,
    pub host_calls: BTreeMap<String, usize>,
    pub functions: Vec<String>,
    pub recursive: Vec<String>,
    pub while_loops: usize,
    pub for_loops: usize,
    pub yields: usize,
    pub max_loop_nesting: usize,
    pub constant_bytes: usize,
    pub largest_list_literal: usize,
}

struct Walker<'a> {
    file: &'a str,
    policy: &'a Policy,
    diags: Vec<Diagnostic>,
    m: Manifest,
    calls: HashMap<String, BTreeSet<String>>,
    current_fn: String,
    nesting: usize,
}

/// Analyse a parsed script against `policy`.
pub fn analyse(file: &str, prog: &Program, policy: &Policy) -> (Manifest, Vec<Diagnostic>) {
    let mut w = Walker {
        file,
        policy,
        diags: Vec::new(),
        m: Manifest {
            script: file.into(),
            ..Default::default()
        },
        calls: HashMap::new(),
        current_fn: "<main>".into(),
        nesting: 0,
    };
    w.m.functions = prog.functions().map(|f| f.name.clone()).collect();
    for s in &prog.stmts {
        if let StmtKind::Fn(f) = &s.kind {
            w.current_fn = f.name.clone();
            w.block(&f.body);
            w.current_fn = "<main>".into();
        } else {
            w.stmt(s);
        }
    }
    // Recursion: strongly connected components of the call graph.
    let rec = recursive_functions(&w.m.functions, &w.calls);
    for f in &rec {
        let decl = prog.functions().find(|d| &d.name == f).unwrap();
        if !policy.allow_recursion {
            w.diags.push(Diagnostic::error(
                file,
                decl.span.line,
                decl.span.col,
                "recursion",
                format!(
                    "function '{f}' is (mutually) recursive; recursion is not allowed for mods"
                ),
            ));
        }
    }
    w.m.recursive = rec;
    if w.m.constant_bytes > policy.max_constant_bytes {
        w.diags.push(Diagnostic::error(
            file,
            1,
            1,
            "constant-data",
            format!(
                "{} bytes of constant data exceed the limit of {}",
                w.m.constant_bytes, policy.max_constant_bytes
            ),
        ));
    }
    w.m.capabilities = w.m.host_calls.keys().cloned().collect();
    w.diags.sort_by_key(|d| (d.line, d.col));
    let failed = w
        .diags
        .iter()
        .any(|d| d.severity == crate::diag::Severity::Error);
    w.m.verdict = if failed { "reject" } else { "accept" }.into();
    (w.m, w.diags)
}

fn recursive_functions(funcs: &[String], calls: &HashMap<String, BTreeSet<String>>) -> Vec<String> {
    // A function is recursive if it can reach itself. Call graphs of mods are
    // small, so a DFS per function (O(V·E)) is simpler than Tarjan.
    let mut out = Vec::new();
    for f in funcs {
        let mut stack: Vec<&str> = calls
            .get(f)
            .map(|s| s.iter().map(String::as_str).collect())
            .unwrap_or_default();
        let mut seen = BTreeSet::new();
        while let Some(g) = stack.pop() {
            if g == f {
                out.push(f.clone());
                break;
            }
            if seen.insert(g) {
                if let Some(n) = calls.get(g) {
                    stack.extend(n.iter().map(String::as_str));
                }
            }
        }
    }
    out
}

fn contains_yield(b: &[Stmt]) -> bool {
    let mut found = false;
    walk_stmts(b, &mut |s| found |= matches!(s.kind, StmtKind::Yield));
    found
}

fn contains_break(b: &[Stmt]) -> bool {
    // Only breaks belonging to this loop (not nested loops) count.
    b.iter().any(|s| match &s.kind {
        StmtKind::Break | StmtKind::Return(_) => true,
        StmtKind::If { then, els, .. } => {
            contains_break(then) || els.as_deref().is_some_and(contains_break)
        }
        _ => false,
    })
}

impl Walker<'_> {
    fn block(&mut self, b: &[Stmt]) {
        for s in b {
            self.stmt(s);
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        for e in s.exprs() {
            self.expr(e);
        }
        let (l, c) = (s.span.line, s.span.col);
        match &s.kind {
            StmtKind::While { cond, body } => {
                self.m.while_loops += 1;
                let yields = contains_yield(body);
                if cond.const_truthiness() == Some(true) && !yields && !contains_break(body) {
                    self.diags.push(Diagnostic::error(
                        self.file,
                        l,
                        c,
                        "infinite-loop",
                        "`while true` loop with no break, return or yield never terminates",
                    ));
                } else if !yields && self.policy.require_yield_in_loops {
                    self.diags.push(Diagnostic::error(self.file, l, c, "loop-without-yield", "while loop has no `yield`; long iterations would stall the frame (use `for` with constant bounds or add `yield`)"));
                }
                self.nested(body, l, c);
            }
            StmtKind::For { from, to, body, .. } => {
                self.m.for_loops += 1;
                if let (ExprKind::Num(a), ExprKind::Num(b)) = (&from.kind, &to.kind) {
                    if b - a > self.policy.max_for_iterations && !contains_yield(body) {
                        self.diags.push(Diagnostic::error(
                            self.file,
                            l,
                            c,
                            "loop-too-long",
                            format!(
                                "for loop runs {} iterations without yielding (limit {})",
                                b - a,
                                self.policy.max_for_iterations
                            ),
                        ));
                    }
                }
                self.nested(body, l, c);
            }
            StmtKind::Yield => self.m.yields += 1,
            _ => {
                for b in s.blocks() {
                    self.block(b);
                }
            }
        }
    }

    fn nested(&mut self, body: &[Stmt], l: u32, c: u32) {
        self.nesting += 1;
        self.m.max_loop_nesting = self.m.max_loop_nesting.max(self.nesting);
        if self.nesting == self.policy.max_loop_nesting + 1 {
            self.diags.push(Diagnostic::error(
                self.file,
                l,
                c,
                "loop-nesting",
                format!("loops nested deeper than {}", self.policy.max_loop_nesting),
            ));
        }
        self.block(body);
        self.nesting -= 1;
    }

    fn expr(&mut self, e: &Expr) {
        e.walk(&mut |x| match &x.kind {
            ExprKind::HostCall(name, _) => {
                *self.m.host_calls.entry(name.clone()).or_default() += 1;
                if !self.policy.allows(name) {
                    self.diags.push(Diagnostic::error(
                        self.file,
                        x.span.line,
                        x.span.col,
                        "forbidden-host",
                        format!("host.{name} is not in the mod's allowed capabilities"),
                    ));
                }
            }
            ExprKind::Call(name, _) => {
                self.calls
                    .entry(self.current_fn.clone())
                    .or_default()
                    .insert(name.clone());
            }
            ExprKind::Str(s) => self.m.constant_bytes += s.len(),
            ExprKind::Num(_) => self.m.constant_bytes += 8,
            ExprKind::List(xs) => {
                self.m.largest_list_literal = self.m.largest_list_literal.max(xs.len());
                if xs.len() > self.policy.max_list_literal {
                    self.diags.push(Diagnostic::error(
                        self.file,
                        x.span.line,
                        x.span.col,
                        "constant-data",
                        format!(
                            "list literal with {} elements exceeds limit {}",
                            xs.len(),
                            self.policy.max_list_literal
                        ),
                    ));
                }
            }
            _ => {}
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::parser::parse;

    fn policy() -> Policy {
        toml::from_str("allowed_hosts = [\"log\", \"ui_*\"]\nmax_list_literal = 3").unwrap()
    }

    #[test]
    fn flags_forbidden_hosts_and_loops() {
        let p = parse("host.log(1);\nhost.ui_toast(\"x\");\nhost.delete_save();\nwhile true { }\nlet i = 0; while i < 3 { i += 1; yield; }").unwrap();
        let (m, d) = analyse("m.scr", &p, &policy());
        let codes: Vec<&str> = d.iter().map(|x| x.code.as_str()).collect();
        assert_eq!(codes, vec!["forbidden-host", "infinite-loop"]);
        assert_eq!(d[0].line, 3);
        assert_eq!(m.capabilities, vec!["delete_save", "log", "ui_toast"]);
        assert_eq!(m.verdict, "reject");
    }

    #[test]
    fn detects_mutual_recursion_and_big_literals() {
        let p = parse(
            "fn a(n) { return b(n); }\nfn b(n) { return a(n); }\nfn c() { return [1,2,3,4]; }",
        )
        .unwrap();
        let (m, d) = analyse("m.scr", &p, &policy());
        assert_eq!(m.recursive, vec!["a", "b"]);
        assert_eq!(d.iter().filter(|x| x.code == "recursion").count(), 2);
        assert!(d.iter().any(|x| x.code == "constant-data"));
    }

    #[test]
    fn accepts_clean_mods() {
        let p = parse("for i in 0..10 { host.log(i); }").unwrap();
        let (m, d) = analyse("m.scr", &p, &policy());
        assert!(d.is_empty());
        assert_eq!(m.verdict, "accept");
    }
}
