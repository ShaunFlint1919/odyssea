//! `ui-flow`: screen-flow graph validator (menus, screens, transitions).

use crate::common::Issue;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Debug, Clone, Deserialize)]
pub struct Transition {
    pub to: String,
    /// element that triggers the transition (button id)
    #[serde(default)]
    pub via: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Screen {
    pub id: String,
    /// focusable elements (controller navigation)
    #[serde(default)]
    pub elements: Vec<String>,
    /// element focused when the screen opens with a gamepad
    #[serde(default)]
    pub focus_default: Option<String>,
    #[serde(default)]
    pub transitions: Vec<Transition>,
    /// screen reached with the Back/Cancel input; `"$prev"` = return to caller
    #[serde(default)]
    pub back: Option<String>,
    /// legitimately final (e.g. "quit_confirmed", credits that exit)
    #[serde(default)]
    pub terminal: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Flow {
    pub start: String,
    #[serde(default)]
    pub key_screens: Vec<String>,
    #[serde(default = "default_depth")]
    pub max_depth: usize,
    pub screens: Vec<Screen>,
}

fn default_depth() -> usize {
    3
}

pub const PREV: &str = "$prev";

impl Flow {
    /// Directed edges including back navigation (`$prev` becomes an edge to
    /// every screen that can open this one).
    pub fn edges(&self) -> BTreeMap<String, BTreeSet<String>> {
        let mut e: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut parents: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for s in &self.screens {
            let set = e.entry(s.id.clone()).or_default();
            for t in &s.transitions {
                set.insert(t.to.clone());
                parents
                    .entry(t.to.clone())
                    .or_default()
                    .insert(s.id.clone());
            }
        }
        for s in &self.screens {
            match s.back.as_deref() {
                Some(PREV) => {
                    let ps = parents.get(&s.id).cloned().unwrap_or_default();
                    e.entry(s.id.clone()).or_default().extend(ps);
                }
                Some(b) => {
                    e.entry(s.id.clone()).or_default().insert(b.to_string());
                }
                None => {}
            }
        }
        e
    }
}

/// BFS distances from `start` over forward transitions only (what a player
/// must press to *reach* a screen).
pub fn depths(flow: &Flow) -> BTreeMap<String, usize> {
    let mut fwd: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for s in &flow.screens {
        fwd.insert(&s.id, s.transitions.iter().map(|t| t.to.as_str()).collect());
    }
    let mut dist = BTreeMap::new();
    let mut q = VecDeque::new();
    dist.insert(flow.start.clone(), 0);
    q.push_back(flow.start.as_str());
    while let Some(n) = q.pop_front() {
        let d = dist[n];
        for m in fwd.get(n).cloned().unwrap_or_default() {
            if !dist.contains_key(m) {
                dist.insert(m.to_string(), d + 1);
                q.push_back(m);
            }
        }
    }
    dist
}

fn reaches(from: &str, target: &str, edges: &BTreeMap<String, BTreeSet<String>>) -> bool {
    let mut seen = BTreeSet::new();
    let mut stack = vec![from.to_string()];
    while let Some(n) = stack.pop() {
        if n == target {
            return true;
        }
        if seen.insert(n.clone()) {
            if let Some(next) = edges.get(&n) {
                stack.extend(next.iter().cloned());
            }
        }
    }
    false
}

pub fn check(flow: &Flow) -> Vec<Issue> {
    let mut issues = Vec::new();
    let ids: BTreeSet<&str> = flow.screens.iter().map(|s| s.id.as_str()).collect();
    if ids.len() != flow.screens.len() {
        issues.push(Issue::error("duplicate", "flow", "duplicate screen ids"));
    }
    if !ids.contains(flow.start.as_str()) {
        issues.push(Issue::error(
            "unknown-screen",
            "flow",
            format!("start screen '{}' not defined", flow.start),
        ));
        return issues;
    }
    for s in &flow.screens {
        for t in &s.transitions {
            if !ids.contains(t.to.as_str()) {
                issues.push(Issue::error(
                    "unknown-screen",
                    &s.id,
                    format!("transition to undefined screen '{}'", t.to),
                ));
            }
            if let Some(v) = &t.via {
                if !s.elements.contains(v) {
                    issues.push(Issue::warning(
                        "unknown-element",
                        &s.id,
                        format!("transition via '{v}' which is not a focusable element"),
                    ));
                }
            }
        }
        if let Some(b) = &s.back {
            if b != PREV && !ids.contains(b.as_str()) {
                issues.push(Issue::error(
                    "unknown-screen",
                    &s.id,
                    format!("back target '{b}' not defined"),
                ));
            }
        }
        // Controller focus.
        if !s.elements.is_empty() {
            match &s.focus_default {
                None => issues.push(Issue::error("no-focus", &s.id, "screen has focusable elements but no focus_default (gamepad users start with nothing selected)")),
                Some(f) if !s.elements.contains(f) => {
                    issues.push(Issue::error("no-focus", &s.id, format!("focus_default '{f}' is not one of the screen's elements")))
                }
                _ => {}
            }
        }
        // Dead ends.
        if !s.terminal && s.transitions.is_empty() && s.back.is_none() {
            issues.push(Issue::error(
                "dead-end",
                &s.id,
                "no transitions and no back navigation",
            ));
        }
        if !s.terminal && s.back.is_none() && s.id != flow.start {
            issues.push(Issue::warning(
                "no-back",
                &s.id,
                "no back/cancel navigation defined",
            ));
        }
    }
    let dist = depths(flow);
    for s in &flow.screens {
        if !dist.contains_key(&s.id) {
            issues.push(Issue::error(
                "unreachable",
                &s.id,
                format!("not reachable from '{}'", flow.start),
            ));
        }
    }
    for k in &flow.key_screens {
        match dist.get(k) {
            None => issues.push(Issue::error(
                "key-unreachable",
                k,
                "key screen cannot be reached",
            )),
            Some(d) if *d > flow.max_depth => issues.push(Issue::error(
                "too-deep",
                k,
                format!(
                    "key screen is {d} steps from '{}' (max {})",
                    flow.start, flow.max_depth
                ),
            )),
            _ => {}
        }
    }
    // Traps: reachable, non-terminal screens with no way back to the start.
    let edges = flow.edges();
    for s in &flow.screens {
        if !s.terminal && dist.contains_key(&s.id) && !reaches(&s.id, &flow.start, &edges) {
            issues.push(Issue::error(
                "trap",
                &s.id,
                format!("player cannot get back to '{}' from here", flow.start),
            ));
        }
    }
    issues
}

/// Graphviz DOT rendering with problem screens highlighted.
pub fn to_dot(flow: &Flow, issues: &[Issue]) -> String {
    let bad: BTreeSet<&str> = issues
        .iter()
        .filter(|i| i.severity == crate::common::Severity::Error)
        .map(|i| i.location.as_str())
        .collect();
    let mut s = String::from("digraph flow {\n  rankdir=LR;\n  node [shape=box, style=rounded];\n");
    for sc in &flow.screens {
        let mut attrs = Vec::new();
        if sc.id == flow.start {
            attrs.push("peripheries=2".to_string());
        }
        if bad.contains(sc.id.as_str()) {
            attrs.push("color=red, fontcolor=red".to_string());
        }
        if flow.key_screens.contains(&sc.id) {
            attrs.push("style=\"rounded,bold\"".to_string());
        }
        s.push_str(&format!("  \"{}\" [{}];\n", sc.id, attrs.join(", ")));
        for t in &sc.transitions {
            let label = t.via.as_deref().unwrap_or("");
            s.push_str(&format!(
                "  \"{}\" -> \"{}\" [label=\"{}\"];\n",
                sc.id, t.to, label
            ));
        }
        if let Some(b) = &sc.back {
            if b != PREV {
                s.push_str(&format!(
                    "  \"{}\" -> \"{}\" [style=dashed, label=\"back\"];\n",
                    sc.id, b
                ));
            }
        }
    }
    s.push_str("}\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(json: &str) -> Flow {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn good_flow_passes() {
        let f = flow(
            r#"{"start":"title","key_screens":["play"],"screens":[
            {"id":"title","elements":["go"],"focus_default":"go","transitions":[{"to":"play","via":"go"}]},
            {"id":"play","transitions":[],"back":"$prev"}]}"#,
        );
        let issues = check(&f);
        assert!(
            issues
                .iter()
                .all(|i| i.severity != crate::common::Severity::Error),
            "{issues:?}"
        );
        assert!(to_dot(&f, &issues).contains("\"title\" -> \"play\""));
    }

    #[test]
    fn finds_problems() {
        let f = flow(
            r#"{"start":"a","key_screens":["d"],"max_depth":2,"screens":[
            {"id":"a","elements":["x"],"transitions":[{"to":"b"}]},
            {"id":"b","transitions":[{"to":"c"}],"back":"a"},
            {"id":"c","transitions":[{"to":"d"}]},
            {"id":"d"},
            {"id":"orphan","back":"a"}]}"#,
        );
        let issues = check(&f);
        let has =
            |code: &str, loc: &str| issues.iter().any(|i| i.code == code && i.location == loc);
        assert!(has("no-focus", "a"));
        assert!(has("dead-end", "d"));
        assert!(has("too-deep", "d"));
        assert!(has("unreachable", "orphan"));
        assert!(has("trap", "c"));
        assert!(depths(&f)["d"] == 3);
    }
}
