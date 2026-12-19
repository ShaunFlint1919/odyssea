//! Animation state-machine linter: reachability, dead ends, parameter
//! typing, contradictory conditions, shadowed transitions and blend times.

use crate::common::Report;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ParamType {
    Float,
    Int,
    Bool,
    Trigger,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Parameter {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: ParamType,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct State {
    pub name: String,
    #[serde(default)]
    pub clip: Option<String>,
    #[serde(default, rename = "loop")]
    pub looping: bool,
    /// Clip duration in seconds (enables blend-time checks).
    #[serde(default)]
    pub duration: Option<f64>,
    /// Terminal states are allowed to have no exits.
    #[serde(default)]
    pub terminal: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Condition {
    pub param: String,
    #[serde(default = "default_op")]
    pub op: String,
    #[serde(default)]
    pub value: serde_json::Value,
}

fn default_op() -> String {
    "set".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Transition {
    /// Source state, or "*" for any-state transitions.
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub conditions: Vec<Condition>,
    #[serde(default)]
    pub blend: f64,
    /// Normalized exit time in [0, 1]; transition waits for it.
    #[serde(default)]
    pub exit_time: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateMachine {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub parameters: Vec<Parameter>,
    pub entry: String,
    pub states: Vec<State>,
    #[serde(default)]
    pub transitions: Vec<Transition>,
}

/// Interval of allowed values for a numeric parameter: (lo, lo_incl, hi, hi_incl).
#[derive(Debug, Clone, Copy)]
struct Interval {
    lo: f64,
    lo_in: bool,
    hi: f64,
    hi_in: bool,
}

impl Interval {
    const ALL: Interval = Interval {
        lo: f64::NEG_INFINITY,
        lo_in: false,
        hi: f64::INFINITY,
        hi_in: false,
    };
    fn restrict(&mut self, op: &str, v: f64) -> bool {
        match op {
            ">" | ">=" => {
                let inc = op == ">=";
                if v > self.lo || (v == self.lo && !inc) {
                    self.lo = v;
                    self.lo_in = inc;
                }
            }
            "<" | "<=" => {
                let inc = op == "<=";
                if v < self.hi || (v == self.hi && !inc) {
                    self.hi = v;
                    self.hi_in = inc;
                }
            }
            "==" => {
                if self.contains(v) {
                    *self = Interval {
                        lo: v,
                        lo_in: true,
                        hi: v,
                        hi_in: true,
                    };
                } else {
                    self.lo = 1.0;
                    self.hi = 0.0;
                }
            }
            _ => return false,
        }
        true
    }
    fn contains(&self, v: f64) -> bool {
        (v > self.lo || (self.lo_in && v == self.lo))
            && (v < self.hi || (self.hi_in && v == self.hi))
    }
    fn is_empty(&self) -> bool {
        self.lo > self.hi || (self.lo == self.hi && !(self.lo_in && self.hi_in))
    }
}

fn cond_key(c: &[Condition]) -> Vec<String> {
    let mut k: Vec<String> = c
        .iter()
        .map(|c| format!("{}{}{}", c.param, c.op, c.value))
        .collect();
    k.sort();
    k
}

pub fn lint(sm: &StateMachine) -> Report {
    let mut r = Report::default();
    let mut states: HashMap<&str, &State> = HashMap::new();
    for s in &sm.states {
        if states.insert(s.name.as_str(), s).is_some() {
            r.error(
                "duplicate-state",
                format!("state '{}' declared twice", s.name),
            );
        }
    }
    let params: HashMap<&str, ParamType> = sm
        .parameters
        .iter()
        .map(|p| (p.name.as_str(), p.kind))
        .collect();
    if !states.contains_key(sm.entry.as_str()) {
        r.error(
            "missing-entry",
            format!("entry state '{}' does not exist", sm.entry),
        );
    }
    let mut used_params = HashSet::new();
    let mut out_edges: HashMap<&str, Vec<&Transition>> = HashMap::new();
    for (ti, t) in sm.transitions.iter().enumerate() {
        let label = format!("#{ti} {} -> {}", t.from, t.to);
        if t.from != "*" && !states.contains_key(t.from.as_str()) {
            r.error("unknown-state", format!("{label}: source does not exist"));
        }
        if !states.contains_key(t.to.as_str()) {
            r.error("unknown-state", format!("{label}: target does not exist"));
        }
        out_edges.entry(t.from.as_str()).or_default().push(t);
        if !(t.blend >= 0.0 && t.blend.is_finite()) {
            r.error("bad-blend", format!("{label}: blend time {}", t.blend));
        } else {
            for sname in [t.from.as_str(), t.to.as_str()] {
                if let Some(d) = states.get(sname).and_then(|s| s.duration) {
                    if t.blend > d {
                        r.warn(
                            "blend-exceeds-clip",
                            format!(
                                "{label}: blend {:.2}s longer than '{sname}' ({d:.2}s)",
                                t.blend
                            ),
                        );
                    }
                }
            }
        }
        if let Some(e) = t.exit_time {
            if !(0.0..=1.0).contains(&e) {
                r.error(
                    "bad-exit-time",
                    format!("{label}: exit_time {e} not in [0,1]"),
                );
            }
        }
        if t.conditions.is_empty() && t.exit_time.is_none() {
            r.error(
                "instant-transition",
                format!("{label}: no conditions and no exit time; fires immediately every frame"),
            );
        }
        // Per-parameter consistency of the condition set.
        let mut intervals: HashMap<&str, Interval> = HashMap::new();
        let mut bools: HashMap<&str, bool> = HashMap::new();
        for c in &t.conditions {
            used_params.insert(c.param.as_str());
            let Some(&kind) = params.get(c.param.as_str()) else {
                r.error(
                    "unknown-parameter",
                    format!("{label}: parameter '{}'", c.param),
                );
                continue;
            };
            match kind {
                ParamType::Trigger => {
                    if c.op != "set" {
                        r.error(
                            "bad-operator",
                            format!("{label}: trigger '{}' only supports 'set'", c.param),
                        );
                    }
                }
                ParamType::Bool => {
                    let want = match (c.op.as_str(), c.value.as_bool()) {
                        ("==", Some(b)) => b,
                        ("!=", Some(b)) => !b,
                        _ => {
                            r.error(
                                "bad-operator",
                                format!("{label}: bool '{}' needs ==/!= with true/false", c.param),
                            );
                            continue;
                        }
                    };
                    if let Some(prev) = bools.insert(c.param.as_str(), want) {
                        if prev != want {
                            r.error(
                                "conflicting-conditions",
                                format!("{label}: '{}' must be both true and false", c.param),
                            );
                        }
                    }
                }
                ParamType::Float | ParamType::Int => {
                    let Some(v) = c.value.as_f64() else {
                        r.error(
                            "bad-value",
                            format!("{label}: '{}' needs a number", c.param),
                        );
                        continue;
                    };
                    if kind == ParamType::Int && v.fract() != 0.0 {
                        r.warn(
                            "bad-value",
                            format!("{label}: int '{}' compared to {v}", c.param),
                        );
                    }
                    if c.op == "!=" {
                        continue;
                    }
                    let iv = intervals.entry(c.param.as_str()).or_insert(Interval::ALL);
                    if !iv.restrict(&c.op, v) {
                        r.error("bad-operator", format!("{label}: operator '{}'", c.op));
                    }
                }
            }
        }
        for (p, iv) in &intervals {
            if iv.is_empty() {
                r.error(
                    "conflicting-conditions",
                    format!("{label}: conditions on '{p}' can never all be true"),
                );
            }
        }
    }
    // Shadowed transitions: same source, identical conditions & exit time.
    for (from, edges) in &out_edges {
        let mut seen: HashMap<(Vec<String>, String), usize> = HashMap::new();
        for (i, t) in edges.iter().enumerate() {
            let key = (cond_key(&t.conditions), format!("{:?}", t.exit_time));
            if let Some(first) = seen.insert(key, i) {
                r.warn(
                    "shadowed-transition",
                    format!(
                        "from '{from}': transition to '{}' has the same conditions as one to '{}' and never fires",
                        t.to, edges[first].to
                    ),
                );
            }
        }
    }
    // Reachability from entry (+ any-state targets are reachable from anywhere).
    let mut reach: HashSet<&str> = HashSet::new();
    let mut queue = VecDeque::new();
    if states.contains_key(sm.entry.as_str()) {
        queue.push_back(sm.entry.as_str());
    }
    while let Some(s) = queue.pop_front() {
        if !reach.insert(s) {
            continue;
        }
        for t in out_edges
            .get(s)
            .into_iter()
            .flatten()
            .chain(out_edges.get("*").into_iter().flatten())
        {
            if states.contains_key(t.to.as_str()) && !reach.contains(t.to.as_str()) {
                queue.push_back(t.to.as_str());
            }
        }
    }
    let has_any = out_edges.contains_key("*");
    for s in &sm.states {
        if !reach.contains(s.name.as_str()) {
            r.error(
                "unreachable-state",
                format!("'{}' cannot be reached from '{}'", s.name, sm.entry),
            );
        }
        let outs = out_edges.get(s.name.as_str()).map(|v| v.len()).unwrap_or(0);
        if outs == 0 && !has_any && !s.terminal {
            if s.looping {
                r.warn(
                    "trap-state",
                    format!("looping state '{}' has no exits", s.name),
                );
            } else {
                r.error(
                    "dead-end",
                    format!(
                        "non-looping state '{}' has no exits and is not terminal",
                        s.name
                    ),
                );
            }
        }
    }
    // Missing return transitions: A -> B gated on param p, but B never
    // reacts to p (nor has an exit time), so it cannot leave when p reverts.
    for t in &sm.transitions {
        if t.from == "*" || t.from == t.to {
            continue;
        }
        let back = out_edges
            .get(t.to.as_str())
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        for c in &t.conditions {
            if !matches!(
                params.get(c.param.as_str()),
                Some(ParamType::Float | ParamType::Int | ParamType::Bool)
            ) {
                continue;
            }
            let reacts = back.iter().any(|b| {
                b.exit_time.is_some() || b.conditions.iter().any(|bc| bc.param == c.param)
            });
            let target_terminal = states
                .get(t.to.as_str())
                .map(|s| s.terminal)
                .unwrap_or(true);
            if !reacts && !target_terminal && !back.is_empty() {
                r.warn(
                    "no-return-on-param",
                    format!(
                        "'{}' entered on '{}' but has no transition reacting to it",
                        t.to, c.param
                    ),
                );
            }
        }
    }
    for p in &sm.parameters {
        if !used_params.contains(p.name.as_str()) {
            r.warn(
                "unused-parameter",
                format!("parameter '{}' is never used", p.name),
            );
        }
    }
    r
}

#[derive(Debug, Clone, Serialize)]
pub struct FsmSummary {
    pub states: usize,
    pub transitions: usize,
    pub parameters: usize,
    pub any_state_transitions: usize,
}

pub fn summary(sm: &StateMachine) -> FsmSummary {
    FsmSummary {
        states: sm.states.len(),
        transitions: sm.transitions.len(),
        parameters: sm.parameters.len(),
        any_state_transitions: sm.transitions.iter().filter(|t| t.from == "*").count(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sm(json: &str) -> StateMachine {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn clean_machine_passes() {
        let m = sm(
            r#"{"entry":"Idle","parameters":[{"name":"speed","type":"float"}],
            "states":[{"name":"Idle","loop":true},{"name":"Walk","loop":true}],
            "transitions":[
              {"from":"Idle","to":"Walk","conditions":[{"param":"speed","op":">","value":0.1}],"blend":0.2},
              {"from":"Walk","to":"Idle","conditions":[{"param":"speed","op":"<=","value":0.1}],"blend":0.2}]}"#,
        );
        let r = lint(&m);
        assert_eq!(r.errors() + r.warnings(), 0, "{}", r.render());
    }

    #[test]
    fn detects_conflicts_unreachable_and_dead_ends() {
        let m = sm(
            r#"{"entry":"Idle","parameters":[{"name":"speed","type":"float"},{"name":"g","type":"bool"}],
            "states":[{"name":"Idle","loop":true},{"name":"Walk"},{"name":"Orphan","loop":true}],
            "transitions":[
              {"from":"Idle","to":"Walk","conditions":[{"param":"speed","op":">","value":5},{"param":"speed","op":"<","value":3}]},
              {"from":"Idle","to":"Walk","conditions":[{"param":"g","op":"==","value":true},{"param":"g","op":"==","value":false}]}]}"#,
        );
        let r = lint(&m);
        assert!(r.has_code("conflicting-conditions"));
        assert!(r.has_code("unreachable-state"));
        assert!(r.has_code("dead-end"));
    }

    #[test]
    fn interval_edges() {
        let mut iv = Interval::ALL;
        iv.restrict(">=", 1.0);
        iv.restrict("<=", 1.0);
        assert!(!iv.is_empty());
        iv.restrict("<", 1.0);
        assert!(iv.is_empty());
    }
}
