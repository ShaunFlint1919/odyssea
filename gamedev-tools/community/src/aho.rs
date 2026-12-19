//! Aho–Corasick multi-pattern matching.
//!
//! [`NaiveAc`] is the textbook automaton: a trie with sparse (`BTreeMap`)
//! transitions and failure links followed at search time. [`DenseAc`] is the
//! optimized DFA derived from it.

use std::collections::{BTreeMap, VecDeque};

/// One pattern occurrence `[start, end)` in the haystack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match {
    pub pattern: u32,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Default)]
struct NNode {
    next: BTreeMap<u8, u32>,
    fail: u32,
    out: Vec<u32>,
}

/// Baseline Aho–Corasick automaton.
#[derive(Debug, Clone)]
pub struct NaiveAc {
    nodes: Vec<NNode>,
    lens: Vec<usize>,
}

impl NaiveAc {
    /// Builds the automaton. Empty patterns never match.
    pub fn new<P: AsRef<[u8]>>(patterns: &[P]) -> Self {
        let mut nodes = vec![NNode::default()];
        let mut lens = Vec::with_capacity(patterns.len());
        for (pi, p) in patterns.iter().enumerate() {
            let p = p.as_ref();
            lens.push(p.len());
            if p.is_empty() {
                continue;
            }
            let mut s = 0u32;
            for &b in p {
                s = match nodes[s as usize].next.get(&b) {
                    Some(&n) => n,
                    None => {
                        nodes.push(NNode::default());
                        let n = (nodes.len() - 1) as u32;
                        nodes[s as usize].next.insert(b, n);
                        n
                    }
                };
            }
            nodes[s as usize].out.push(pi as u32);
        }
        // BFS for failure links.
        let mut q: VecDeque<u32> = nodes[0].next.values().copied().collect();
        while let Some(u) = q.pop_front() {
            let edges: Vec<(u8, u32)> = nodes[u as usize]
                .next
                .iter()
                .map(|(&b, &v)| (b, v))
                .collect();
            for (b, v) in edges {
                let mut f = nodes[u as usize].fail;
                let target = loop {
                    if let Some(&t) = nodes[f as usize].next.get(&b) {
                        if t != v {
                            break t;
                        }
                    }
                    if f == 0 {
                        break 0;
                    }
                    f = nodes[f as usize].fail;
                };
                nodes[v as usize].fail = target;
                let inherited = nodes[target as usize].out.clone();
                nodes[v as usize].out.extend(inherited);
                q.push_back(v);
            }
        }
        NaiveAc { nodes, lens }
    }

    pub fn pattern_count(&self) -> usize {
        self.lens.len()
    }

    pub fn state_count(&self) -> usize {
        self.nodes.len()
    }

    /// Appends every (overlapping) match to `out`, ordered by end position.
    pub fn find_all(&self, hay: &[u8], out: &mut Vec<Match>) {
        let mut s = 0u32;
        for (i, &b) in hay.iter().enumerate() {
            loop {
                if let Some(&n) = self.nodes[s as usize].next.get(&b) {
                    s = n;
                    break;
                }
                if s == 0 {
                    break;
                }
                s = self.nodes[s as usize].fail;
            }
            for &p in &self.nodes[s as usize].out {
                out.push(Match {
                    pattern: p,
                    start: i + 1 - self.lens[p as usize],
                    end: i + 1,
                });
            }
        }
    }

    /// Children of a state (used to derive the dense automaton).
    pub(crate) fn edges(&self, s: u32) -> impl Iterator<Item = (u8, u32)> + '_ {
        self.nodes[s as usize].next.iter().map(|(&b, &v)| (b, v))
    }

    pub(crate) fn fail(&self, s: u32) -> u32 {
        self.nodes[s as usize].fail
    }

    pub(crate) fn outputs(&self, s: u32) -> &[u32] {
        &self.nodes[s as usize].out
    }

    pub(crate) fn lens(&self) -> &[usize] {
        &self.lens
    }
}

const HAS_OUT: u32 = 1 << 31;

/// Optimized Aho–Corasick: a fully resolved DFA (no failure-link walking at
/// search time) over a compressed byte alphabet, with premultiplied state
/// ids and an "has output" flag bit in each transition. Built from a
/// [`NaiveAc`], so outputs (and their order) are identical.
#[derive(Debug, Clone)]
pub struct DenseAc {
    classes: [u8; 256],
    stride: usize,
    trans: Vec<u32>,
    out_start: Vec<u32>,
    outs: Vec<u32>,
    lens: Vec<u32>,
}

impl DenseAc {
    pub fn new<P: AsRef<[u8]>>(patterns: &[P]) -> Self {
        Self::from_naive(&NaiveAc::new(patterns))
    }

    pub fn from_naive(n: &NaiveAc) -> Self {
        let states = n.state_count();
        let mut classes = [0u8; 256];
        let mut k = 0u8;
        for s in 0..states as u32 {
            for (b, _) in n.edges(s) {
                if classes[b as usize] == 0 {
                    k += 1;
                    classes[b as usize] = k;
                }
            }
        }
        let stride = k as usize + 1;
        let mut out_start = Vec::with_capacity(states + 1);
        let mut outs = Vec::new();
        for s in 0..states as u32 {
            out_start.push(outs.len() as u32);
            outs.extend_from_slice(n.outputs(s));
        }
        out_start.push(outs.len() as u32);
        let has_out = |s: u32| out_start[s as usize + 1] > out_start[s as usize];
        // Resolve transitions in BFS order so fail targets are done first.
        let mut trans = vec![0u32; states * stride];
        let mut order = Vec::with_capacity(states);
        let mut q = VecDeque::from([0u32]);
        while let Some(s) = q.pop_front() {
            order.push(s);
            for (_, v) in n.edges(s) {
                q.push_back(v);
            }
        }
        for &s in &order {
            let f = n.fail(s) as usize;
            for c in 1..stride {
                trans[s as usize * stride + c] = if s == 0 { 0 } else { trans[f * stride + c] };
            }
            for (b, v) in n.edges(s) {
                let c = classes[b as usize] as usize;
                let flag = if has_out(v) { HAS_OUT } else { 0 };
                trans[s as usize * stride + c] = (v * stride as u32) | flag;
            }
        }
        DenseAc {
            classes,
            stride,
            trans,
            out_start,
            outs,
            lens: n.lens().iter().map(|&l| l as u32).collect(),
        }
    }

    pub fn state_count(&self) -> usize {
        self.trans.len() / self.stride
    }

    /// One DFA step from premultiplied state `s` on byte `b`. Returns the
    /// next premultiplied state and whether it has outputs.
    #[inline(always)]
    pub fn step(&self, s: usize, b: u8) -> (usize, bool) {
        let t = self.trans[s + self.classes[b as usize] as usize];
        ((t & !HAS_OUT) as usize, t & HAS_OUT != 0)
    }

    /// True if any pattern occurs in `hay` (stops at the first match).
    #[inline]
    pub fn is_match(&self, hay: &[u8]) -> bool {
        let mut s = 0usize;
        for &b in hay {
            let t = self.trans[s + self.classes[b as usize] as usize];
            if t & HAS_OUT != 0 {
                return true;
            }
            s = t as usize;
        }
        false
    }

    /// Same contract as [`NaiveAc::find_all`].
    #[inline]
    pub fn find_all(&self, hay: &[u8], out: &mut Vec<Match>) {
        let mut s = 0usize;
        for (i, &b) in hay.iter().enumerate() {
            let t = self.trans[s + self.classes[b as usize] as usize];
            s = (t & !HAS_OUT) as usize;
            if t & HAS_OUT != 0 {
                let id = s / self.stride;
                let (a, e) = (self.out_start[id] as usize, self.out_start[id + 1] as usize);
                for &p in &self.outs[a..e] {
                    out.push(Match {
                        pattern: p,
                        start: i + 1 - self.lens[p as usize] as usize,
                        end: i + 1,
                    });
                }
            }
        }
    }
}

/// Brute-force reference matcher used by tests.
pub fn brute_force<P: AsRef<[u8]>>(patterns: &[P], hay: &[u8]) -> Vec<(u32, usize)> {
    let mut v = Vec::new();
    for (pi, p) in patterns.iter().enumerate() {
        let p = p.as_ref();
        if p.is_empty() || p.len() > hay.len() {
            continue;
        }
        for s in 0..=hay.len() - p.len() {
            if &hay[s..s + p.len()] == p {
                v.push((pi as u32, s));
            }
        }
    }
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    #[test]
    fn classic_example() {
        let pats = ["he", "she", "his", "hers"];
        let ac = NaiveAc::new(&pats);
        let mut m = Vec::new();
        ac.find_all(b"ushers", &mut m);
        let mut got: Vec<(u32, usize)> = m.iter().map(|m| (m.pattern, m.start)).collect();
        got.sort();
        assert_eq!(got, brute_force(&pats, b"ushers"));
        assert_eq!(got.len(), 3);
    }

    #[test]
    fn random_matches_brute_force() {
        let mut r = Rng::new(42);
        for _ in 0..50 {
            let pats: Vec<Vec<u8>> = (0..1 + r.below(12))
                .map(|_| {
                    (0..1 + r.below(4))
                        .map(|_| b'a' + r.below(3) as u8)
                        .collect()
                })
                .collect();
            let hay: Vec<u8> = (0..r.below(60)).map(|_| b'a' + r.below(4) as u8).collect();
            let ac = NaiveAc::new(&pats);
            let mut m = Vec::new();
            ac.find_all(&hay, &mut m);
            let mut dm = Vec::new();
            DenseAc::from_naive(&ac).find_all(&hay, &mut dm);
            assert_eq!(m, dm, "dense automaton must give identical output");
            assert_eq!(DenseAc::from_naive(&ac).is_match(&hay), !m.is_empty());
            let mut got: Vec<(u32, usize)> = m.iter().map(|m| (m.pattern, m.start)).collect();
            got.sort();
            assert_eq!(got, brute_force(&pats, &hay));
        }
    }
}
