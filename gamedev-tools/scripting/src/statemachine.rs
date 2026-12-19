//! Declarative gameplay state machines: TOML → dense transition table with
//! formula guards/actions, static validation and deterministic simulation.

use crate::diag::{line_col, Diagnostic};
use crate::formula::{grid, Formula};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use toml::Spanned;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VarDef {
    #[serde(default)]
    pub init: f64,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransitionDef {
    pub event: Spanned<String>,
    pub target: Spanned<String>,
    pub guard: Option<Spanned<String>>,
    #[serde(default)]
    pub actions: Vec<Spanned<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StateDef {
    #[serde(default, rename = "final")]
    pub is_final: bool,
    #[serde(default)]
    pub on_enter: Vec<Spanned<String>>,
    #[serde(default)]
    pub on: Vec<TransitionDef>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MachineDef {
    pub name: String,
    pub initial: Spanned<String>,
    pub events: Vec<String>,
    #[serde(default)]
    pub vars: BTreeMap<String, VarDef>,
    pub states: BTreeMap<String, StateDef>,
}

/// A formula whose variable slots are remapped onto machine variables.
#[derive(Debug, Clone)]
pub struct Bound {
    pub formula: Formula,
    pub map: Vec<usize>,
}

impl Bound {
    fn eval(
        &self,
        vars: &[f64],
        scratch: &mut Vec<f64>,
        stack: &mut Vec<f64>,
    ) -> Result<f64, String> {
        scratch.clear();
        scratch.extend(self.map.iter().map(|&i| vars[i]));
        self.formula
            .eval_with(scratch, stack)
            .map_err(|e| e.to_string())
    }
}

#[derive(Debug, Clone)]
pub struct Transition {
    pub target: usize,
    pub guard: Option<Bound>,
    pub actions: Vec<(usize, Bound)>,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug)]
pub struct Machine {
    pub name: String,
    pub states: Vec<String>,
    pub finals: Vec<bool>,
    pub events: Vec<String>,
    pub vars: Vec<String>,
    pub init: Vec<f64>,
    pub ranges: Vec<(f64, f64)>,
    pub initial: usize,
    /// Source position of each state's table header.
    pub state_pos: Vec<(u32, u32)>,
    pub on_enter: Vec<Vec<(usize, Bound)>>,
    /// Dense table: `table[state * events + event]` → ordered transitions.
    pub table: Vec<Vec<Transition>>,
}

struct Ctx<'a> {
    file: &'a str,
    src: &'a str,
    diags: Vec<Diagnostic>,
}

impl Ctx<'_> {
    fn pos<T>(&self, s: &Spanned<T>) -> (u32, u32) {
        line_col(self.src, s.span().start)
    }
    fn err(&mut self, at: (u32, u32), code: &str, msg: String) {
        self.diags
            .push(Diagnostic::error(self.file, at.0, at.1, code, msg));
    }

    fn bind(&mut self, s: &Spanned<String>, vars: &[String]) -> Option<Bound> {
        let at = self.pos(s);
        let f = match Formula::parse(s.get_ref()) {
            Ok(f) => f,
            Err(e) => {
                self.err((at.0, at.1 + e.col), "formula", e.msg);
                return None;
            }
        };
        let mut map = Vec::new();
        for v in &f.vars {
            match vars.iter().position(|x| x == v) {
                Some(i) => map.push(i),
                None => {
                    self.err(
                        at,
                        "unknown-var",
                        format!("formula uses undeclared variable '{v}'"),
                    );
                    return None;
                }
            }
        }
        Some(Bound { formula: f, map })
    }

    fn action(&mut self, s: &Spanned<String>, vars: &[String]) -> Option<(usize, Bound)> {
        let at = self.pos(s);
        let Some((lhs, rhs)) = s.get_ref().split_once('=') else {
            self.err(at, "action", "action must look like `var = formula`".into());
            return None;
        };
        let Some(var) = vars.iter().position(|v| v == lhs.trim()) else {
            self.err(
                at,
                "unknown-var",
                format!("action assigns undeclared variable '{}'", lhs.trim()),
            );
            return None;
        };
        let rhs_spanned = Spanned::new(
            s.span().start + lhs.len() + 1..s.span().end,
            rhs.to_string(),
        );
        self.bind(&rhs_spanned, vars).map(|b| (var, b))
    }
}

/// Parse, compile and validate a machine. Returns the machine (if it could
/// be built) and all diagnostics.
pub fn compile(file: &str, src: &str) -> (Option<Machine>, Vec<Diagnostic>) {
    let def: MachineDef = match toml::from_str(src) {
        Ok(d) => d,
        Err(e) => {
            let (l, c) = e.span().map(|s| line_col(src, s.start)).unwrap_or((1, 1));
            return (
                None,
                vec![Diagnostic::error(
                    file,
                    l,
                    c,
                    "toml",
                    e.message().to_string(),
                )],
            );
        }
    };
    let mut cx = Ctx {
        file,
        src,
        diags: Vec::new(),
    };
    let states: Vec<String> = def.states.keys().cloned().collect();
    let vars: Vec<String> = def.vars.keys().cloned().collect();
    let ne = def.events.len();
    let initial = match states.iter().position(|s| s == def.initial.get_ref()) {
        Some(i) => i,
        None => {
            let at = cx.pos(&def.initial);
            cx.err(
                at,
                "unknown-state",
                format!("initial state '{}' is not defined", def.initial.get_ref()),
            );
            0
        }
    };
    let mut table = vec![Vec::new(); states.len() * ne];
    let mut on_enter = Vec::new();
    for (si, (sname, st)) in def.states.iter().enumerate() {
        on_enter.push(
            st.on_enter
                .iter()
                .filter_map(|a| cx.action(a, &vars))
                .collect(),
        );
        for t in &st.on {
            let at = cx.pos(&t.event);
            let Some(ei) = def.events.iter().position(|e| e == t.event.get_ref()) else {
                let hint =
                    crate::diag::suggest(t.event.get_ref(), def.events.iter().map(String::as_str))
                        .map(|h| format!(" (did you mean '{h}'?)"))
                        .unwrap_or_default();
                cx.err(
                    at,
                    "unknown-event",
                    format!(
                        "state '{sname}': event '{}' is not declared{hint}",
                        t.event.get_ref()
                    ),
                );
                continue;
            };
            let Some(target) = states.iter().position(|s| s == t.target.get_ref()) else {
                let tat = cx.pos(&t.target);
                cx.err(
                    tat,
                    "unknown-state",
                    format!(
                        "state '{sname}': target '{}' is not defined",
                        t.target.get_ref()
                    ),
                );
                continue;
            };
            let guard = match &t.guard {
                Some(g) => match cx.bind(g, &vars) {
                    Some(b) => Some(b),
                    None => continue,
                },
                None => None,
            };
            let actions = t
                .actions
                .iter()
                .filter_map(|a| cx.action(a, &vars))
                .collect();
            table[si * ne + ei].push(Transition {
                target,
                guard,
                actions,
                line: at.0,
                col: at.1,
            });
        }
    }
    let m = Machine {
        name: def.name,
        finals: def.states.values().map(|s| s.is_final).collect(),
        states,
        events: def.events,
        init: def.vars.values().map(|v| v.init).collect(),
        ranges: def
            .vars
            .values()
            .map(|v| {
                (
                    v.min.unwrap_or(v.init.min(0.0)),
                    v.max.unwrap_or(v.init.max(100.0)),
                )
            })
            .collect(),
        vars,
        initial,
        state_pos: def
            .states
            .keys()
            .map(|n| {
                src.find(&format!("states.{n}]"))
                    .map(|o| line_col(src, o))
                    .unwrap_or((1, 1))
            })
            .collect(),
        on_enter,
        table,
    };
    let mut diags = cx.diags;
    if diags.is_empty() {
        diags.extend(m.validate(file));
    }
    diags.sort_by_key(|d| (d.line, d.col));
    (Some(m), diags)
}

impl Machine {
    fn transitions(&self, s: usize, e: usize) -> &[Transition] {
        &self.table[s * self.events.len() + e]
    }

    /// Structural and semantic checks on a compiled machine.
    pub fn validate(&self, file: &str) -> Vec<Diagnostic> {
        let mut d = Vec::new();
        let ne = self.events.len();
        // Reachability (guards ignored: over-approximation).
        let mut seen = vec![false; self.states.len()];
        let mut q = VecDeque::from([self.initial]);
        seen[self.initial] = true;
        while let Some(s) = q.pop_front() {
            for e in 0..ne {
                for t in self.transitions(s, e) {
                    if !seen[t.target] {
                        seen[t.target] = true;
                        q.push_back(t.target);
                    }
                }
            }
        }
        for (i, s) in self.states.iter().enumerate() {
            let (sl, sc) = self.state_pos[i];
            if !seen[i] {
                d.push(Diagnostic::warning(
                    file,
                    sl,
                    sc,
                    "unreachable",
                    format!(
                        "state '{s}' can never be entered from '{}'",
                        self.states[self.initial]
                    ),
                ));
            }
            let outgoing: usize = (0..ne).map(|e| self.transitions(i, e).len()).sum();
            if self.finals[i] && outgoing > 0 {
                d.push(Diagnostic::warning(
                    file,
                    sl,
                    sc,
                    "final-exits",
                    format!("final state '{s}' has outgoing transitions"),
                ));
            }
            if !self.finals[i] && outgoing == 0 {
                d.push(Diagnostic::warning(
                    file,
                    sl,
                    sc,
                    "trap",
                    format!("state '{s}' has no way out and is not marked final"),
                ));
            }
            if self.finals[i] {
                continue;
            }
            let unhandled: Vec<&str> = (0..ne)
                .filter(|&e| self.transitions(i, e).is_empty())
                .map(|e| self.events[e].as_str())
                .collect();
            if !unhandled.is_empty() && outgoing > 0 {
                d.push(Diagnostic::new(
                    file,
                    sl,
                    sc,
                    crate::diag::Severity::Info,
                    "unhandled",
                    format!("state '{s}' ignores events {unhandled:?}"),
                ));
            }
            for e in 0..ne {
                let ts = self.transitions(i, e);
                for (a, ta) in ts.iter().enumerate() {
                    if let Some(g) = &ta.guard {
                        let ranges: Vec<(f64, f64)> =
                            g.map.iter().map(|&v| self.ranges[v]).collect();
                        let (iv, _) = g.formula.bounds(&ranges);
                        if iv.hi == 0.0 && iv.lo == 0.0 {
                            d.push(Diagnostic::warning(
                                file,
                                ta.line,
                                ta.col,
                                "dead-guard",
                                format!(
                                    "guard '{}' is never true over the declared ranges",
                                    g.formula.source
                                ),
                            ));
                        }
                    }
                    for tb in &ts[a + 1..] {
                        if ta.guard.is_none() {
                            d.push(Diagnostic::warning(file, tb.line, tb.col, "shadowed", format!("state '{s}', event '{}': transition is shadowed by an unguarded one at line {}", self.events[e], ta.line)));
                            continue;
                        }
                        if ta.target == tb.target {
                            continue;
                        }
                        if let Some(w) = self.overlap(ta, tb) {
                            d.push(Diagnostic::error(file, tb.line, tb.col, "nondeterministic", format!(
                                "state '{s}', event '{}': guards of transitions at lines {} and {} are both true when {w}",
                                self.events[e], ta.line, tb.line)));
                        }
                    }
                }
            }
        }
        d
    }

    /// Search the variable grid for a point where both guards hold.
    fn overlap(&self, a: &Transition, b: &Transition) -> Option<String> {
        let mut used: Vec<usize> = Vec::new();
        for t in [a, b] {
            if let Some(g) = &t.guard {
                for &v in &g.map {
                    if !used.contains(&v) {
                        used.push(v);
                    }
                }
            }
        }
        let per = match used.len() {
            0 | 1 => 201,
            2 => 61,
            3 => 21,
            _ => 9,
        };
        let axes: Vec<Vec<f64>> = used
            .iter()
            .map(|&v| {
                let (lo, hi) = self.ranges[v];
                let mut g = grid(lo, hi, ((hi - lo) / (per - 1) as f64).max(1e-9), per);
                // integers around the ends are where boundary bugs live
                for x in [lo.floor(), lo.ceil(), hi.floor(), (lo + hi) / 2.0] {
                    if x >= lo && x <= hi {
                        g.push(x);
                    }
                }
                g
            })
            .collect();
        let mut vars = self.init.clone();
        let (mut s1, mut s2) = (Vec::new(), Vec::new());
        let mut idx = vec![0usize; axes.len()];
        let truth = |t: &Transition, vars: &[f64], s1: &mut Vec<f64>, s2: &mut Vec<f64>| {
            t.guard
                .as_ref()
                .is_none_or(|g| g.eval(vars, s1, s2).map(|x| x != 0.0).unwrap_or(false))
        };
        for _ in 0..200_000 {
            for (k, &v) in used.iter().enumerate() {
                vars[v] = axes[k][idx[k]];
            }
            if truth(a, &vars, &mut s1, &mut s2) && truth(b, &vars, &mut s1, &mut s2) {
                let w: Vec<String> = used
                    .iter()
                    .map(|&v| format!("{}={}", self.vars[v], vars[v]))
                    .collect();
                return Some(if w.is_empty() {
                    "always".into()
                } else {
                    w.join(", ")
                });
            }
            let mut k = 0;
            loop {
                if k == axes.len() {
                    return None;
                }
                idx[k] += 1;
                if idx[k] < axes[k].len() {
                    break;
                }
                idx[k] = 0;
                k += 1;
            }
        }
        None
    }

    fn apply(
        &self,
        actions: &[(usize, Bound)],
        vars: &mut [f64],
        s1: &mut Vec<f64>,
        s2: &mut Vec<f64>,
    ) -> Result<(), String> {
        for (v, b) in actions {
            let x = b.eval(vars, s1, s2)?;
            let (lo, hi) = self.ranges[*v];
            vars[*v] = x.clamp(lo, hi);
        }
        Ok(())
    }

    /// Run an event sequence. Tokens are event names, `event*N` repeats, or
    /// `var=value` pokes. Returns the trace lines and the final state.
    pub fn simulate(&self, tokens: &[String]) -> Result<(Vec<SimStep>, usize, Vec<f64>), String> {
        let mut state = self.initial;
        let mut vars = self.init.clone();
        let (mut s1, mut s2) = (Vec::new(), Vec::new());
        self.apply(&self.on_enter[state], &mut vars, &mut s1, &mut s2)?;
        let mut trace = Vec::new();
        for tok in tokens {
            if let Some((name, val)) = tok.split_once('=') {
                let v = self
                    .vars
                    .iter()
                    .position(|x| x == name.trim())
                    .ok_or_else(|| format!("unknown variable '{name}'"))?;
                vars[v] = val
                    .trim()
                    .parse()
                    .map_err(|_| format!("bad value in '{tok}'"))?;
                continue;
            }
            let (ev, n) = match tok.split_once('*') {
                Some((e, n)) => (
                    e,
                    n.parse::<usize>()
                        .map_err(|_| format!("bad repeat in '{tok}'"))?,
                ),
                None => (tok.as_str(), 1),
            };
            let e = self
                .events
                .iter()
                .position(|x| x == ev)
                .ok_or_else(|| format!("unknown event '{ev}'"))?;
            for _ in 0..n.min(100_000) {
                let from = state;
                let mut fired = None;
                for t in self.transitions(state, e) {
                    let ok = match &t.guard {
                        Some(g) => g.eval(&vars, &mut s1, &mut s2)? != 0.0,
                        None => true,
                    };
                    if ok {
                        fired = Some(t);
                        break;
                    }
                }
                if let Some(t) = fired {
                    self.apply(&t.actions, &mut vars, &mut s1, &mut s2)?;
                    state = t.target;
                    if state != from {
                        self.apply(&self.on_enter[state], &mut vars, &mut s1, &mut s2)?;
                    }
                }
                trace.push(SimStep {
                    event: ev.to_string(),
                    from: self.states[from].clone(),
                    to: self.states[state].clone(),
                    fired: fired.is_some(),
                    vars: self
                        .vars
                        .iter()
                        .cloned()
                        .zip(vars.iter().copied())
                        .collect(),
                });
            }
        }
        Ok((trace, state, vars))
    }

    /// JSON view of the compiled table.
    pub fn to_json(&self) -> serde_json::Value {
        let ne = self.events.len();
        let rows: Vec<serde_json::Value> = (0..self.states.len())
            .map(|s| {
                let cells: serde_json::Map<String, serde_json::Value> = (0..ne)
                    .filter(|&e| !self.transitions(s, e).is_empty())
                    .map(|e| {
                        let ts: Vec<serde_json::Value> = self
                            .transitions(s, e)
                            .iter()
                            .map(|t| {
                                serde_json::json!({
                                    "target": t.target,
                                    "guard": t.guard.as_ref().map(|g| g.formula.source.clone()),
                                    "actions": t.actions.len(),
                                })
                            })
                            .collect();
                        (self.events[e].clone(), serde_json::Value::Array(ts))
                    })
                    .collect();
                serde_json::json!({"state": self.states[s], "final": self.finals[s], "on": cells})
            })
            .collect();
        serde_json::json!({"name": self.name, "initial": self.initial, "states": self.states, "events": self.events, "vars": self.vars, "table": rows})
    }
}

#[derive(Debug, Serialize)]
pub struct SimStep {
    pub event: String,
    pub from: String,
    pub to: String,
    pub fired: bool,
    pub vars: BTreeMap<String, f64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r#"
name = "door"
initial = "closed"
events = ["open", "close", "kick"]
[vars]
strength = { init = 5, min = 0, max = 20 }
dents = { init = 0, min = 0, max = 3 }
[states.closed]
on = [
  { event = "open", target = "opened" },
  { event = "kick", target = "broken", guard = "strength > 10" },
  { event = "kick", target = "closed", guard = "strength <= 10", actions = ["dents = dents + 1"] },
]
[states.opened]
on = [{ event = "close", target = "closed" }]
[states.broken]
final = true
"#;

    #[test]
    fn compiles_and_simulates() {
        let (m, d) = compile("door.toml", SRC);
        assert!(
            d.iter().all(|x| x.severity != crate::diag::Severity::Error),
            "{d:#?}"
        );
        let m = m.unwrap();
        let (trace, end, vars) = m
            .simulate(&["kick*2".into(), "strength=15".into(), "kick".into()])
            .unwrap();
        assert_eq!(trace.len(), 3);
        assert_eq!(m.states[end], "broken");
        assert_eq!(vars[m.vars.iter().position(|v| v == "dents").unwrap()], 2.0);
    }

    #[test]
    fn detects_overlapping_guards_and_bad_targets() {
        let bad = SRC.replace("strength <= 10", "strength >= 10");
        let (_, d) = compile("door.toml", &bad);
        let nd: Vec<_> = d.iter().filter(|x| x.code == "nondeterministic").collect();
        assert_eq!(nd.len(), 1, "{d:#?}");
        assert!(nd[0].message.contains("strength=10"));
        let bad = SRC.replace("target = \"opened\"", "target = \"opend\"");
        let (_, d) = compile("door.toml", &bad);
        assert_eq!(d[0].code, "unknown-state");
        assert_eq!(d[0].line, 10);
    }

    #[test]
    fn reports_unreachable_states() {
        let src = SRC.replace(
            "{ event = \"open\", target = \"opened\" }",
            "{ event = \"open\", target = \"closed\" }",
        );
        let (_, d) = compile("door.toml", &src);
        assert!(d
            .iter()
            .any(|x| x.code == "unreachable" && x.message.contains("opened")));
    }
}
