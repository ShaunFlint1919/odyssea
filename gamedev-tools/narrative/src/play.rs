//! Headless runtime and exhaustive state-space explorer for compiled Tidescript stories.

use crate::common::{read_text, Error, FxBuild, Result};
use crate::script::{compile, Assign, AssignOp, Stmt, Story, END};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;

/// Load a story from compiled JSON or compile a `.tide` source on the fly.
pub fn load_story(path: &Path) -> Result<Story> {
    let text = read_text(path)?;
    let name = path.display().to_string();
    if path.extension().is_some_and(|e| e == "json") {
        return serde_json::from_str(&text).map_err(|err| Error::Json { path: name, err });
    }
    let out = compile(&text, &name);
    out.story.ok_or_else(|| {
        let msgs: Vec<String> = out
            .diags
            .iter()
            .filter(|d| d.is_error())
            .map(|d| d.to_string())
            .collect();
        Error::Parse(format!("script does not compile:\n{}", msgs.join("\n")))
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct State {
    pub knot: usize,
    pub vars: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    Knot(State),
    End { knot: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChoiceOpt {
    pub label: String,
    pub next: Next,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    End {
        knot: String,
    },
    Choices {
        knot: String,
        options: Vec<ChoiceOpt>,
    },
    Softlock {
        knot: String,
        reason: String,
    },
}

pub struct Runtime<'a> {
    pub story: &'a Story,
    knot_idx: HashMap<&'a str, usize, FxBuild>,
    var_idx: HashMap<&'a str, usize, FxBuild>,
}

/// Upper bound on goto hops inside a single step before we call it an infinite loop.
const MAX_HOPS: usize = 10_000;

impl<'a> Runtime<'a> {
    pub fn new(story: &'a Story) -> Result<Self> {
        let knot_idx: HashMap<&str, usize, FxBuild> = story
            .knots
            .iter()
            .enumerate()
            .map(|(i, k)| (k.name.as_str(), i))
            .collect();
        let var_idx = story
            .vars
            .iter()
            .enumerate()
            .map(|(i, v)| (v.name.as_str(), i))
            .collect();
        if !knot_idx.contains_key(story.start.as_str()) {
            return Err(Error::Parse(format!(
                "start knot '{}' not found",
                story.start
            )));
        }
        Ok(Runtime {
            story,
            knot_idx,
            var_idx,
        })
    }

    pub fn initial(&self) -> State {
        State {
            knot: self.knot_idx[self.story.start.as_str()],
            vars: self.story.vars.iter().map(|v| v.init).collect(),
        }
    }

    pub fn var_map(&self, vars: &[i64]) -> BTreeMap<String, i64> {
        self.story
            .vars
            .iter()
            .zip(vars)
            .map(|(d, v)| (d.name.clone(), *v))
            .collect()
    }

    fn eval(&self, e: &crate::script::Expr, vars: &[i64]) -> i64 {
        e.eval(&|n| self.var_idx.get(n).map_or(0, |i| vars[*i]))
    }

    fn apply(&self, assigns: &[Assign], vars: &mut [i64]) {
        for a in assigns {
            let Some(&i) = self.var_idx.get(a.var.as_str()) else {
                continue;
            };
            let v = self.eval(&a.value, vars);
            let mut nv = match a.op {
                AssignOp::Set => v,
                AssignOp::Add => vars[i].saturating_add(v),
                AssignOp::Sub => vars[i].saturating_sub(v),
            };
            let decl = &self.story.vars[i];
            if let Some(lo) = decl.min {
                nv = nv.max(lo);
            }
            if let Some(hi) = decl.max {
                nv = nv.min(hi);
            }
            vars[i] = nv;
        }
    }

    fn resolve(&self, target: &str, knot: &str, vars: Vec<i64>) -> Next {
        if target == END {
            Next::End {
                knot: knot.to_string(),
            }
        } else {
            Next::Knot(State {
                knot: self.knot_idx[target],
                vars,
            })
        }
    }

    /// Run from `state` until a choice point, an ending or a softlock.
    /// Spoken lines are appended to `transcript`.
    pub fn step(&self, state: &State, transcript: &mut Vec<String>) -> Outcome {
        self.step_impl(state, Some(transcript), true)
    }

    /// [`Runtime::step`] that can skip building the transcript and choice
    /// labels (the explorer needs neither); everything else is identical.
    fn step_impl(
        &self,
        state: &State,
        mut transcript: Option<&mut Vec<String>>,
        labels: bool,
    ) -> Outcome {
        let mut st = state.clone();
        for _ in 0..MAX_HOPS {
            let knot = &self.story.knots[st.knot];
            let mut options = Vec::new();
            let mut jump = None;
            for s in &knot.stmts {
                match s {
                    Stmt::Say { speaker, text, .. } => {
                        if let Some(t) = transcript.as_deref_mut() {
                            t.push(match speaker {
                                Some(sp) => format!("{sp}: {text}"),
                                None => format!("  {text}"),
                            })
                        }
                    }
                    Stmt::Set { assigns, .. } => self.apply(assigns, &mut st.vars),
                    Stmt::Goto { target, cond, .. } => {
                        if cond.as_ref().is_none_or(|c| self.eval(c, &st.vars) != 0) {
                            jump = Some(target.as_str());
                            break;
                        }
                    }
                    Stmt::Choice {
                        label,
                        cond,
                        target,
                        effects,
                        ..
                    } => {
                        if cond.as_ref().is_none_or(|c| self.eval(c, &st.vars) != 0) {
                            let mut v = st.vars.clone();
                            self.apply(effects, &mut v);
                            options.push(ChoiceOpt {
                                label: if labels { label.clone() } else { String::new() },
                                next: self.resolve(target, &knot.name, v),
                            });
                        }
                    }
                }
            }
            match jump {
                Some(t) if t == END => {
                    return Outcome::End {
                        knot: knot.name.clone(),
                    }
                }
                Some(t) => st.knot = self.knot_idx[t],
                None if options.is_empty() => {
                    return Outcome::Softlock {
                        knot: knot.name.clone(),
                        reason: "no choice is available".into(),
                    }
                }
                None => {
                    return Outcome::Choices {
                        knot: knot.name.clone(),
                        options,
                    }
                }
            }
        }
        Outcome::Softlock {
            knot: self.story.knots[st.knot].name.clone(),
            reason: format!("goto loop exceeded {MAX_HOPS} hops without a choice"),
        }
    }
}

/// Result of a scripted run with a fixed choice list.
#[derive(Debug, Serialize)]
pub struct Playthrough {
    pub transcript: Vec<String>,
    pub ending: Option<String>,
    pub softlock: Option<String>,
    pub stopped_at_choice: bool,
    pub vars: BTreeMap<String, i64>,
}

/// Play with predetermined 1-based choice numbers.
pub fn play_scripted(rt: &Runtime, choices: &[usize]) -> Result<Playthrough> {
    let mut st = rt.initial();
    let mut transcript = Vec::new();
    let mut picks = choices.iter();
    loop {
        match rt.step(&st, &mut transcript) {
            Outcome::End { knot } => {
                return Ok(Playthrough {
                    transcript,
                    ending: Some(knot),
                    softlock: None,
                    stopped_at_choice: false,
                    vars: rt.var_map(&st.vars),
                })
            }
            Outcome::Softlock { knot, reason } => {
                return Ok(Playthrough {
                    transcript,
                    ending: None,
                    softlock: Some(format!("{knot}: {reason}")),
                    stopped_at_choice: false,
                    vars: rt.var_map(&st.vars),
                })
            }
            Outcome::Choices { options, .. } => {
                for (i, o) in options.iter().enumerate() {
                    transcript.push(format!("    [{}] {}", i + 1, o.label));
                }
                let Some(&n) = picks.next() else {
                    return Ok(Playthrough {
                        transcript,
                        ending: None,
                        softlock: None,
                        stopped_at_choice: true,
                        vars: rt.var_map(&st.vars),
                    });
                };
                let opt = options.get(n.wrapping_sub(1)).ok_or_else(|| {
                    Error::Usage(format!("choice {n} out of range (1..={})", options.len()))
                })?;
                transcript.push(format!("> {}", opt.label));
                match &opt.next {
                    Next::Knot(s) => st = s.clone(),
                    Next::End { knot } => {
                        return Ok(Playthrough {
                            transcript,
                            ending: Some(knot.clone()),
                            softlock: None,
                            stopped_at_choice: false,
                            vars: rt.var_map(&st.vars),
                        })
                    }
                }
            }
        }
    }
}

#[derive(Debug, Serialize)]
pub struct StuckState {
    pub knot: String,
    pub reason: String,
    /// Shortest choice sequence (1-based) that reaches the state; feed to `--choices`.
    pub choices: Vec<usize>,
    pub vars: BTreeMap<String, i64>,
}

#[derive(Debug, Serialize)]
pub struct ExploreReport {
    pub states: usize,
    pub transitions: usize,
    /// Ending knot → number of distinct transitions into it.
    pub endings: BTreeMap<String, usize>,
    /// Number of distinct complete playthroughs; `None` if the graph has player-driven loops.
    pub paths: Option<u128>,
    pub cyclic: bool,
    pub softlocks: Vec<StuckState>,
    /// States from which no ending can be reached any more.
    pub traps: Vec<StuckState>,
    pub truncated: bool,
}

enum Succ {
    Node(usize),
    Ending(String),
}

/// Breadth-first exploration of every reachable (knot, variables) state.
pub fn explore(rt: &Runtime, max_states: usize) -> ExploreReport {
    let mut ids: HashMap<State, usize, FxBuild> = HashMap::default();
    let mut states: Vec<State> = Vec::new();
    let mut parent: Vec<Option<(usize, usize)>> = Vec::new();
    let mut succ: Vec<Vec<Succ>> = Vec::new();
    let mut soft: Vec<Option<(String, String)>> = Vec::new();
    let mut queue = VecDeque::new();
    let init = rt.initial();
    ids.insert(init.clone(), 0);
    states.push(init);
    parent.push(None);
    queue.push_back(0);
    let mut truncated = false;
    while let Some(id) = queue.pop_front() {
        let mut out = Vec::new();
        let mut sl = None;
        match rt.step_impl(&states[id], None, false) {
            Outcome::End { knot } => out.push(Succ::Ending(knot)),
            Outcome::Softlock { knot, reason } => sl = Some((knot, reason)),
            Outcome::Choices { options, .. } => {
                for (i, o) in options.into_iter().enumerate() {
                    match o.next {
                        Next::End { knot } => out.push(Succ::Ending(knot)),
                        Next::Knot(ns) => {
                            let nid = match ids.get(&ns) {
                                Some(&n) => n,
                                None => {
                                    if states.len() >= max_states {
                                        truncated = true;
                                        continue;
                                    }
                                    let n = states.len();
                                    ids.insert(ns.clone(), n);
                                    states.push(ns);
                                    parent.push(Some((id, i + 1)));
                                    queue.push_back(n);
                                    n
                                }
                            };
                            out.push(Succ::Node(nid));
                        }
                    }
                }
            }
        }
        while succ.len() <= id {
            succ.push(Vec::new());
            soft.push(None);
        }
        succ[id] = out;
        soft[id] = sl;
    }
    let n = states.len();
    succ.resize_with(n, Vec::new);
    soft.resize(n, None);

    let path_to = |mut id: usize| {
        let mut v = Vec::new();
        while let Some((p, c)) = parent[id] {
            v.push(c);
            id = p;
        }
        v.reverse();
        v
    };

    let mut endings: BTreeMap<String, usize> = BTreeMap::new();
    let mut transitions = 0;
    let mut rev: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut can_end = vec![false; n];
    let mut work = Vec::new();
    for (i, ss) in succ.iter().enumerate() {
        transitions += ss.len();
        for s in ss {
            match s {
                Succ::Ending(k) => {
                    *endings.entry(k.clone()).or_default() += 1;
                    if !can_end[i] {
                        can_end[i] = true;
                        work.push(i);
                    }
                }
                Succ::Node(c) => rev[*c].push(i),
            }
        }
    }
    while let Some(i) = work.pop() {
        for &p in &rev[i] {
            if !can_end[p] {
                can_end[p] = true;
                work.push(p);
            }
        }
    }

    let mut softlocks = Vec::new();
    let mut traps = Vec::new();
    for i in 0..n {
        if let Some((knot, reason)) = &soft[i] {
            softlocks.push(StuckState {
                knot: knot.clone(),
                reason: reason.clone(),
                choices: path_to(i),
                vars: rt.var_map(&states[i].vars),
            });
        } else if !can_end[i] && !truncated {
            // Trap: reachable but every continuation loops forever or leads to a softlock.
            let knot = rt.story.knots[states[i].knot].name.clone();
            traps.push(StuckState {
                knot,
                reason: "no ending reachable from this state".into(),
                choices: path_to(i),
                vars: rt.var_map(&states[i].vars),
            });
        }
    }

    // Count complete paths with an iterative post-order DFS; detect cycles.
    let mut memo: Vec<Option<u128>> = vec![None; n];
    let mut on_stack = vec![false; n];
    let mut cyclic = false;
    let mut stack: Vec<(usize, usize)> = vec![(0, 0)];
    on_stack[0] = true;
    while let Some((node, k)) = stack.pop() {
        if k < succ[node].len() {
            stack.push((node, k + 1));
            if let Succ::Node(c) = succ[node][k] {
                if on_stack[c] {
                    cyclic = true;
                } else if memo[c].is_none() {
                    on_stack[c] = true;
                    stack.push((c, 0));
                }
            }
        } else {
            let total = succ[node].iter().fold(0u128, |acc, s| {
                acc.saturating_add(match s {
                    Succ::Ending(_) => 1,
                    Succ::Node(c) => memo[*c].unwrap_or(0),
                })
            });
            memo[node] = Some(total);
            on_stack[node] = false;
        }
    }
    ExploreReport {
        states: n,
        transitions,
        endings,
        paths: if cyclic || truncated { None } else { memo[0] },
        cyclic,
        softlocks,
        traps,
        truncated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn story(src: &str) -> Story {
        let out = compile(src, "t.tide");
        out.story.unwrap_or_else(|| panic!("{:?}", out.diags))
    }

    #[test]
    fn scripted_play_reaches_ending() {
        let s = story("var g = 0\n== a\n@N: hi\n* [x] -> b ~ g = 2\n* [y] -> END\n== b\n? g == 2 -> good\n-> END\n== good\n@N: yay\n-> END\n");
        let rt = Runtime::new(&s).unwrap();
        let p = play_scripted(&rt, &[1]).unwrap();
        assert_eq!(p.ending.as_deref(), Some("good"));
        assert_eq!(p.vars["g"], 2);
        assert!(play_scripted(&rt, &[3]).is_err());
    }

    #[test]
    fn explorer_counts_endings_and_finds_softlock() {
        let s = story("var k = false\n== a\n* [take key] -> b ~ k = true\n* [skip] -> b\n* [leave] -> END\n== b\n* [open] {k} -> END\n");
        let rt = Runtime::new(&s).unwrap();
        let r = explore(&rt, 1000);
        assert_eq!(r.states, 3);
        assert_eq!(r.paths, Some(2));
        assert_eq!(r.softlocks.len(), 1);
        assert_eq!(r.softlocks[0].choices, vec![2]);
        assert_eq!(r.endings.len(), 2);
    }

    #[test]
    fn explorer_detects_cycles_and_traps() {
        let s =
            story("var n = 0 in 0..2\n== a\n* [again] -> a ~ n += 1\n* [stop] {n < 2} -> END\n");
        let rt = Runtime::new(&s).unwrap();
        let r = explore(&rt, 1000);
        assert!(r.cyclic);
        assert_eq!(r.paths, None);
        assert_eq!(r.states, 3);
        assert_eq!(r.traps.len(), 1);
        assert_eq!(r.traps[0].vars["n"], 2);
    }
}
