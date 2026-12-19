//! Tracery-like replacement grammar: `#symbol.mod#` tags, `[var:#rule#]`
//! actions that save variables, static validation and seeded expansion.

use crate::rng::Rng;
use crate::text;
use crate::{Error, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Known modifiers.
pub const MODIFIERS: &[&str] = &[
    "capitalize",
    "capitalizeAll",
    "upper",
    "lower",
    "s",
    "plural",
    "a",
    "possessive",
];

/// Parsed rule fragment.
#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Text(String),
    Tag { symbol: String, mods: Vec<String> },
    Action { var: String, body: Vec<Node> },
}

/// A compiled grammar.
#[derive(Debug, Clone)]
pub struct Grammar {
    rules: BTreeMap<String, Vec<Vec<Node>>>,
}

/// Static analysis result.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Validation {
    pub undefined_symbols: Vec<String>,
    pub unknown_modifiers: Vec<String>,
    pub non_terminating: Vec<String>,
    pub unreachable: Vec<String>,
    pub recursive: Vec<String>,
}

impl Validation {
    /// True when the grammar can be used safely (unreachable/recursive are warnings).
    pub fn ok(&self) -> bool {
        self.undefined_symbols.is_empty()
            && self.unknown_modifiers.is_empty()
            && self.non_terminating.is_empty()
    }
}

/// Parse one rule string into nodes.
pub fn parse_rule(s: &str) -> Result<Vec<Node>> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut lit = String::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' if i + 1 < b.len() => {
                let ch = s[i + 1..].chars().next().unwrap_or('\\');
                lit.push(ch);
                i += 1 + ch.len_utf8();
            }
            b'#' => {
                let end = s[i + 1..]
                    .find('#')
                    .ok_or_else(|| Error::Parse(format!("unclosed '#' in rule {s:?}")))?;
                let inner = &s[i + 1..i + 1 + end];
                if !lit.is_empty() {
                    out.push(Node::Text(std::mem::take(&mut lit)));
                }
                let mut parts = inner.split('.');
                let symbol = parts.next().unwrap_or("").trim().to_string();
                if symbol.is_empty() {
                    return Err(Error::Parse(format!("empty tag in rule {s:?}")));
                }
                out.push(Node::Tag {
                    symbol,
                    mods: parts.map(|m| m.to_string()).collect(),
                });
                i += end + 2;
            }
            b'[' => {
                // find matching ']' honouring nesting
                let mut depth = 0;
                let mut j = i;
                while j < b.len() {
                    match b[j] {
                        b'[' => depth += 1,
                        b']' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                }
                if j >= b.len() {
                    return Err(Error::Parse(format!("unclosed '[' in rule {s:?}")));
                }
                let inner = &s[i + 1..j];
                let colon = inner
                    .find(':')
                    .ok_or_else(|| Error::Parse(format!("action without ':' in {s:?}")))?;
                if !lit.is_empty() {
                    out.push(Node::Text(std::mem::take(&mut lit)));
                }
                out.push(Node::Action {
                    var: inner[..colon].trim().to_string(),
                    body: parse_rule(&inner[colon + 1..])?,
                });
                i = j + 1;
            }
            _ => {
                let ch = s[i..].chars().next().unwrap_or(' ');
                lit.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    if !lit.is_empty() {
        out.push(Node::Text(lit));
    }
    Ok(out)
}

fn walk<'a>(nodes: &'a [Node], f: &mut dyn FnMut(&'a Node)) {
    for n in nodes {
        f(n);
        if let Node::Action { body, .. } = n {
            walk(body, f);
        }
    }
}

impl Grammar {
    /// Build from a JSON object of `symbol -> [rules]` (a single string is also accepted).
    pub fn from_json(v: &serde_json::Value) -> Result<Self> {
        let obj = v
            .as_object()
            .ok_or_else(|| Error::Parse("grammar must be a JSON object".into()))?;
        let mut rules = BTreeMap::new();
        for (k, val) in obj {
            let list: Vec<&str> = match val {
                serde_json::Value::String(s) => vec![s.as_str()],
                serde_json::Value::Array(a) => a
                    .iter()
                    .map(|x| {
                        x.as_str().ok_or_else(|| {
                            Error::Parse(format!("symbol {k}: rules must be strings"))
                        })
                    })
                    .collect::<Result<_>>()?,
                _ => {
                    return Err(Error::Parse(format!(
                        "symbol {k}: expected string or array"
                    )))
                }
            };
            if list.is_empty() {
                return Err(Error::Invalid(format!("symbol {k} has no rules")));
            }
            let parsed = list.into_iter().map(parse_rule).collect::<Result<_>>()?;
            rules.insert(k.clone(), parsed);
        }
        Ok(Grammar { rules })
    }

    /// Symbols defined by the grammar.
    pub fn symbols(&self) -> impl Iterator<Item = &str> {
        self.rules.keys().map(|s| s.as_str())
    }

    /// Static checks: undefined symbols, unknown modifiers, non-terminating
    /// symbols (least fixed point of "can finish"), reachability from `origin`.
    pub fn validate(&self, origin: &str) -> Validation {
        let mut v = Validation::default();
        // variables set by actions count as definitions
        let mut action_defs: BTreeMap<&str, Vec<&[Node]>> = BTreeMap::new();
        let mut undefined = BTreeSet::new();
        let mut badmods = BTreeSet::new();
        for alts in self.rules.values() {
            for alt in alts {
                walk(alt, &mut |n| {
                    if let Node::Action { var, body } = n {
                        action_defs.entry(var.as_str()).or_default().push(body);
                    }
                });
            }
        }
        for alts in self.rules.values() {
            for alt in alts {
                walk(alt, &mut |n| {
                    if let Node::Tag { symbol, mods } = n {
                        if !self.rules.contains_key(symbol)
                            && !action_defs.contains_key(symbol.as_str())
                        {
                            undefined.insert(symbol.clone());
                        }
                        for m in mods {
                            if !MODIFIERS.contains(&m.as_str()) {
                                badmods.insert(m.clone());
                            }
                        }
                    }
                });
            }
        }
        if !self.rules.contains_key(origin) {
            undefined.insert(origin.to_string());
        }
        // termination fixed point
        let mut term: BTreeSet<&str> = BTreeSet::new();
        loop {
            let before = term.len();
            let fin = |nodes: &[Node], term: &BTreeSet<&str>| {
                let mut ok = true;
                walk(nodes, &mut |n| {
                    if let Node::Tag { symbol, .. } = n {
                        if !term.contains(symbol.as_str()) {
                            ok = false;
                        }
                    }
                });
                ok
            };
            let mut newly = Vec::new();
            for (k, alts) in &self.rules {
                if !term.contains(k.as_str()) && alts.iter().any(|a| fin(a, &term)) {
                    newly.push(k.as_str());
                }
            }
            for (k, bodies) in &action_defs {
                if !term.contains(k) && bodies.iter().any(|b| fin(b, &term)) {
                    newly.push(k);
                }
            }
            term.extend(newly);
            if term.len() == before {
                break;
            }
        }
        for k in self.rules.keys() {
            if !term.contains(k.as_str()) {
                v.non_terminating.push(k.clone());
            }
        }
        // reachability + direct recursion detection
        let mut reach = BTreeSet::new();
        let mut stack = vec![origin.to_string()];
        while let Some(s) = stack.pop() {
            if !reach.insert(s.clone()) {
                continue;
            }
            if let Some(alts) = self.rules.get(&s) {
                for alt in alts {
                    walk(alt, &mut |n| {
                        if let Node::Tag { symbol, .. } = n {
                            stack.push(symbol.clone());
                        }
                    });
                }
            }
        }
        for k in self.rules.keys() {
            if !reach.contains(k) && !action_defs.contains_key(k.as_str()) {
                v.unreachable.push(k.clone());
            }
            if self.reaches(k, k) {
                v.recursive.push(k.clone());
            }
        }
        v.undefined_symbols = undefined.into_iter().collect();
        v.unknown_modifiers = badmods.into_iter().collect();
        v
    }

    fn reaches(&self, from: &str, target: &str) -> bool {
        let mut seen = BTreeSet::new();
        let mut stack = vec![from];
        while let Some(s) = stack.pop() {
            if let Some(alts) = self.rules.get(s) {
                for alt in alts {
                    let mut hit = false;
                    walk(alt, &mut |n| {
                        if let Node::Tag { symbol, .. } = n {
                            if symbol == target {
                                hit = true;
                            } else if seen.insert(symbol.as_str()) {
                                stack.push(symbol.as_str());
                            }
                        }
                    });
                    if hit {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Expand `origin` once. `max_depth` bounds recursion.
    pub fn expand(&self, origin: &str, rng: &mut Rng, max_depth: usize) -> Result<String> {
        let mut vars: HashMap<String, Vec<String>> = HashMap::new();
        let mut out = String::new();
        let nodes = vec![Node::Tag {
            symbol: origin.to_string(),
            mods: vec![],
        }];
        self.expand_nodes(&nodes, rng, &mut vars, 0, max_depth, &mut out)?;
        Ok(out)
    }

    fn expand_nodes(
        &self,
        nodes: &[Node],
        rng: &mut Rng,
        vars: &mut HashMap<String, Vec<String>>,
        depth: usize,
        max_depth: usize,
        out: &mut String,
    ) -> Result<()> {
        if depth > max_depth {
            return Err(Error::Constraint(format!(
                "expansion exceeded depth {max_depth}"
            )));
        }
        for n in nodes {
            match n {
                Node::Text(t) => out.push_str(t),
                Node::Action { var, body } => {
                    let mut val = String::new();
                    self.expand_nodes(body, rng, vars, depth + 1, max_depth, &mut val)?;
                    vars.entry(var.clone()).or_default().push(val);
                }
                Node::Tag { symbol, mods } => {
                    let mut val = String::new();
                    if let Some(v) = vars.get(symbol).and_then(|v| v.last()) {
                        val.push_str(v);
                    } else if let Some(alts) = self.rules.get(symbol) {
                        let alt = &alts[rng.index(alts.len())];
                        self.expand_nodes(alt, rng, vars, depth + 1, max_depth, &mut val)?;
                    } else {
                        return Err(Error::Invalid(format!("undefined symbol '{symbol}'")));
                    }
                    for m in mods {
                        val = apply_modifier(&val, m)?;
                    }
                    out.push_str(&val);
                }
            }
        }
        Ok(())
    }
}

/// Apply a named modifier.
pub fn apply_modifier(s: &str, m: &str) -> Result<String> {
    Ok(match m {
        "capitalize" => text::capitalize(s),
        "capitalizeAll" => text::capitalize_all(s),
        "upper" => s.to_uppercase(),
        "lower" => s.to_lowercase(),
        "s" | "plural" => text::plural(s),
        "a" => text::article(s),
        "possessive" => text::possessive(s),
        other => return Err(Error::Invalid(format!("unknown modifier '{other}'"))),
    })
}

/// Generate `n` samples; each sample uses an independent stream so sample `i`
/// is stable regardless of `n`. With `unique`, duplicates are re-rolled up to
/// `retries` times.
pub fn generate(
    g: &Grammar,
    origin: &str,
    n: usize,
    seed: u64,
    max_depth: usize,
    unique: bool,
    retries: usize,
) -> Result<Vec<String>> {
    let base = Rng::new(seed);
    let mut out = Vec::with_capacity(n);
    let mut seen = std::collections::HashSet::new();
    let mut stream = 0u64;
    for _ in 0..n {
        let mut tries = 0;
        loop {
            let mut rng = base.fork(stream);
            stream += 1;
            let s = g.expand(origin, &mut rng, max_depth)?;
            if !unique || seen.insert(s.clone()) {
                out.push(s);
                break;
            }
            tries += 1;
            if tries > retries {
                return Err(Error::Constraint(format!(
                    "could not find a unique sample after {retries} retries ({} found)",
                    out.len()
                )));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn expands_with_vars_and_mods() {
        let g = Grammar::from_json(&json!({
            "origin": ["[hero:#name#]#hero.capitalize# met #animal.a#. #hero.capitalize# fled."],
            "name": ["oriel", "tamsk"],
            "animal": ["owl", "boar"]
        }))
        .unwrap();
        assert!(g.validate("origin").ok());
        let a = generate(&g, "origin", 5, 4, 50, false, 0).unwrap();
        let b = generate(&g, "origin", 5, 4, 50, false, 0).unwrap();
        assert_eq!(a, b);
        for s in &a {
            let first = s.split(' ').next().unwrap();
            assert!(s.ends_with(&format!("{first} fled.")), "{s}");
            assert!(s.contains(" an owl") || s.contains(" a boar"));
        }
    }

    #[test]
    fn detects_undefined_and_infinite() {
        let g = Grammar::from_json(&json!({
            "origin": ["#loop# and #ghost.shout#"],
            "loop": ["#loop#!"]
        }))
        .unwrap();
        let v = g.validate("origin");
        assert_eq!(v.undefined_symbols, vec!["ghost".to_string()]);
        assert_eq!(v.unknown_modifiers, vec!["shout".to_string()]);
        assert!(v.non_terminating.contains(&"loop".to_string()));
        assert!(!v.ok());
        assert!(parse_rule("#open").is_err());
        assert!(parse_rule("[x:#y#").is_err());
    }
}
