//! Order-n character Markov model with back-off, for name generation.
//!
//! Symbols are mapped to small integer ids and contexts are packed into a
//! `u64` (6 bits per symbol), so lookups during generation never allocate.

use crate::fx::{FxMap, FxSet};
use crate::rng::Rng;
use crate::text::norm_distance_below;
use crate::{Error, Result};
use std::collections::HashMap;

const START: u8 = 0;
const END: u8 = 1;
const MAX_ORDER: usize = 8;
const MAX_SYMBOLS: usize = 63;

/// Transition table for one context: symbols with cumulative counts.
#[derive(Debug, Clone, Default)]
struct Dist {
    syms: Vec<u8>,
    cum: Vec<u32>,
}

impl Dist {
    fn add(&mut self, s: u8) {
        if let Some(i) = self.syms.iter().position(|&x| x == s) {
            for c in &mut self.cum[i..] {
                *c += 1;
            }
        } else {
            let last = self.cum.last().copied().unwrap_or(0);
            self.syms.push(s);
            self.cum.push(last + 1);
        }
    }

    fn sample(&self, rng: &mut Rng) -> u8 {
        let total = *self.cum.last().unwrap_or(&1);
        let t = rng.below(total as u64) as u32;
        let i = self.cum.partition_point(|&c| c <= t);
        self.syms[i.min(self.syms.len() - 1)]
    }
}

/// A trained character model.
#[derive(Debug, Clone)]
pub struct MarkovModel {
    order: usize,
    alphabet: Vec<char>,
    index: HashMap<char, u8>,
    /// `tables[k]` holds contexts of length `k + 1`.
    tables: Vec<FxMap<u64, Dist>>,
    corpus: Vec<String>,
}

#[inline]
fn push_ctx(ctx: u64, sym: u8, len: usize) -> u64 {
    let mask = if len >= 10 {
        u64::MAX
    } else {
        (1u64 << (6 * len)) - 1
    };
    ((ctx << 6) | sym as u64) & mask
}

impl MarkovModel {
    /// Train on words (lowercased, trimmed; empty lines and `#` comments skipped).
    pub fn train<'a, I: IntoIterator<Item = &'a str>>(words: I, order: usize) -> Result<Self> {
        if order == 0 || order > MAX_ORDER {
            return Err(Error::Invalid(format!("order must be 1..={MAX_ORDER}")));
        }
        let mut m = MarkovModel {
            order,
            alphabet: vec!['^', '$'],
            index: HashMap::new(),
            tables: vec![FxMap::default(); order],
            corpus: Vec::new(),
        };
        let mut seq: Vec<u8> = Vec::new();
        for raw in words {
            let w = raw.trim().to_lowercase();
            if w.is_empty() || w.starts_with('#') {
                continue;
            }
            seq.clear();
            seq.extend(std::iter::repeat_n(START, order));
            for ch in w.chars() {
                let next_id = m.alphabet.len();
                let id = *m.index.entry(ch).or_insert(next_id as u8);
                if id as usize == next_id {
                    if next_id >= MAX_SYMBOLS {
                        return Err(Error::Invalid("corpus alphabet exceeds 61 symbols".into()));
                    }
                    m.alphabet.push(ch);
                }
                seq.push(id);
            }
            seq.push(END);
            for i in order..seq.len() {
                for k in 1..=order {
                    let mut ctx = 0u64;
                    for &s in &seq[i - k..i] {
                        ctx = push_ctx(ctx, s, k);
                    }
                    m.tables[k - 1].entry(ctx).or_default().add(seq[i]);
                }
            }
            m.corpus.push(w);
        }
        if m.corpus.is_empty() {
            return Err(Error::Invalid("corpus is empty".into()));
        }
        Ok(m)
    }

    /// Number of training words.
    pub fn corpus_len(&self) -> usize {
        self.corpus.len()
    }

    /// Training words (lowercased).
    pub fn corpus(&self) -> &[String] {
        &self.corpus
    }

    /// Number of distinct contexts per order (for reporting).
    pub fn context_counts(&self) -> Vec<usize> {
        self.tables.iter().map(|t| t.len()).collect()
    }

    /// Sample one raw word into `buf` (cleared first). Returns false when the
    /// walk exceeded `max_len` symbols.
    pub fn sample_into(&self, rng: &mut Rng, max_len: usize, buf: &mut String) -> bool {
        buf.clear();
        // history holds the last `order` symbols, packed per order length
        let mut hist = [START; MAX_ORDER];
        let mut n = 0usize;
        loop {
            let mut next = None;
            for k in (1..=self.order).rev() {
                let mut ctx = 0u64;
                for &s in &hist[MAX_ORDER - k..] {
                    ctx = push_ctx(ctx, s, k);
                }
                if let Some(d) = self.tables[k - 1].get(&ctx) {
                    next = Some(d.sample(rng));
                    break;
                }
            }
            let s = match next {
                Some(s) => s,
                None => return false,
            };
            if s == END {
                return true;
            }
            n += 1;
            if n > max_len {
                return false;
            }
            buf.push(self.alphabet[s as usize]);
            hist.copy_within(1.., 0);
            hist[MAX_ORDER - 1] = s;
        }
    }
}

/// Generation constraints.
#[derive(Debug, Clone)]
pub struct NameOptions {
    pub count: usize,
    pub min_len: usize,
    pub max_len: usize,
    pub max_attempts: usize,
    /// Reject outputs that are exactly in the corpus.
    pub novel: bool,
    /// Reject outputs whose normalised edit distance to any corpus word is below this.
    pub min_distance: f64,
    /// Exact words and substrings to reject (lowercase).
    pub blocklist: Vec<String>,
}

/// Why candidates were rejected.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct RejectStats {
    pub too_long_or_dead_end: usize,
    pub length: usize,
    pub in_corpus: usize,
    pub too_similar: usize,
    pub blocked: usize,
    pub duplicate: usize,
}

/// Generation result.
#[derive(Debug, Clone, serde::Serialize)]
pub struct NameReport {
    pub names: Vec<String>,
    pub attempts: usize,
    pub rejected: RejectStats,
    pub complete: bool,
}

/// Generate unique names meeting `opts`.
pub fn generate(model: &MarkovModel, opts: &NameOptions, seed: u64) -> NameReport {
    let mut rng = Rng::new(seed);
    let mut seen: FxSet<String> = FxSet::default();
    let corpus: FxSet<&str> = model.corpus.iter().map(|s| s.as_str()).collect();
    let mut names = Vec::with_capacity(opts.count);
    let mut rej = RejectStats::default();
    let mut buf = String::with_capacity(opts.max_len + 4);
    let mut row = Vec::with_capacity(opts.max_len + 4);
    let mut attempts = 0;
    while names.len() < opts.count && attempts < opts.max_attempts {
        attempts += 1;
        if !model.sample_into(&mut rng, opts.max_len, &mut buf) {
            rej.too_long_or_dead_end += 1;
            continue;
        }
        let len = buf.chars().count();
        if len < opts.min_len || len > opts.max_len {
            rej.length += 1;
            continue;
        }
        if opts.novel && corpus.contains(buf.as_str()) {
            rej.in_corpus += 1;
            continue;
        }
        if opts.blocklist.iter().any(|b| buf.contains(b.as_str())) {
            rej.blocked += 1;
            continue;
        }
        if opts.min_distance > 0.0
            && model.corpus.iter().any(|w| {
                norm_distance_below(buf.as_bytes(), w.as_bytes(), opts.min_distance, &mut row)
            })
        {
            rej.too_similar += 1;
            continue;
        }
        if seen.contains(buf.as_str()) {
            rej.duplicate += 1;
            continue;
        }
        seen.insert(buf.clone());
        names.push(crate::text::capitalize(&buf));
    }
    NameReport {
        complete: names.len() == opts.count,
        names,
        attempts,
        rejected: rej,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CORPUS: &[&str] = &[
        "valdor", "velira", "toruk", "mirel", "sandrel", "ostava", "kelvar", "ilmara", "doruvan",
        "brisel", "tavros", "elunor", "merovan", "ravelin", "selmar", "corvane",
    ];

    fn opts() -> NameOptions {
        NameOptions {
            count: 10,
            min_len: 3,
            max_len: 12,
            max_attempts: 5000,
            novel: true,
            min_distance: 0.0,
            blocklist: vec!["vel".into()],
        }
    }

    #[test]
    fn deterministic_and_novel() {
        let m = MarkovModel::train(CORPUS.iter().copied(), 2).unwrap();
        let a = generate(&m, &opts(), 9);
        let b = generate(&m, &opts(), 9);
        assert_eq!(a.names, b.names);
        assert!(a.complete);
        for n in &a.names {
            let l = n.to_lowercase();
            assert!(!CORPUS.contains(&l.as_str()));
            assert!(!l.contains("vel"));
        }
    }

    #[test]
    fn order_one_only_emits_known_bigrams() {
        let m = MarkovModel::train(["abab", "ba"].iter().copied(), 1).unwrap();
        let mut rng = Rng::new(3);
        let mut buf = String::new();
        for _ in 0..50 {
            if m.sample_into(&mut rng, 20, &mut buf) {
                assert!(!buf.contains("aa") && !buf.contains("bb"));
            }
        }
        assert!(MarkovModel::train(std::iter::empty(), 2).is_err());
        assert!(MarkovModel::train(["x"].iter().copied(), 0).is_err());
    }
}
