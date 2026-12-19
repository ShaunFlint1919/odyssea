//! `retro-cycles`: per-frame CPU cycle-budget estimator for a tiny original
//! structured assembly-like format.
//!
//! ```text
//! const ENEMIES 12
//! sub update_enemy
//!   ld a, [x]          ; operands containing '[' pay the indirect surcharge
//!   add a, 1
//! endsub
//! frame main
//!   loop ENEMIES
//!     call update_enemy
//!   endloop
//!   if 25              ; branch taken 25% of the time
//!     call spawn
//!   else
//!     nop
//!   endif
//! endframe
//! ```
//!
//! Costs come from a TOML table. Every frame block gets a best / average /
//! worst estimate computed bottom-up over the tree (loops multiply, branches
//! take min / probability-weighted mean / max, calls add the call+return
//! overhead), plus a seeded Monte-Carlo distribution (p50/p95, overrun
//! probability) and per-line hot spots weighted by expected execution count.

use crate::common::{parse_toml, Result, RetroError, Rng};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CostTable {
    pub budget: u64,
    #[serde(default)]
    pub loop_setup: u64,
    #[serde(default)]
    pub loop_overhead: u64,
    #[serde(default)]
    pub call: u64,
    #[serde(default)]
    pub ret: u64,
    #[serde(default)]
    pub branch: u64,
    #[serde(default)]
    pub indirect: u64,
    pub cost: HashMap<String, u64>,
}

pub fn load_costs(text: &str, what: &str) -> Result<CostTable> {
    parse_toml(what, text)
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Ins {
        line: usize,
        cost: u64,
    },
    Loop {
        line: usize,
        count: u64,
        body: Vec<Stmt>,
    },
    If {
        line: usize,
        pct: f64,
        then: Vec<Stmt>,
        other: Vec<Stmt>,
    },
    Call {
        line: usize,
        name: String,
    },
}

#[derive(Debug, Clone, Default)]
pub struct Program {
    pub subs: BTreeMap<String, Vec<Stmt>>,
    pub frames: Vec<(String, Vec<Stmt>)>,
}

fn perr(line: usize, msg: impl Into<String>) -> RetroError {
    RetroError::parse(format!("line {line}"), msg.into())
}

enum Open {
    Sub(String),
    Frame(String),
    Loop(usize, u64),
    If(usize, f64),
    Else(usize, f64, Vec<Stmt>),
}

pub fn parse(text: &str, costs: &CostTable) -> Result<Program> {
    let mut prog = Program::default();
    let mut consts: HashMap<String, u64> = HashMap::new();
    let mut stack: Vec<(Open, Vec<Stmt>)> = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let ln = i + 1;
        let line = raw.split(';').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let (kw, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        let kw = kw.to_ascii_lowercase();
        let number = |s: &str| -> Result<u64> {
            consts
                .get(s)
                .copied()
                .or_else(|| s.parse().ok())
                .ok_or_else(|| perr(ln, format!("'{s}' is not a number or const")))
        };
        let top_level = stack.is_empty();
        match kw.as_str() {
            "const" => {
                let mut p = rest.split_whitespace();
                let (Some(n), Some(v)) = (p.next(), p.next()) else {
                    return Err(perr(ln, "const NAME VALUE"));
                };
                let v = number(v)?;
                consts.insert(n.to_string(), v);
            }
            "sub" | "frame" if !top_level => {
                return Err(perr(ln, format!("'{kw}' must be at top level")))
            }
            "sub" => stack.push((Open::Sub(rest.to_string()), Vec::new())),
            "frame" => stack.push((Open::Frame(rest.to_string()), Vec::new())),
            "loop" => stack.push((Open::Loop(ln, number(rest)?), Vec::new())),
            "if" => {
                let pct: f64 = rest
                    .parse()
                    .map_err(|_| perr(ln, "if needs a percentage 0..100"))?;
                if !(0.0..=100.0).contains(&pct) {
                    return Err(perr(ln, "if percentage must be 0..100"));
                }
                stack.push((Open::If(ln, pct / 100.0), Vec::new()));
            }
            "else" => match stack.pop() {
                Some((Open::If(l, p), then)) => stack.push((Open::Else(l, p, then), Vec::new())),
                _ => return Err(perr(ln, "else without if")),
            },
            "endsub" | "endframe" | "endloop" | "endif" => {
                let Some((open, body)) = stack.pop() else {
                    return Err(perr(ln, format!("{kw} without opener")));
                };
                let stmt = match (kw.as_str(), open) {
                    ("endsub", Open::Sub(n)) => {
                        if prog.subs.insert(n.clone(), body).is_some() {
                            return Err(perr(ln, format!("sub '{n}' defined twice")));
                        }
                        None
                    }
                    ("endframe", Open::Frame(n)) => {
                        prog.frames.push((n, body));
                        None
                    }
                    ("endloop", Open::Loop(l, count)) => Some(Stmt::Loop {
                        line: l,
                        count,
                        body,
                    }),
                    ("endif", Open::If(l, pct)) => Some(Stmt::If {
                        line: l,
                        pct,
                        then: body,
                        other: Vec::new(),
                    }),
                    ("endif", Open::Else(l, pct, then)) => Some(Stmt::If {
                        line: l,
                        pct,
                        then,
                        other: body,
                    }),
                    _ => return Err(perr(ln, format!("mismatched {kw}"))),
                };
                if let Some(s) = stmt {
                    stack
                        .last_mut()
                        .ok_or_else(|| perr(ln, "block outside sub/frame"))?
                        .1
                        .push(s);
                }
            }
            _ => {
                let Some(cur) = stack.last_mut() else {
                    return Err(perr(ln, "instruction outside sub/frame"));
                };
                let stmt = if kw == "call" {
                    Stmt::Call {
                        line: ln,
                        name: rest.to_string(),
                    }
                } else {
                    let base = *costs.cost.get(&kw).ok_or_else(|| {
                        perr(ln, format!("unknown mnemonic '{kw}' (not in cost table)"))
                    })?;
                    let extra = if rest.contains('[') {
                        costs.indirect
                    } else {
                        0
                    };
                    Stmt::Ins {
                        line: ln,
                        cost: base + extra,
                    }
                };
                cur.1.push(stmt);
            }
        }
    }
    if let Some((open, _)) = stack.last() {
        let what = match open {
            Open::Sub(n) => format!("sub '{n}'"),
            Open::Frame(n) => format!("frame '{n}'"),
            Open::Loop(l, _) => format!("loop at line {l}"),
            Open::If(l, _) | Open::Else(l, _, _) => format!("if at line {l}"),
        };
        return Err(RetroError::parse(
            "program",
            format!("{what} is never closed"),
        ));
    }
    Ok(prog)
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Est {
    pub best: u64,
    pub avg: f64,
    pub worst: u64,
}

struct Ctx<'a> {
    prog: &'a Program,
    c: &'a CostTable,
    stack: Vec<String>,
    memo: HashMap<String, Est>,
}

impl Ctx<'_> {
    fn block(&mut self, b: &[Stmt]) -> Result<Est> {
        let mut e = Est::default();
        for s in b {
            let x = self.stmt(s)?;
            e.best += x.best;
            e.avg += x.avg;
            e.worst += x.worst;
        }
        Ok(e)
    }
    fn stmt(&mut self, s: &Stmt) -> Result<Est> {
        Ok(match s {
            Stmt::Ins { cost, .. } => Est {
                best: *cost,
                avg: *cost as f64,
                worst: *cost,
            },
            Stmt::Loop { count, body, .. } => {
                let b = self.block(body)?;
                let per = |v: u64| self.c.loop_setup + count * (self.c.loop_overhead + v);
                Est {
                    best: per(b.best),
                    avg: self.c.loop_setup as f64
                        + *count as f64 * (self.c.loop_overhead as f64 + b.avg),
                    worst: per(b.worst),
                }
            }
            Stmt::If {
                pct, then, other, ..
            } => {
                let (t, o) = (self.block(then)?, self.block(other)?);
                let br = self.c.branch;
                Est {
                    best: br + t.best.min(o.best),
                    avg: br as f64 + pct * t.avg + (1.0 - pct) * o.avg,
                    worst: br + t.worst.max(o.worst),
                }
            }
            Stmt::Call { name, line } => {
                let sub = self.sub(name, *line)?;
                let oh = self.c.call + self.c.ret;
                Est {
                    best: sub.best + oh,
                    avg: sub.avg + oh as f64,
                    worst: sub.worst + oh,
                }
            }
        })
    }
    fn sub(&mut self, name: &str, line: usize) -> Result<Est> {
        if let Some(e) = self.memo.get(name) {
            return Ok(*e);
        }
        if self.stack.iter().any(|s| s == name) {
            return Err(perr(
                line,
                format!(
                    "recursive call chain: {} -> {name}",
                    self.stack.join(" -> ")
                ),
            ));
        }
        let body = self
            .prog
            .subs
            .get(name)
            .ok_or_else(|| perr(line, format!("call to unknown sub '{name}'")))?;
        self.stack.push(name.to_string());
        let e = self.block(body)?;
        self.stack.pop();
        self.memo.insert(name.to_string(), e);
        Ok(e)
    }
}

/// Seeded sample of one execution's cost.
fn sample(prog: &Program, c: &CostTable, b: &[Stmt], rng: &mut Rng, depth: usize) -> u64 {
    if depth > 64 {
        return 0;
    }
    b.iter()
        .map(|s| match s {
            Stmt::Ins { cost, .. } => *cost,
            Stmt::Loop { count, body, .. } => {
                c.loop_setup
                    + (0..*count)
                        .map(|_| c.loop_overhead + sample(prog, c, body, rng, depth + 1))
                        .sum::<u64>()
            }
            Stmt::If {
                pct, then, other, ..
            } => {
                let taken = (rng.next_f32() as f64) < *pct;
                c.branch + sample(prog, c, if taken { then } else { other }, rng, depth + 1)
            }
            Stmt::Call { name, .. } => {
                c.call
                    + c.ret
                    + prog
                        .subs
                        .get(name)
                        .map(|s| sample(prog, c, s, rng, depth + 1))
                        .unwrap_or(0)
            }
        })
        .sum()
}

/// Expected cycles attributed to each source line.
fn hot(
    prog: &Program,
    c: &CostTable,
    b: &[Stmt],
    weight: f64,
    out: &mut BTreeMap<usize, f64>,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    for s in b {
        match s {
            Stmt::Ins { line, cost } => *out.entry(*line).or_default() += weight * *cost as f64,
            Stmt::Loop { line, count, body } => {
                *out.entry(*line).or_default() +=
                    weight * (c.loop_setup + count * c.loop_overhead) as f64;
                hot(prog, c, body, weight * *count as f64, out, depth + 1);
            }
            Stmt::If {
                line,
                pct,
                then,
                other,
            } => {
                *out.entry(*line).or_default() += weight * c.branch as f64;
                hot(prog, c, then, weight * pct, out, depth + 1);
                hot(prog, c, other, weight * (1.0 - pct), out, depth + 1);
            }
            Stmt::Call { line, name } => {
                *out.entry(*line).or_default() += weight * (c.call + c.ret) as f64;
                if let Some(sb) = prog.subs.get(name) {
                    hot(prog, c, sb, weight, out, depth + 1);
                }
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct FrameReport {
    pub name: String,
    pub estimate: Est,
    pub p50: u64,
    pub p95: u64,
    pub overrun_probability: f64,
    pub budget_use_worst: f64,
    pub over_budget: bool,
    pub hot_lines: Vec<(usize, f64)>,
}

pub fn analyse(
    prog: &Program,
    c: &CostTable,
    samples: usize,
    seed: u64,
    use_avg: bool,
) -> Result<Vec<FrameReport>> {
    if prog.frames.is_empty() {
        return Err(RetroError::invalid("no frame blocks found"));
    }
    let mut ctx = Ctx {
        prog,
        c,
        stack: Vec::new(),
        memo: HashMap::new(),
    };
    let mut rng = Rng::new(seed);
    let mut out = Vec::new();
    for (name, body) in &prog.frames {
        let est = ctx.block(body)?;
        let mut xs: Vec<u64> = (0..samples.max(1))
            .map(|_| sample(prog, c, body, &mut rng, 0))
            .collect();
        xs.sort_unstable();
        let pct = |p: f64| xs[((xs.len() - 1) as f64 * p).round() as usize];
        let overrun = xs.iter().filter(|x| **x > c.budget).count() as f64 / xs.len() as f64;
        let mut h = BTreeMap::new();
        hot(prog, c, body, 1.0, &mut h, 0);
        let mut hl: Vec<(usize, f64)> = h.into_iter().collect();
        hl.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        hl.truncate(5);
        let over = if use_avg {
            est.avg > c.budget as f64
        } else {
            est.worst > c.budget
        };
        out.push(FrameReport {
            name: name.clone(),
            estimate: est,
            p50: pct(0.5),
            p95: pct(0.95),
            overrun_probability: overrun,
            budget_use_worst: est.worst as f64 / c.budget.max(1) as f64,
            over_budget: over,
            hot_lines: hl,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn costs() -> CostTable {
        load_costs(
            "budget = 1000\nloop_setup = 2\nloop_overhead = 3\ncall = 6\nret = 6\nbranch = 2\nindirect = 2\n[cost]\nld = 2\nadd = 2\nnop = 1\n",
            "c",
        )
        .unwrap()
    }

    #[test]
    fn loops_branches_and_calls_compose() {
        let src = "const N 10\nsub s\n ld a, [x]\n add a, 1\nendsub\nframe f\n loop N\n  call s\n endloop\n if 50\n  nop\n else\n  add a,1\n endif\nendframe\n";
        let c = costs();
        let p = parse(src, &c).unwrap();
        let r = analyse(&p, &c, 200, 1, false).unwrap();
        // sub = 4 + 2 = 6; call = 18; loop = 2 + 10*(3+18) = 212; if = 2 + {1,2}
        assert_eq!(r[0].estimate.best, 215);
        assert_eq!(r[0].estimate.worst, 216);
        assert!((r[0].estimate.avg - 215.5).abs() < 1e-9);
        assert!(r[0].p50 >= 215 && r[0].p95 <= 216);
        assert!(!r[0].over_budget);
    }

    #[test]
    fn errors_are_reported() {
        let c = costs();
        assert!(parse("frame f\n jmp x\nendframe\n", &c).is_err());
        assert!(parse("frame f\n loop 3\n nop\nendframe\n", &c).is_err());
        let p = parse(
            "sub a\n call b\nendsub\nsub b\n call a\nendsub\nframe f\n call a\nendframe\n",
            &c,
        )
        .unwrap();
        let e = analyse(&p, &c, 1, 1, false).unwrap_err().to_string();
        assert!(e.contains("recursive"), "{e}");
    }

    #[test]
    fn over_budget_detected() {
        let c = costs();
        let p = parse("frame f\n loop 600\n nop\n endloop\nendframe\n", &c).unwrap();
        let r = analyse(&p, &c, 10, 1, false).unwrap();
        assert!(r[0].over_budget);
        assert_eq!(r[0].overrun_probability, 1.0);
    }
}
