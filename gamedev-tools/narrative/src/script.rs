//! Tidescript: a small branching-dialogue language and its compiler.
//!
//! ```text
//! // comment
//! var trust = 0 in 0..3        // integer variable clamped to a range
//! var has_key = false
//!
//! == harbor
//! @Wren: The lamp is dark again. #harbor_dark
//! The wind smells of brass.            // narration
//! ~ trust += 1, has_key = true         // assignments
//! ? has_key and trust >= 2 -> tower    // conditional goto
//! * [Ask Tessaly] -> tessaly
//! * [Climb] {has_key} -> tower ~ trust -= 1
//! -> END                               // (alternative to choices)
//! ```
//!
//! A knot must end in an unconditional `->` or offer at least one choice.

use crate::common::Diag;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

pub const END: &str = "END";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "e", rename_all = "snake_case")]
pub enum Expr {
    Lit {
        v: i64,
    },
    Var {
        name: String,
    },
    Not {
        x: Box<Expr>,
    },
    Neg {
        x: Box<Expr>,
    },
    Bin {
        op: BinOp,
        l: Box<Expr>,
        r: Box<Expr>,
    },
}

impl Expr {
    pub fn vars(&self, out: &mut Vec<String>) {
        match self {
            Expr::Lit { .. } => {}
            Expr::Var { name } => out.push(name.clone()),
            Expr::Not { x } | Expr::Neg { x } => x.vars(out),
            Expr::Bin { l, r, .. } => {
                l.vars(out);
                r.vars(out);
            }
        }
    }

    pub fn eval(&self, lookup: &dyn Fn(&str) -> i64) -> i64 {
        match self {
            Expr::Lit { v } => *v,
            Expr::Var { name } => lookup(name),
            Expr::Not { x } => (x.eval(lookup) == 0) as i64,
            Expr::Neg { x } => x.eval(lookup).saturating_neg(),
            Expr::Bin { op, l, r } => {
                let a = l.eval(lookup);
                match op {
                    BinOp::And => return (a != 0 && r.eval(lookup) != 0) as i64,
                    BinOp::Or => return (a != 0 || r.eval(lookup) != 0) as i64,
                    _ => {}
                }
                let b = r.eval(lookup);
                match op {
                    BinOp::Add => a.saturating_add(b),
                    BinOp::Sub => a.saturating_sub(b),
                    BinOp::Mul => a.saturating_mul(b),
                    BinOp::Eq => (a == b) as i64,
                    BinOp::Ne => (a != b) as i64,
                    BinOp::Lt => (a < b) as i64,
                    BinOp::Le => (a <= b) as i64,
                    BinOp::Gt => (a > b) as i64,
                    BinOp::Ge => (a >= b) as i64,
                    BinOp::And | BinOp::Or => unreachable!(),
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssignOp {
    Set,
    Add,
    Sub,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Assign {
    pub var: String,
    pub op: AssignOp,
    pub value: Expr,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Stmt {
    Say {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        speaker: Option<String>,
        text: String,
        line: usize,
    },
    Set {
        assigns: Vec<Assign>,
        line: usize,
    },
    Goto {
        target: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        cond: Option<Expr>,
        line: usize,
    },
    Choice {
        label: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        cond: Option<Expr>,
        target: String,
        effects: Vec<Assign>,
        line: usize,
    },
}

impl Stmt {
    pub fn line(&self) -> usize {
        match self {
            Stmt::Say { line, .. }
            | Stmt::Set { line, .. }
            | Stmt::Goto { line, .. }
            | Stmt::Choice { line, .. } => *line,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VarDecl {
    pub name: String,
    pub init: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Knot {
    pub name: String,
    pub line: usize,
    pub stmts: Vec<Stmt>,
}

/// Compiled story, the JSON interchange format consumed by `story-play` and `story-vo-coverage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Story {
    pub format: String,
    pub source: String,
    pub start: String,
    pub vars: Vec<VarDecl>,
    pub knots: Vec<Knot>,
}

impl Story {
    /// All spoken/narrated lines in source order: (knot, stmt).
    pub fn lines(&self) -> impl Iterator<Item = (&Knot, &Stmt)> {
        self.knots.iter().flat_map(|k| {
            k.stmts
                .iter()
                .filter(|s| matches!(s, Stmt::Say { .. }))
                .map(move |s| (k, s))
        })
    }
}

#[derive(Debug, Default)]
pub struct CompileOutput {
    pub story: Option<Story>,
    pub diags: Vec<Diag>,
}

// ---------------------------------------------------------------- expressions

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Int(i64),
    Op(&'static str),
}

fn tokenize(s: &str) -> Result<Vec<Tok>, String> {
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    const TWO: [&str; 6] = ["==", "!=", "<=", ">=", "&&", "||"];
    const ONE: [&str; 7] = ["<", ">", "+", "-", "*", "!", "("];
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() {
            let st = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            let t: String = chars[st..i].iter().collect();
            out.push(Tok::Int(
                t.parse().map_err(|_| format!("integer too large: {t}"))?,
            ));
        } else if c.is_alphabetic() || c == '_' {
            let st = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push(Tok::Ident(chars[st..i].iter().collect()));
        } else {
            let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
            if let Some(op) = TWO.iter().find(|o| **o == two) {
                out.push(Tok::Op(op));
                i += 2;
            } else if c == ')' {
                out.push(Tok::Op(")"));
                i += 1;
            } else if let Some(op) = ONE.iter().find(|o| o.starts_with(c)) {
                out.push(Tok::Op(op));
                i += 1;
            } else {
                return Err(format!("unexpected character '{c}' in expression"));
            }
        }
    }
    Ok(out)
}

struct ExprParser {
    toks: Vec<Tok>,
    pos: usize,
}

impl ExprParser {
    fn peek_op(&self, ops: &[&str]) -> Option<&'static str> {
        match self.toks.get(self.pos) {
            Some(Tok::Op(o)) if ops.contains(o) => Some(o),
            Some(Tok::Ident(w)) => {
                let mapped = match w.as_str() {
                    "and" => "&&",
                    "or" => "||",
                    "not" => "!",
                    _ => return None,
                };
                ops.contains(&mapped).then_some(mapped)
            }
            _ => None,
        }
    }
    fn binary(&mut self, level: usize) -> Result<Expr, String> {
        const LEVELS: [&[&str]; 5] = [
            &["||"],
            &["&&"],
            &["==", "!=", "<", "<=", ">", ">="],
            &["+", "-"],
            &["*"],
        ];
        if level == LEVELS.len() {
            return self.unary();
        }
        let mut l = self.binary(level + 1)?;
        while let Some(op) = self.peek_op(LEVELS[level]) {
            self.pos += 1;
            let r = self.binary(level + 1)?;
            let op = match op {
                "||" => BinOp::Or,
                "&&" => BinOp::And,
                "==" => BinOp::Eq,
                "!=" => BinOp::Ne,
                "<" => BinOp::Lt,
                "<=" => BinOp::Le,
                ">" => BinOp::Gt,
                ">=" => BinOp::Ge,
                "+" => BinOp::Add,
                "-" => BinOp::Sub,
                _ => BinOp::Mul,
            };
            l = Expr::Bin {
                op,
                l: Box::new(l),
                r: Box::new(r),
            };
        }
        Ok(l)
    }
    fn unary(&mut self) -> Result<Expr, String> {
        if self.peek_op(&["!"]).is_some() {
            self.pos += 1;
            return Ok(Expr::Not {
                x: Box::new(self.unary()?),
            });
        }
        if self.peek_op(&["-"]).is_some() {
            self.pos += 1;
            return Ok(Expr::Neg {
                x: Box::new(self.unary()?),
            });
        }
        match self.toks.get(self.pos).cloned() {
            Some(Tok::Int(v)) => {
                self.pos += 1;
                Ok(Expr::Lit { v })
            }
            Some(Tok::Ident(w)) => {
                self.pos += 1;
                Ok(match w.as_str() {
                    "true" => Expr::Lit { v: 1 },
                    "false" => Expr::Lit { v: 0 },
                    _ => Expr::Var { name: w },
                })
            }
            Some(Tok::Op("(")) => {
                self.pos += 1;
                let e = self.binary(0)?;
                if self.toks.get(self.pos) != Some(&Tok::Op(")")) {
                    return Err("expected ')'".into());
                }
                self.pos += 1;
                Ok(e)
            }
            Some(t) => Err(format!("unexpected token {t:?}")),
            None => Err("expected an expression".into()),
        }
    }
}

pub fn parse_expr(s: &str) -> Result<Expr, String> {
    let toks = tokenize(s)?;
    let mut p = ExprParser { toks, pos: 0 };
    let e = p.binary(0)?;
    if p.pos != p.toks.len() {
        return Err(format!("trailing tokens in expression '{}'", s.trim()));
    }
    Ok(e)
}

fn is_ident(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some(f) if f.is_alphabetic() || f == '_')
        && c.all(|ch| ch.is_alphanumeric() || ch == '_')
}

fn parse_assigns(s: &str) -> Result<Vec<Assign>, String> {
    let mut out = Vec::new();
    for part in s.split(',') {
        let part = part.trim();
        let (var, op, rhs) = if let Some((v, r)) = part.split_once("+=") {
            (v, AssignOp::Add, r)
        } else if let Some((v, r)) = part.split_once("-=") {
            (v, AssignOp::Sub, r)
        } else if let Some((v, r)) = part.split_once('=') {
            (v, AssignOp::Set, r)
        } else {
            return Err(format!("expected assignment, found '{part}'"));
        };
        let var = var.trim();
        if !is_ident(var) {
            return Err(format!("invalid variable name '{var}'"));
        }
        out.push(Assign {
            var: var.to_string(),
            op,
            value: parse_expr(rhs)?,
        });
    }
    Ok(out)
}

fn parse_target(s: &str) -> Result<String, String> {
    let t = s.trim();
    if is_ident(t) {
        Ok(t.to_string())
    } else {
        Err(format!("invalid goto target '{t}'"))
    }
}

/// `text #id` → (text, Some(id)).
fn split_tag(s: &str) -> (String, Option<String>) {
    let t = s.trim();
    if let Some(idx) = t.rfind(" #") {
        let tag = &t[idx + 2..];
        if !tag.is_empty()
            && tag
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
        {
            return (t[..idx].trim().to_string(), Some(tag.to_string()));
        }
    }
    (t.to_string(), None)
}

fn parse_choice(rest: &str) -> Result<(String, Option<Expr>, String, Vec<Assign>), String> {
    let rest = rest.trim();
    let rest = rest
        .strip_prefix('[')
        .ok_or("choice must start with [label]")?;
    let close = rest.find(']').ok_or("unterminated choice label")?;
    let label = rest[..close].trim().to_string();
    let mut rest = rest[close + 1..].trim();
    let mut cond = None;
    if let Some(r) = rest.strip_prefix('{') {
        let close = r.find('}').ok_or("unterminated {condition}")?;
        cond = Some(parse_expr(&r[..close])?);
        rest = r[close + 1..].trim();
    }
    let rest = rest.strip_prefix("->").ok_or("choice needs '-> target'")?;
    let (target, effects) = match rest.split_once('~') {
        Some((t, e)) => (parse_target(t)?, parse_assigns(e)?),
        None => (parse_target(rest)?, Vec::new()),
    };
    Ok((label, cond, target, effects))
}

fn parse_value(s: &str) -> Option<i64> {
    match s.trim() {
        "true" => Some(1),
        "false" => Some(0),
        t => t.parse().ok(),
    }
}

fn parse_var(rest: &str, line: usize) -> Result<VarDecl, String> {
    let (name, rhs) = rest.split_once('=').ok_or("expected 'var name = value'")?;
    let name = name.trim();
    if !is_ident(name) {
        return Err(format!("invalid variable name '{name}'"));
    }
    let (val, range) = match rhs.split_once(" in ") {
        Some((v, r)) => (v, Some(r)),
        None => (rhs, None),
    };
    let init = parse_value(val).ok_or_else(|| format!("invalid initial value '{}'", val.trim()))?;
    let (mut min, mut max) = (None, None);
    if let Some(r) = range {
        let (lo, hi) = r.split_once("..").ok_or("range must be 'lo..hi'")?;
        let lo = parse_value(lo).ok_or("invalid range start")?;
        let hi = parse_value(hi).ok_or("invalid range end")?;
        if lo > hi || init < lo || init > hi {
            return Err(format!("invalid range {lo}..{hi} for initial value {init}"));
        }
        min = Some(lo);
        max = Some(hi);
    }
    Ok(VarDecl {
        name: name.to_string(),
        init,
        min,
        max,
        line,
    })
}

fn strip_comment(l: &str) -> &str {
    match l.find("//") {
        Some(i) => &l[..i],
        None => l,
    }
}

// ---------------------------------------------------------------- compiler

/// Compile Tidescript source. `file` is used for diagnostics.
pub fn compile(src: &str, file: &str) -> CompileOutput {
    let mut diags = Vec::new();
    let mut vars: Vec<VarDecl> = Vec::new();
    let mut knots: Vec<Knot> = Vec::new();
    let err = |line: usize, code: &str, msg: String| Diag::error(code, msg).at(file, Some(line));

    for (i, raw) in src.lines().enumerate() {
        let line = i + 1;
        let l = strip_comment(raw).trim();
        if l.is_empty() {
            continue;
        }
        if let Some(rest) = l.strip_prefix("var ") {
            if !knots.is_empty() {
                diags.push(err(
                    line,
                    "S001",
                    "variable declarations must precede the first knot".into(),
                ));
            }
            match parse_var(rest, line) {
                Ok(v) => vars.push(v),
                Err(e) => diags.push(err(line, "S002", e)),
            }
            continue;
        }
        if let Some(rest) = l.strip_prefix("==") {
            let name = rest.trim().trim_end_matches('=').trim();
            if !is_ident(name) || name == END {
                diags.push(err(line, "S003", format!("invalid knot name '{name}'")));
            }
            knots.push(Knot {
                name: name.to_string(),
                line,
                stmts: Vec::new(),
            });
            continue;
        }
        let Some(knot) = knots.last_mut() else {
            diags.push(err(line, "S004", "statement outside of any knot".into()));
            continue;
        };
        let stmt = if let Some(rest) = l.strip_prefix('*') {
            parse_choice(rest).map(|(label, cond, target, effects)| Stmt::Choice {
                label,
                cond,
                target,
                effects,
                line,
            })
        } else if let Some(rest) = l.strip_prefix("->") {
            parse_target(rest).map(|target| Stmt::Goto {
                target,
                cond: None,
                line,
            })
        } else if let Some(rest) = l.strip_prefix('?') {
            match rest.rsplit_once("->") {
                Some((c, t)) => parse_expr(c).and_then(|cond| {
                    parse_target(t).map(|target| Stmt::Goto {
                        target,
                        cond: Some(cond),
                        line,
                    })
                }),
                None => Err("conditional goto needs '? cond -> target'".into()),
            }
        } else if let Some(rest) = l.strip_prefix('~') {
            parse_assigns(rest).map(|assigns| Stmt::Set { assigns, line })
        } else {
            let (speaker, body) = match l.strip_prefix('@').and_then(|r| r.split_once(':')) {
                Some((s, b)) => (Some(s.trim().to_string()), b),
                None => (None, l.strip_prefix('>').unwrap_or(l)),
            };
            let (text, id) = split_tag(body);
            let n = knot
                .stmts
                .iter()
                .filter(|s| matches!(s, Stmt::Say { .. }))
                .count()
                + 1;
            let id = id.unwrap_or_else(|| format!("{}.{n:02}", knot.name));
            Ok(Stmt::Say {
                id,
                speaker,
                text,
                line,
            })
        };
        match stmt {
            Ok(s) => knot.stmts.push(s),
            Err(e) => diags.push(err(line, "S005", e)),
        }
    }

    if knots.is_empty() {
        diags.push(Diag::error("S006", "script has no knots").at(file, None));
        return CompileOutput { story: None, diags };
    }
    diags.extend(check(&vars, &knots, file));
    let ok = !diags.iter().any(Diag::is_error);
    let story = ok.then(|| Story {
        format: "tidescript/1".into(),
        source: file.to_string(),
        start: knots[0].name.clone(),
        vars,
        knots,
    });
    CompileOutput { story, diags }
}

fn check(vars: &[VarDecl], knots: &[Knot], file: &str) -> Vec<Diag> {
    let mut d = Vec::new();
    let at = |diag: Diag, line: usize| diag.at(file, Some(line));
    let mut seen_vars = HashSet::new();
    for v in vars {
        if !seen_vars.insert(v.name.as_str()) {
            d.push(at(
                Diag::error("S010", format!("duplicate variable '{}'", v.name)),
                v.line,
            ));
        }
    }
    let mut knot_line: HashMap<&str, usize> = HashMap::new();
    for k in knots {
        if let Some(prev) = knot_line.insert(&k.name, k.line) {
            d.push(at(
                Diag::error(
                    "S011",
                    format!("duplicate knot '{}' (first defined on line {prev})", k.name),
                ),
                k.line,
            ));
        }
    }
    let mut ids: BTreeMap<&str, usize> = BTreeMap::new();
    let mut edges: HashMap<&str, Vec<&str>> = HashMap::new();
    for k in knots {
        let mut seen_choice = false;
        let mut terminated = false;
        let mut uncond_choice = false;
        let mut n_choices = 0;
        for s in &k.stmts {
            let line = s.line();
            if terminated {
                d.push(at(
                    Diag::warning(
                        "S020",
                        format!("unreachable statement in knot '{}' after goto", k.name),
                    ),
                    line,
                ));
            }
            if seen_choice && !matches!(s, Stmt::Choice { .. }) {
                d.push(at(
                    Diag::error("S021", "only choices may follow a choice"),
                    line,
                ));
            }
            let mut used = Vec::new();
            let check_target = |t: &str, d: &mut Vec<Diag>| {
                if t != END && !knot_line.contains_key(t) {
                    d.push(at(
                        Diag::error("S012", format!("unknown target '{t}'")),
                        line,
                    ));
                }
            };
            match s {
                Stmt::Say { id, .. } => {
                    if let Some(prev) = ids.insert(id, line) {
                        d.push(at(
                            Diag::error(
                                "S013",
                                format!("duplicate line id '{id}' (also line {prev})"),
                            ),
                            line,
                        ));
                    }
                }
                Stmt::Set { assigns, .. } => {
                    for a in assigns {
                        used.push(a.var.clone());
                        a.value.vars(&mut used);
                    }
                }
                Stmt::Goto { target, cond, .. } => {
                    check_target(target, &mut d);
                    edges.entry(k.name.as_str()).or_default().push(target);
                    match cond {
                        Some(c) => c.vars(&mut used),
                        None => terminated = true,
                    }
                }
                Stmt::Choice {
                    target,
                    cond,
                    effects,
                    ..
                } => {
                    seen_choice = true;
                    n_choices += 1;
                    check_target(target, &mut d);
                    edges.entry(k.name.as_str()).or_default().push(target);
                    match cond {
                        Some(c) => c.vars(&mut used),
                        None => uncond_choice = true,
                    }
                    for a in effects {
                        used.push(a.var.clone());
                        a.value.vars(&mut used);
                    }
                }
            }
            for v in used {
                if !seen_vars.contains(v.as_str()) {
                    d.push(at(
                        Diag::error("S014", format!("undeclared variable '{v}'")),
                        line,
                    ));
                }
            }
        }
        if !terminated && n_choices == 0 {
            let line = k.stmts.last().map_or(k.line, Stmt::line);
            d.push(at(
                Diag::error(
                    "S015",
                    format!(
                        "dead end: knot '{}' falls through without '-> END', a goto or choices",
                        k.name
                    ),
                ),
                line,
            ));
        }
        if n_choices > 0 && !uncond_choice && !terminated {
            d.push(at(
                Diag::warning(
                    "S022",
                    format!(
                        "every choice in knot '{}' is conditional: possible softlock",
                        k.name
                    ),
                ),
                k.line,
            ));
        }
    }
    // Reachability from the first knot.
    let mut reached: HashSet<&str> = HashSet::new();
    let mut q = VecDeque::from([knots[0].name.as_str()]);
    while let Some(k) = q.pop_front() {
        if reached.insert(k) {
            for t in edges.get(k).into_iter().flatten() {
                q.push_back(t);
            }
        }
    }
    for k in knots {
        if !reached.contains(k.name.as_str()) {
            d.push(at(
                Diag::error("S016", format!("unreachable knot '{}'", k.name)),
                k.line,
            ));
        }
    }
    d.sort_by_key(|x| x.line);
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = "var trust = 0 in 0..3\nvar key = false\n== a\n@Wren: Hi. #hello\n~ trust += 1\n* [Go] -> b ~ key = true\n* [Stay] {trust < 3} -> a\n== b\n? key and not (trust == 0) -> END\n-> a\n";

    #[test]
    fn compiles_valid_script() {
        let out = compile(OK, "t.tide");
        assert!(out.diags.iter().all(|d| !d.is_error()), "{:?}", out.diags);
        let s = out.story.unwrap();
        assert_eq!(s.start, "a");
        assert_eq!(s.vars[0].max, Some(3));
        assert_eq!(s.lines().count(), 1);
        let json = serde_json::to_string(&s).unwrap();
        let back: Story = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn reports_errors_with_lines() {
        let src = "var x = 0\n== a\n@A: hi\n* [x] -> nowhere\n* [y] {y > 1} -> a\n== b\nlost\n";
        let out = compile(src, "bad.tide");
        assert!(out.story.is_none());
        let codes: Vec<(String, Option<usize>)> =
            out.diags.iter().map(|d| (d.code.clone(), d.line)).collect();
        assert!(codes.contains(&("S012".into(), Some(4))));
        assert!(codes.contains(&("S014".into(), Some(5))));
        assert!(codes.contains(&("S015".into(), Some(7))));
        assert!(codes.contains(&("S016".into(), Some(6))));
    }

    #[test]
    fn expression_precedence() {
        let e = parse_expr("1 + 2 * 3 == 7 and not 0").unwrap();
        assert_eq!(e.eval(&|_| 0), 1);
        let e = parse_expr("-(2 - 5) > x || false").unwrap();
        assert_eq!(e.eval(&|_| 2), 1);
        assert!(parse_expr("1 +").is_err());
    }
}
