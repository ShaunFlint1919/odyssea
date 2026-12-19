//! Chat filter engine: normalized multi-pattern matching with an allowlist,
//! severity tiers and per-tier actions.
//!
//! Config (TOML):
//! ```toml
//! allowlist = ["scampi", "scamper"]
//! [actions]            # optional, these are the defaults
//! low = "flag"
//! medium = "mask"
//! high = "block"
//! [[terms]]
//! term = "badword"
//! category = "profanity"
//! severity = "medium"
//! whole_word = false   # optional
//! ```
//!
//! A term match is suppressed when it lies entirely inside an allowlist match
//! (the "Scunthorpe problem"), or, for `whole_word` terms, when it does not
//! start and end on a word boundary of the normalized text.

use crate::aho::{DenseAc, Match, NaiveAc};
use crate::error::{ComError, Result};
use crate::normalize::{normalize, normalize_term, FastNormalizer, Normalized};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Allow,
    Flag,
    Mask,
    Block,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionMap {
    #[serde(default = "d_low")]
    pub low: Action,
    #[serde(default = "d_med")]
    pub medium: Action,
    #[serde(default = "d_high")]
    pub high: Action,
}

fn d_low() -> Action {
    Action::Flag
}
fn d_med() -> Action {
    Action::Mask
}
fn d_high() -> Action {
    Action::Block
}

impl Default for ActionMap {
    fn default() -> Self {
        ActionMap {
            low: d_low(),
            medium: d_med(),
            high: d_high(),
        }
    }
}

impl ActionMap {
    pub fn for_severity(&self, s: Severity) -> Action {
        match s {
            Severity::Low => self.low,
            Severity::Medium => self.medium,
            Severity::High => self.high,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TermCfg {
    pub term: String,
    pub category: String,
    pub severity: Severity,
    #[serde(default)]
    pub whole_word: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FilterConfig {
    #[serde(default)]
    pub actions: ActionMap,
    #[serde(default)]
    pub terms: Vec<TermCfg>,
    #[serde(default)]
    pub allowlist: Vec<String>,
}

impl FilterConfig {
    pub fn from_toml_str(s: &str, name: &str) -> Result<Self> {
        toml::from_str(s).map_err(|e| ComError::Parse {
            path: name.to_string(),
            msg: e.to_string(),
        })
    }
}

/// One accepted term hit, in original-text byte offsets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Hit {
    pub term: String,
    pub category: String,
    pub severity: Severity,
    pub action: Action,
    pub start: usize,
    pub end: usize,
}

/// The filter's decision for one message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Verdict {
    pub action: Action,
    pub hits: Vec<Hit>,
    /// Text to display: masked for `mask`, `None` when blocked.
    pub display: Option<String>,
}

/// Matching engine selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EngineKind {
    /// Reference pipeline (textbook automaton, allocating normalizer).
    Naive,
    /// Optimized pipeline (same output).
    #[default]
    Fast,
}

#[derive(Debug, Clone)]
enum Engine {
    Naive(NaiveAc),
    Fast(Box<(DenseAc, FastNormalizer)>),
}

thread_local! {
    /// Reusable per-thread buffers for the fast engine.
    static SCRATCH: RefCell<(Normalized, Vec<Match>, Vec<bool>)> = RefCell::new(Default::default());
}

/// Compiled filter.
#[derive(Debug, Clone)]
pub struct Filter {
    cfg: FilterConfig,
    n_terms: usize,
    lens: Vec<usize>,
    engine: Engine,
    states: usize,
}

impl Filter {
    pub fn new(cfg: FilterConfig) -> Result<Self> {
        Self::with_engine(cfg, EngineKind::Naive)
    }

    pub fn with_engine(cfg: FilterConfig, kind: EngineKind) -> Result<Self> {
        let mut pats: Vec<Vec<u8>> = Vec::new();
        for t in &cfg.terms {
            let n = normalize_term(&t.term);
            if n.is_empty() || n.iter().all(|&b| b == b' ') {
                return Err(ComError::Config(format!(
                    "term {:?} normalizes to nothing",
                    t.term
                )));
            }
            pats.push(n);
        }
        for a in &cfg.allowlist {
            pats.push(normalize_term(a));
        }
        let lens = pats.iter().map(|p| p.len()).collect();
        let ac = NaiveAc::new(&pats);
        let states = ac.state_count();
        let engine = match kind {
            EngineKind::Naive => Engine::Naive(ac),
            EngineKind::Fast => {
                Engine::Fast(Box::new((DenseAc::from_naive(&ac), FastNormalizer::new())))
            }
        };
        Ok(Filter {
            n_terms: cfg.terms.len(),
            cfg,
            lens,
            engine,
            states,
        })
    }

    pub fn config(&self) -> &FilterConfig {
        &self.cfg
    }

    pub fn automaton_states(&self) -> usize {
        self.states
    }

    /// Normalized pattern length of pattern `i` (terms then allowlist).
    pub fn pattern_len(&self, i: usize) -> usize {
        self.lens[i]
    }

    /// Checks one message.
    pub fn check(&self, text: &str) -> Verdict {
        match &self.engine {
            Engine::Naive(ac) => {
                let norm = normalize(text);
                let mut ms = Vec::new();
                ac.find_all(&norm.bytes, &mut ms);
                self.decide(text, &norm, &ms, false, &mut Vec::new())
            }
            Engine::Fast(fast) => SCRATCH.with(|cell| {
                let (ac, normalizer) = &**fast;
                let mut guard = cell.borrow_mut();
                let (norm, ms, marks) = &mut *guard;
                // Pass 1: fused normalize + DFA, no buffers. Most lines stop here.
                if !quick_match(ac, normalizer, text) {
                    return Verdict {
                        action: Action::Allow,
                        hits: Vec::new(),
                        display: Some(text.to_string()),
                    };
                }
                // Pass 2: full normalization with offsets for mapping/masking.
                normalizer.normalize_into(text, norm);
                ms.clear();
                ac.find_all(&norm.bytes, ms);
                self.decide(text, norm, ms, true, marks)
            }),
        }
    }

    fn decide(
        &self,
        text: &str,
        norm: &Normalized,
        ms: &[Match],
        fast: bool,
        marks: &mut Vec<bool>,
    ) -> Verdict {
        let allow: Vec<(usize, usize)> = ms
            .iter()
            .filter(|m| m.pattern as usize >= self.n_terms)
            .map(|m| (m.start, m.end))
            .collect();
        let mut hits: Vec<Hit> = Vec::new();
        let mut action = Action::Allow;
        for m in ms.iter().filter(|m| (m.pattern as usize) < self.n_terms) {
            let t = &self.cfg.terms[m.pattern as usize];
            if t.whole_word && !(norm.boundary_left(m.start) && norm.boundary_right(m.end)) {
                continue;
            }
            if allow.iter().any(|&(s, e)| s <= m.start && m.end <= e) {
                continue;
            }
            let start = norm.spans[m.start].0 as usize;
            let end = norm.spans[m.end - 1].1 as usize;
            let a = self.cfg.actions.for_severity(t.severity);
            action = action.max(a);
            hits.push(Hit {
                term: t.term.clone(),
                category: t.category.clone(),
                severity: t.severity,
                action: a,
                start,
                end,
            });
        }
        hits.sort_by(|a, b| (a.start, a.end, &a.term).cmp(&(b.start, b.end, &b.term)));
        hits.dedup_by(|a, b| a.start == b.start && a.end == b.end && a.term == b.term);
        let display = match action {
            Action::Block => None,
            Action::Mask if fast => Some(mask_fast(text, &hits, marks)),
            Action::Mask => Some(mask(text, &hits)),
            _ => Some(text.to_string()),
        };
        Verdict {
            action,
            hits,
            display,
        }
    }
}

/// Replaces every character of every hit range (with action ≥ mask) by `*`.
pub fn mask(text: &str, hits: &[Hit]) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        let masked = hits
            .iter()
            .any(|h| h.action >= Action::Mask && h.start <= i && i < h.end);
        if masked && !c.is_whitespace() {
            out.push('*');
        } else {
            out.push(c);
        }
    }
    out
}

/// Conservative fused first pass: streams normalized symbols straight into
/// the DFA without materializing the normalized text. Returns `true` if any
/// pattern (term or allowlist) *may* match. Single-letter-token merging is
/// handled by rewinding the DFA to the state saved before the speculative
/// joining space; an output seen on a speculative path also returns `true`,
/// which is safe because the exact second pass decides.
#[allow(unused_assignments)] // the macros update state that the last use may not read
fn quick_match(ac: &DenseAc, nz: &FastNormalizer, text: &str) -> bool {
    let len = text.len();
    let mut s = 0usize;
    let mut last = 0u8;
    let (mut saved_s, mut saved_last) = (0usize, 0u8);
    let (mut prev_len, mut cur_len, mut have_prev) = (0usize, 0usize, false);
    let mut i = 0usize;
    macro_rules! feed {
        ($b:expr) => {{
            let (n, out) = ac.step(s, $b);
            if out {
                return true;
            }
            s = n;
            last = $b;
        }};
    }
    macro_rules! end_token {
        () => {{
            if have_prev && prev_len == 1 && cur_len == 1 {
                let y = last;
                s = saved_s;
                last = saved_last;
                if last != y {
                    feed!(y);
                }
            }
            prev_len = cur_len;
            cur_len = 0;
            have_prev = true;
        }};
    }
    while i < len {
        let (f, w) = nz.fold_at(text, i);
        i += w;
        if f > 1 {
            if cur_len == 0 && have_prev {
                saved_s = s;
                saved_last = last;
                feed!(b' ');
            }
            if last != f {
                feed!(f);
            }
            cur_len += 1;
        } else if f == 1 && cur_len > 0 {
            end_token!();
        }
    }
    if cur_len > 0 {
        end_token!();
    }
    false
}

/// Same output as [`mask`], in O(text + hits) using a byte mark buffer.
pub fn mask_fast(text: &str, hits: &[Hit], marks: &mut Vec<bool>) -> String {
    marks.clear();
    marks.resize(text.len(), false);
    for h in hits.iter().filter(|h| h.action >= Action::Mask) {
        for m in &mut marks[h.start..h.end.min(text.len())] {
            *m = true;
        }
    }
    let mut out = String::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        if marks[i] && !c.is_whitespace() {
            out.push('*');
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
pub(crate) fn test_config() -> FilterConfig {
    FilterConfig::from_toml_str(
        r#"
allowlist = ["scampi", "scamper"]
[[terms]]
term = "badword"
category = "profanity"
severity = "medium"
[[terms]]
term = "meanie"
category = "harassment"
severity = "low"
[[terms]]
term = "scam"
category = "fraud"
severity = "high"
[[terms]]
term = "noob"
category = "harassment"
severity = "low"
whole_word = true
"#,
        "test",
    )
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_and_masking() {
        let f = Filter::new(test_config()).unwrap();
        let v = f.check("you B4D-W0RD!");
        assert_eq!(v.action, Action::Mask);
        assert_eq!(v.display.as_deref(), Some("you ********!"));
        assert_eq!(f.check("free scam here").action, Action::Block);
        assert_eq!(f.check("hello friend").action, Action::Allow);
        assert_eq!(f.check("such a meanie").action, Action::Flag);
    }

    #[test]
    fn allowlist_and_whole_word() {
        let f = Filter::new(test_config()).unwrap();
        assert_eq!(f.check("I love scampi").action, Action::Allow);
        assert_eq!(f.check("watch it scamper off").action, Action::Allow);
        assert_eq!(f.check("scampi scam").action, Action::Block);
        assert_eq!(f.check("noobtown is a place").action, Action::Allow);
        assert_eq!(f.check("you n00b").action, Action::Flag);
    }

    #[test]
    fn engines_agree_on_generated_chat() {
        let naive = Filter::with_engine(test_config(), EngineKind::Naive).unwrap();
        let fast = Filter::with_engine(test_config(), EngineKind::Fast).unwrap();
        let msgs = crate::chatgen::generate(
            &crate::chatgen::GenOptions {
                n: 3000,
                toxic_rate: 0.4,
                bots: 2,
                ..Default::default()
            },
            21,
        );
        for m in &msgs {
            assert_eq!(naive.check(&m.text), fast.check(&m.text), "{:?}", m.text);
        }
    }

    #[test]
    fn quick_pass_never_misses() {
        let fast = Filter::with_engine(test_config(), EngineKind::Fast).unwrap();
        let Engine::Fast(b) = &fast.engine else {
            unreachable!()
        };
        let (ac, nz) = (&b.0, &b.1);
        let mut r = crate::rng::Rng::new(5);
        let alphabet: Vec<char> = "scampinob ade wr0@$.-  \u{430}".chars().collect();
        let mut norm = Normalized::default();
        for _ in 0..5000 {
            let s: String = (0..r.below(20)).map(|_| *r.pick(&alphabet)).collect();
            nz.normalize_into(&s, &mut norm);
            let mut ms = Vec::new();
            ac.find_all(&norm.bytes, &mut ms);
            if !ms.is_empty() {
                assert!(quick_match(ac, nz, &s), "quick pass missed {s:?}");
            }
        }
    }

    #[test]
    fn rejects_empty_terms() {
        let mut c = test_config();
        c.terms[0].term = "...".into();
        assert!(Filter::new(c).is_err());
    }
}
