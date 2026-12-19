//! Tokenization, shingling, MinHash / LSH and union-find.

use crate::rng::{fnv1a, mix64};
use std::collections::HashMap;

/// Lowercased alphanumeric word tokens (apostrophes dropped: "don't" → "dont").
pub fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in text.chars() {
        if c.is_alphanumeric() {
            cur.extend(c.to_lowercase());
        } else if c == '\'' || c == '’' {
            continue;
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Hashes of character `k`-grams of `s` (whole string if shorter than `k`).
pub fn char_shingles(s: &str, k: usize) -> Vec<u64> {
    let b = s.as_bytes();
    if b.len() <= k {
        return vec![fnv1a(b)];
    }
    let mut v: Vec<u64> = b.windows(k).map(fnv1a).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// Hashes of word `k`-grams.
pub fn word_shingles(words: &[String], k: usize) -> Vec<u64> {
    if words.is_empty() {
        return Vec::new();
    }
    if words.len() <= k {
        return vec![fnv1a(words.join(" ").as_bytes())];
    }
    let mut v: Vec<u64> = words
        .windows(k)
        .map(|w| fnv1a(w.join(" ").as_bytes()))
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// MinHash signature with `n` seeded hash functions.
#[derive(Debug, Clone)]
pub struct MinHasher {
    seeds: Vec<u64>,
}

impl MinHasher {
    pub fn new(n: usize, seed: u64) -> Self {
        MinHasher {
            seeds: (0..n as u64).map(|i| mix64(seed ^ mix64(i + 1))).collect(),
        }
    }

    pub fn len(&self) -> usize {
        self.seeds.len()
    }

    pub fn is_empty(&self) -> bool {
        self.seeds.is_empty()
    }

    pub fn signature(&self, shingles: &[u64]) -> Vec<u64> {
        self.seeds
            .iter()
            .map(|&s| {
                shingles
                    .iter()
                    .map(|&h| mix64(h ^ s))
                    .min()
                    .unwrap_or(u64::MAX)
            })
            .collect()
    }
}

/// Estimated Jaccard similarity of two signatures.
pub fn sig_similarity(a: &[u64], b: &[u64]) -> f64 {
    if a.is_empty() {
        return 0.0;
    }
    a.iter().zip(b).filter(|(x, y)| x == y).count() as f64 / a.len() as f64
}

/// Exact Jaccard similarity of two sorted, deduplicated hash sets.
pub fn jaccard(a: &[u64], b: &[u64]) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let (mut i, mut j, mut inter) = (0, 0, 0usize);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                inter += 1;
                i += 1;
                j += 1;
            }
        }
    }
    inter as f64 / (a.len() + b.len() - inter) as f64
}

/// LSH band keys: `bands` keys from a signature (rows = len / bands).
pub fn band_keys(sig: &[u64], bands: usize) -> Vec<u64> {
    let rows = (sig.len() / bands.max(1)).max(1);
    sig.chunks(rows)
        .enumerate()
        .map(|(bi, ch)| {
            ch.iter()
                .fold(mix64(bi as u64 + 0x51), |acc, &x| mix64(acc ^ x))
        })
        .collect()
}

/// Candidate pairs `(i, j)`, `i < j`, sharing at least one LSH band.
pub fn lsh_candidates(sigs: &[Vec<u64>], bands: usize) -> Vec<(usize, usize)> {
    let mut buckets: HashMap<(usize, u64), Vec<usize>> = HashMap::new();
    for (i, s) in sigs.iter().enumerate() {
        for (b, k) in band_keys(s, bands).into_iter().enumerate() {
            buckets.entry((b, k)).or_default().push(i);
        }
    }
    let mut pairs = Vec::new();
    for v in buckets.values() {
        for a in 0..v.len() {
            for b in a + 1..v.len() {
                pairs.push((v[a].min(v[b]), v[a].max(v[b])));
            }
        }
    }
    pairs.sort_unstable();
    pairs.dedup();
    pairs
}

/// Disjoint-set forest with path halving and union by size.
#[derive(Debug, Clone)]
pub struct UnionFind {
    parent: Vec<usize>,
    size: Vec<usize>,
}

impl UnionFind {
    pub fn new(n: usize) -> Self {
        UnionFind {
            parent: (0..n).collect(),
            size: vec![1; n],
        }
    }

    pub fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    pub fn union(&mut self, a: usize, b: usize) -> bool {
        let (mut a, mut b) = (self.find(a), self.find(b));
        if a == b {
            return false;
        }
        if self.size[a] < self.size[b] {
            std::mem::swap(&mut a, &mut b);
        }
        self.parent[b] = a;
        self.size[a] += self.size[b];
        true
    }

    /// Groups with more than one member, each sorted, ordered by first member.
    pub fn groups(&mut self) -> Vec<Vec<usize>> {
        let n = self.parent.len();
        let mut m: HashMap<usize, Vec<usize>> = HashMap::new();
        for i in 0..n {
            let r = self.find(i);
            m.entry(r).or_default().push(i);
        }
        let mut g: Vec<Vec<usize>> = m.into_values().filter(|v| v.len() > 1).collect();
        g.sort();
        g
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize() {
        assert_eq!(
            tokens("Don't STOP, me-now!"),
            vec!["dont", "stop", "me", "now"]
        );
    }

    #[test]
    fn minhash_tracks_jaccard() {
        let a = char_shingles("buy cheap gold now at the shop", 3);
        let b = char_shingles("buy cheap gold now at the shop 42", 3);
        let c = char_shingles("the dragon boss drops loot", 3);
        let mh = MinHasher::new(64, 1);
        let (sa, sb, sc) = (mh.signature(&a), mh.signature(&b), mh.signature(&c));
        assert!(sig_similarity(&sa, &sb) > 0.6);
        assert!(sig_similarity(&sa, &sc) < 0.3);
        assert!((jaccard(&a, &a) - 1.0).abs() < 1e-12);
        let cands = lsh_candidates(&[sa, sb, sc], 16);
        assert!(cands.contains(&(0, 1)));
    }

    #[test]
    fn union_find_groups() {
        let mut u = UnionFind::new(5);
        u.union(0, 3);
        u.union(3, 4);
        assert_eq!(u.groups(), vec![vec![0, 3, 4]]);
    }
}
