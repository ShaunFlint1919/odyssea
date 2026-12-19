//! Hierarchical gameplay tags (`Ability.Fire.Projectile`): registry
//! validation, interning, and O(words) parent-aware container queries using
//! precomputed ancestor bitsets.

use crate::diag::{suggest, Diagnostic};
use std::collections::HashMap;

/// Fixed-capacity bitset over interned tag ids.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BitSet {
    words: Vec<u64>,
}

impl BitSet {
    pub fn with_capacity(bits: usize) -> Self {
        BitSet {
            words: vec![0; bits.div_ceil(64)],
        }
    }
    #[inline]
    pub fn insert(&mut self, i: u32) {
        let w = i as usize / 64;
        if w >= self.words.len() {
            self.words.resize(w + 1, 0);
        }
        self.words[w] |= 1 << (i % 64);
    }
    #[inline]
    pub fn contains(&self, i: u32) -> bool {
        self.words
            .get(i as usize / 64)
            .is_some_and(|w| w & (1 << (i % 64)) != 0)
    }
    pub fn union_with(&mut self, o: &BitSet) {
        if o.words.len() > self.words.len() {
            self.words.resize(o.words.len(), 0);
        }
        for (a, b) in self.words.iter_mut().zip(&o.words) {
            *a |= b;
        }
    }
    /// Every bit of `o` is set in `self`.
    #[inline]
    pub fn is_superset(&self, o: &BitSet) -> bool {
        o.words
            .iter()
            .enumerate()
            .all(|(i, &b)| self.words.get(i).copied().unwrap_or(0) & b == b)
    }
    #[inline]
    pub fn intersects(&self, o: &BitSet) -> bool {
        self.words.iter().zip(&o.words).any(|(a, b)| a & b != 0)
    }
    pub fn count(&self) -> u32 {
        self.words.iter().map(|w| w.count_ones()).sum()
    }
}

#[derive(Debug, Default)]
pub struct Registry {
    pub names: Vec<String>,
    pub index: HashMap<String, u32>,
    pub parent: Vec<Option<u32>>,
    /// Line in the registry file (0 for implicit parents).
    pub line: Vec<u32>,
    /// Bitset of the tag itself plus all its ancestors.
    pub ancestors: Vec<BitSet>,
}

fn valid_segment(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic())
        && c.all(|x| x.is_ascii_alphanumeric() || x == '_')
}

impl Registry {
    /// Parse a registry: one tag per line, `#` comments. Missing parents are
    /// added implicitly and reported as warnings unless `implicit_ok`.
    pub fn parse(file: &str, src: &str, implicit_ok: bool) -> (Registry, Vec<Diagnostic>) {
        let mut r = Registry::default();
        let mut d = Vec::new();
        let mut explicit = Vec::new();
        for (i, raw) in src.lines().enumerate() {
            let line = i as u32 + 1;
            let text = raw.split('#').next().unwrap_or("").trim();
            if text.is_empty() {
                continue;
            }
            let col = raw.find(text).unwrap_or(0) as u32 + 1;
            if let Some(bad) = text.split('.').find(|s| !valid_segment(s)) {
                d.push(Diagnostic::error(
                    file,
                    line,
                    col,
                    "syntax",
                    format!(
                        "invalid tag '{text}': segment '{bad}' must match [A-Za-z][A-Za-z0-9_]*"
                    ),
                ));
                continue;
            }
            if let Some(&id) = r.index.get(text) {
                if r.line[id as usize] != 0 {
                    d.push(Diagnostic::error(
                        file,
                        line,
                        col,
                        "duplicate",
                        format!(
                            "tag '{text}' already declared at line {}",
                            r.line[id as usize]
                        ),
                    ));
                    continue;
                }
                r.line[id as usize] = line;
            } else {
                r.intern(text, line);
            }
            explicit.push((text.to_string(), line, col));
        }
        if !implicit_ok {
            for (t, line, col) in &explicit {
                if let Some((p, _)) = t.rsplit_once('.') {
                    if r.line[r.index[p] as usize] == 0 {
                        d.push(Diagnostic::warning(
                            file,
                            *line,
                            *col,
                            "implicit-parent",
                            format!("parent '{p}' of '{t}' is not declared"),
                        ));
                    }
                }
            }
        }
        r.build_ancestors();
        (r, d)
    }

    fn intern(&mut self, tag: &str, line: u32) -> u32 {
        if let Some(&id) = self.index.get(tag) {
            return id;
        }
        let parent = tag.rsplit_once('.').map(|(p, _)| self.intern(p, 0));
        let id = self.names.len() as u32;
        self.names.push(tag.to_string());
        self.index.insert(tag.to_string(), id);
        self.parent.push(parent);
        self.line.push(line);
        id
    }

    fn build_ancestors(&mut self) {
        let n = self.names.len();
        // Parents are always interned before children, so one pass suffices.
        let mut anc: Vec<BitSet> = Vec::with_capacity(n);
        for i in 0..n {
            let mut b = match self.parent[i] {
                Some(p) => anc[p as usize].clone(),
                None => BitSet::with_capacity(n),
            };
            b.insert(i as u32);
            anc.push(b);
        }
        self.ancestors = anc;
    }

    pub fn id(&self, tag: &str) -> Option<u32> {
        self.index.get(tag).copied()
    }

    /// `tag` matches `query` if it is the query or one of its descendants.
    pub fn matches(&self, tag: u32, query: u32) -> bool {
        self.ancestors[tag as usize].contains(query)
    }

    /// Expanded container: tags plus all their ancestors.
    pub fn container(&self, tags: &[u32]) -> BitSet {
        let mut b = BitSet::with_capacity(self.names.len());
        for &t in tags {
            b.union_with(&self.ancestors[t as usize]);
        }
        b
    }

    /// Explicit query set (no expansion).
    pub fn query_set(&self, tags: &[u32]) -> BitSet {
        let mut b = BitSet::with_capacity(self.names.len());
        for &t in tags {
            b.insert(t);
        }
        b
    }

    pub fn suggest(&self, tag: &str) -> Option<&str> {
        suggest(tag, self.names.iter().map(String::as_str))
    }
}

/// A compiled container query.
#[derive(Debug, Default)]
pub struct Query {
    pub all: BitSet,
    pub any: Option<BitSet>,
    pub none: BitSet,
}

impl Query {
    #[inline]
    pub fn eval(&self, c: &BitSet) -> bool {
        c.is_superset(&self.all)
            && self.any.as_ref().is_none_or(|a| c.intersects(a))
            && !c.intersects(&self.none)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REG: &str = "Ability\nAbility.Fire\nAbility.Fire.Projectile  # bolts\nAbility.Ice\nStatus\nStatus.Stunned\n";

    #[test]
    fn hierarchical_matching() {
        let (r, d) = Registry::parse("r.tags", REG, false);
        assert!(d.is_empty(), "{d:?}");
        let proj = r.id("Ability.Fire.Projectile").unwrap();
        assert!(r.matches(proj, r.id("Ability").unwrap()));
        assert!(r.matches(proj, r.id("Ability.Fire").unwrap()));
        assert!(!r.matches(proj, r.id("Ability.Ice").unwrap()));
        let c = r.container(&[proj, r.id("Status.Stunned").unwrap()]);
        let q = Query {
            all: r.query_set(&[r.id("Ability.Fire").unwrap()]),
            any: None,
            none: r.query_set(&[r.id("Ability.Ice").unwrap()]),
        };
        assert!(q.eval(&c));
        let q2 = Query {
            none: r.query_set(&[r.id("Status").unwrap()]),
            ..Default::default()
        };
        assert!(!q2.eval(&c));
    }

    #[test]
    fn registry_diagnostics() {
        let (r, d) = Registry::parse(
            "r.tags",
            "Ability.Fire\nAbility.Fire\nbad..tag\n9lives\n",
            false,
        );
        let codes: Vec<&str> = d.iter().map(|x| x.code.as_str()).collect();
        assert_eq!(
            codes,
            vec!["duplicate", "syntax", "syntax", "implicit-parent"]
        );
        assert_eq!(r.names, vec!["Ability", "Ability.Fire"]);
        assert_eq!(r.suggest("Ability.Fir"), Some("Ability.Fire"));
    }

    #[test]
    fn bitset_ops_span_words() {
        let mut a = BitSet::with_capacity(10);
        a.insert(3);
        a.insert(130);
        let mut b = BitSet::default();
        b.insert(130);
        assert!(a.is_superset(&b) && a.intersects(&b) && a.count() == 2);
        assert!(!b.is_superset(&a));
    }
}
