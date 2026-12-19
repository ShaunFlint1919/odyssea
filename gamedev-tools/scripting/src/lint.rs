//! Style and correctness linter for `scr` scripts with autofix for the
//! mechanical cases (unreachable code, self-assignment, unused pure `let`).

use crate::diag::{Diagnostic, Severity};
use crate::lang::ast::*;
use std::collections::{HashMap, HashSet};

/// A byte-range deletion that fixes a finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Fix {
    pub start: usize,
    pub end: usize,
}

struct Decl {
    name: String,
    span: Span,
    stmt: Option<Span>,
    pure_init: bool,
    read: bool,
    is_param: bool,
}

struct Linter<'a> {
    file: &'a str,
    diags: Vec<Diagnostic>,
    fixes: Vec<Fix>,
    decls: Vec<Decl>,
    scopes: Vec<Vec<usize>>,
    globals: HashMap<String, usize>,
    called: HashSet<String>,
}

/// Lint a program. Returns findings and the fixes for the fixable ones.
pub fn lint(file: &str, prog: &Program) -> (Vec<Diagnostic>, Vec<Fix>) {
    let mut l = Linter {
        file,
        diags: Vec::new(),
        fixes: Vec::new(),
        decls: Vec::new(),
        scopes: vec![Vec::new()],
        globals: HashMap::new(),
        called: HashSet::new(),
    };
    // Globals are visible everywhere, including functions declared earlier.
    for s in &prog.stmts {
        if let StmtKind::Let {
            name,
            name_span,
            init,
        } = &s.kind
        {
            if let Some(&prev) = l.globals.get(name) {
                let p = l.decls[prev].span;
                l.warn(
                    *name_span,
                    "redeclared",
                    format!("global '{name}' is already declared at line {}", p.line),
                );
                continue;
            }
            let id = l.decls.len();
            l.decls.push(Decl {
                name: name.clone(),
                span: *name_span,
                stmt: Some(s.span),
                pure_init: init.is_pure(),
                read: false,
                is_param: false,
            });
            l.globals.insert(name.clone(), id);
        }
    }
    let top: Vec<&Stmt> = prog
        .stmts
        .iter()
        .filter(|s| !matches!(s.kind, StmtKind::Fn(_)))
        .collect();
    l.block_refs(&top, true);
    for f in prog.functions() {
        l.scopes = vec![Vec::new()];
        for (p, sp) in &f.params {
            l.declare(p, *sp, None, true, true);
        }
        l.block(&f.body);
        l.close_scope();
    }
    for f in prog.functions() {
        if !l.called.contains(&f.name) && !f.name.starts_with("on_") && f.name != "main" {
            l.warn(
                f.span,
                "unused-function",
                format!(
                    "function '{}' is never called (prefix with on_ if the host calls it)",
                    f.name
                ),
            );
        }
    }
    // Unused globals.
    let mut unused: Vec<(Span, String, Option<Span>, bool)> = l
        .globals
        .values()
        .map(|&i| &l.decls[i])
        .filter(|d| !d.read && !d.name.starts_with('_'))
        .map(|d| (d.span, d.name.clone(), d.stmt, d.pure_init))
        .collect();
    unused.sort_by_key(|u| u.0.start);
    for (span, name, stmt, pure) in unused {
        l.warn(
            span,
            "unused-variable",
            format!("variable '{name}' is never read"),
        );
        if pure {
            if let Some(s) = stmt {
                l.fixes.push(Fix {
                    start: s.start as usize,
                    end: s.end as usize,
                });
            }
        }
    }
    l.diags.sort_by_key(|d| (d.line, d.col));
    l.fixes.sort();
    l.fixes.dedup();
    (l.diags, l.fixes)
}

impl Linter<'_> {
    fn warn(&mut self, at: Span, code: &str, msg: String) {
        self.diags
            .push(Diagnostic::warning(self.file, at.line, at.col, code, msg));
    }

    fn lookup(&self, name: &str) -> Option<usize> {
        for sc in self.scopes.iter().rev() {
            if let Some(&id) = sc.iter().rev().find(|&&id| self.decls[id].name == name) {
                return Some(id);
            }
        }
        self.globals.get(name).copied()
    }

    fn declare(
        &mut self,
        name: &str,
        span: Span,
        stmt: Option<Span>,
        pure_init: bool,
        is_param: bool,
    ) {
        if let Some(prev) = self.lookup(name) {
            let p = self.decls[prev].span;
            let same_scope = self.scopes.last().unwrap().contains(&prev);
            let (code, what) = if same_scope {
                ("redeclared", "redeclares")
            } else {
                ("shadowing", "shadows")
            };
            self.warn(
                span,
                code,
                format!("'{name}' {what} a variable declared at line {}", p.line),
            );
        }
        let id = self.decls.len();
        self.decls.push(Decl {
            name: name.into(),
            span,
            stmt,
            pure_init,
            read: false,
            is_param,
        });
        self.scopes.last_mut().unwrap().push(id);
    }

    fn close_scope(&mut self) {
        let ids = self.scopes.pop().unwrap_or_default();
        for id in ids {
            let d = &self.decls[id];
            if d.read || d.name.starts_with('_') || d.name.starts_with(' ') {
                continue;
            }
            let (span, name, stmt, pure, is_param) =
                (d.span, d.name.clone(), d.stmt, d.pure_init, d.is_param);
            if is_param {
                self.warn(
                    span,
                    "unused-parameter",
                    format!("parameter '{name}' is never read (prefix with _ to silence)"),
                );
            } else {
                self.warn(
                    span,
                    "unused-variable",
                    format!("variable '{name}' is never read"),
                );
                if let (true, Some(s)) = (pure, stmt) {
                    self.fixes.push(Fix {
                        start: s.start as usize,
                        end: s.end as usize,
                    });
                }
            }
        }
    }

    fn block(&mut self, b: &[Stmt]) {
        self.scopes.push(Vec::new());
        let refs: Vec<&Stmt> = b.iter().collect();
        self.block_refs(&refs, false);
        self.close_scope();
    }

    fn block_refs(&mut self, b: &[&Stmt], top: bool) {
        for (i, s) in b.iter().enumerate() {
            self.stmt(s, top);
            if s.diverges() && i + 1 < b.len() {
                let first = b[i + 1];
                let last = b[b.len() - 1];
                self.warn(
                    first.span,
                    "unreachable",
                    "code after return/break/continue never runs".into(),
                );
                self.fixes.push(Fix {
                    start: first.span.start as usize,
                    end: last.span.end as usize,
                });
                break;
            }
        }
    }

    fn expr(&mut self, e: &Expr) {
        let mut reads = Vec::new();
        let mut calls = Vec::new();
        e.walk(&mut |x| match &x.kind {
            ExprKind::Var(n) => reads.push(n.clone()),
            ExprKind::Call(n, _) => calls.push(n.clone()),
            _ => {}
        });
        for n in reads {
            if let Some(id) = self.lookup(&n) {
                self.decls[id].read = true;
            }
        }
        self.called.extend(calls);
    }

    fn cond(&mut self, c: &Expr, is_while: bool) {
        let constant = c.const_truthiness().or_else(|| match &c.kind {
            ExprKind::Binary(op, a, b) if op.is_comparison() => match (&a.kind, &b.kind) {
                (ExprKind::Num(_), ExprKind::Num(_)) | (ExprKind::Str(_), ExprKind::Str(_)) => {
                    Some(true)
                }
                _ => None,
            },
            _ => None,
        });
        match constant {
            Some(true) if is_while && matches!(c.kind, ExprKind::Bool(true)) => {}
            Some(v) => self.warn(
                c.span,
                "constant-condition",
                format!(
                    "condition is always {}",
                    if matches!(c.kind, ExprKind::Binary(..)) {
                        "the same".to_string()
                    } else {
                        v.to_string()
                    }
                ),
            ),
            None => {}
        }
    }

    fn stmt(&mut self, s: &Stmt, top: bool) {
        match &s.kind {
            StmtKind::Let {
                name,
                name_span,
                init,
            } => {
                self.expr(init);
                if !top {
                    self.declare(name, *name_span, Some(s.span), init.is_pure(), false);
                }
            }
            StmtKind::Assign { name, value } => {
                if matches!(&value.kind, ExprKind::Var(v) if v == name) {
                    self.warn(
                        s.span,
                        "self-assign",
                        format!("'{name}' is assigned to itself"),
                    );
                    self.fixes.push(Fix {
                        start: s.span.start as usize,
                        end: s.span.end as usize,
                    });
                    return;
                }
                self.expr(value);
                if self.lookup(name).is_none() {
                    self.warn(
                        s.span,
                        "undeclared",
                        format!("assignment to undeclared variable '{name}'"),
                    );
                }
            }
            StmtKind::If { cond, then, els } => {
                self.expr(cond);
                self.cond(cond, false);
                if then.is_empty() {
                    self.diags.push(Diagnostic::new(
                        self.file,
                        s.span.line,
                        s.span.col,
                        Severity::Info,
                        "empty-block",
                        "if body is empty",
                    ));
                }
                self.block(then);
                if let Some(e) = els {
                    self.block(e);
                }
            }
            StmtKind::While { cond, body } => {
                self.expr(cond);
                self.cond(cond, true);
                self.block(body);
            }
            StmtKind::For {
                var,
                var_span,
                from,
                to,
                body,
            } => {
                self.expr(from);
                self.expr(to);
                self.scopes.push(Vec::new());
                self.declare(var, *var_span, None, false, false);
                // A loop counter nobody reads is idiomatic: mark it read.
                let id = self.decls.len() - 1;
                self.decls[id].read = true;
                self.block(body);
                self.close_scope();
            }
            StmtKind::Fn(_) => {}
            _ => {
                for e in s.exprs() {
                    self.expr(e);
                }
            }
        }
    }
}

/// Apply deletion fixes to `src`, also removing lines left blank.
pub fn apply_fixes(src: &str, fixes: &[Fix]) -> String {
    let b = src.as_bytes();
    let mut ranges: Vec<(usize, usize)> = fixes
        .iter()
        .map(|f| {
            let (mut s, mut e) = (f.start.min(b.len()), f.end.min(b.len()));
            let mut ls = s;
            while ls > 0 && (b[ls - 1] == b' ' || b[ls - 1] == b'\t') {
                ls -= 1;
            }
            let mut le = e;
            while le < b.len() && (b[le] == b' ' || b[le] == b'\t' || b[le] == b'\r') {
                le += 1;
            }
            if (ls == 0 || b[ls - 1] == b'\n') && (le == b.len() || b[le] == b'\n') {
                s = ls;
                e = (le + 1).min(b.len());
            }
            (s, e)
        })
        .collect();
    ranges.sort();
    let mut out = String::with_capacity(src.len());
    let mut pos = 0;
    for (s, e) in ranges {
        if s < pos {
            pos = pos.max(e); // overlapping fix: already removed
            continue;
        }
        out.push_str(&src[pos..s]);
        pos = e;
    }
    out.push_str(&src[pos.min(src.len())..]);
    out
}

/// Repeatedly lint and fix until no fix applies (removing an unused `let`
/// can make another variable unused). Returns the fixed source.
pub fn fix_to_fixpoint(src: &str, file: &str) -> Result<String, String> {
    let mut cur = src.to_string();
    for _ in 0..8 {
        let prog = crate::lang::parser::parse(&cur).map_err(|e| e.to_string())?;
        let (_, fixes) = lint(file, &prog);
        if fixes.is_empty() {
            break;
        }
        cur = apply_fixes(&cur, &fixes);
    }
    crate::lang::parser::parse(&cur).map_err(|e| format!("autofix produced invalid code: {e}"))?;
    Ok(cur)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::parser::parse;

    fn codes(src: &str) -> Vec<String> {
        let (d, _) = lint("t.scr", &parse(src).unwrap());
        d.into_iter().map(|d| d.code).collect()
    }

    #[test]
    fn finds_common_problems() {
        let src = "let g = 1;\nfn on_tick(dt) {\n  let x = 2;\n  if true { return g; }\n  let g = 3;\n  return g;\n  g = 4;\n}\nfn helper() { }\n";
        let c = codes(src);
        for want in [
            "unused-parameter",
            "unused-variable",
            "constant-condition",
            "shadowing",
            "unreachable",
            "unused-function",
        ] {
            assert!(c.contains(&want.to_string()), "missing {want}: {c:?}");
        }
    }

    #[test]
    fn autofix_removes_dead_code_to_fixpoint() {
        let src = "fn on_hit(dmg) {\n    let a = 1;\n    let b = a + 1;\n    dmg = dmg;\n    return dmg;\n    host.log(\"never\");\n}\n";
        let fixed = fix_to_fixpoint(src, "t.scr").unwrap();
        assert_eq!(fixed, "fn on_hit(dmg) {\n    return dmg;\n}\n");
        assert!(codes(&fixed).is_empty());
    }
}
