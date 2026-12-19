//! Naming-language (conlang) generator: a seeded phonology (inventories with
//! Zipf-weighted phonemes, syllable patterns, forbidden clusters), a
//! homophone-free lexicon, affix morphology, and glossed compound names.

use crate::rng::Rng;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

/// Phonology. Pattern symbols: `C` consonant, `V` vowel, `L` liquid, `N` coda.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Phonology {
    pub consonants: Vec<String>,
    pub vowels: Vec<String>,
    #[serde(default)]
    pub liquids: Vec<String>,
    #[serde(default)]
    pub codas: Vec<String>,
    /// Syllable patterns with weights, e.g. `[["CV", 3.0], ["CVN", 1.0]]`.
    pub patterns: Vec<(String, f64)>,
    /// Substrings that may never appear in a word.
    #[serde(default)]
    pub forbidden: Vec<String>,
    #[serde(default = "three")]
    pub max_syllables: usize,
}
fn three() -> usize {
    3
}

const CONS: &[&str] = &[
    "p", "t", "k", "b", "d", "g", "m", "n", "s", "z", "f", "v", "h", "th", "sh", "ch", "kh", "w",
    "y", "j", "q", "x",
];
const VOWS: &[&str] = &[
    "a", "e", "i", "o", "u", "ae", "ai", "ei", "ou", "y", "aa", "ii",
];
const LIQ: &[&str] = &["l", "r", "rh", "ll"];
const CODA: &[&str] = &["n", "m", "r", "l", "s", "k", "t", "th", "ng", "x"];
const PATS: &[&str] = &["CV", "CVN", "V", "VN", "CLV", "CVL", "CLVN"];

fn pick_subset(rng: &mut Rng, from: &[&str], lo: usize, hi: usize) -> Vec<String> {
    let mut v: Vec<&str> = from.to_vec();
    rng.shuffle(&mut v);
    let n = rng.range_i64(lo as i64, hi.min(from.len()) as i64) as usize;
    v.into_iter().take(n).map(String::from).collect()
}

impl Phonology {
    /// Random phonology derived from the seed.
    pub fn random(rng: &mut Rng) -> Self {
        let mut patterns: Vec<(String, f64)> = vec![("CV".into(), 4.0)];
        for p in pick_subset(rng, &PATS[1..], 2, 4) {
            patterns.push((p, rng.range_f64(0.5, 2.5)));
        }
        let vowels = pick_subset(rng, VOWS, 3, 7);
        let mut forbidden: Vec<String> = vowels.iter().map(|v| format!("{v}{v}")).collect();
        forbidden.extend(["hh", "yy", "wu", "yi"].map(String::from));
        Phonology {
            consonants: pick_subset(rng, CONS, 7, 14),
            vowels,
            liquids: pick_subset(rng, LIQ, 1, 3),
            codas: pick_subset(rng, CODA, 2, 5),
            patterns,
            forbidden,
            max_syllables: 3,
        }
    }

    /// Structural problems.
    pub fn validate(&self) -> Vec<String> {
        let mut p = Vec::new();
        for (cls, v) in [("consonants", &self.consonants), ("vowels", &self.vowels)] {
            if v.is_empty() {
                p.push(format!("{cls} inventory is empty"));
            }
        }
        for (pat, w) in &self.patterns {
            if *w <= 0.0 {
                p.push(format!("pattern {pat:?} has weight <= 0"));
            }
            for ch in pat.chars() {
                let ok = match ch {
                    'C' => !self.consonants.is_empty(),
                    'V' => !self.vowels.is_empty(),
                    'L' => !self.liquids.is_empty(),
                    'N' => !self.codas.is_empty(),
                    _ => false,
                };
                if !ok {
                    p.push(format!(
                        "pattern {pat:?}: symbol '{ch}' unknown or its inventory is empty"
                    ));
                }
            }
        }
        if self.patterns.is_empty() {
            p.push("no syllable patterns".into());
        }
        if self.max_syllables == 0 {
            p.push("max_syllables must be >= 1".into());
        }
        p
    }
}

/// Zipf-like choice: earlier phonemes are more frequent.
fn zipf<'a>(rng: &mut Rng, v: &'a [String], w: &mut Vec<f64>) -> &'a str {
    w.clear();
    w.extend((0..v.len()).map(|i| 1.0 / ((i + 1) as f64).powf(0.8)));
    &v[rng.weighted(w).unwrap_or(0)]
}

/// Word generator holding scratch buffers.
pub struct Language {
    pub phon: Phonology,
    pat_w: Vec<f64>,
    scratch: Vec<f64>,
}

impl Language {
    pub fn new(phon: Phonology) -> Self {
        let pat_w = phon.patterns.iter().map(|p| p.1).collect();
        Language {
            phon,
            pat_w,
            scratch: Vec::new(),
        }
    }

    /// Generate a word of `syl` syllables into `out`; false if it hit a forbidden cluster.
    pub fn word_into(&mut self, rng: &mut Rng, syl: usize, out: &mut String) -> bool {
        out.clear();
        for _ in 0..syl {
            let pi = rng.weighted(&self.pat_w).unwrap_or(0);
            for ch in self.phon.patterns[pi].0.chars() {
                let inv = match ch {
                    'C' => &self.phon.consonants,
                    'V' => &self.phon.vowels,
                    'L' => &self.phon.liquids,
                    _ => &self.phon.codas,
                };
                out.push_str(zipf(rng, inv, &mut self.scratch));
            }
        }
        !self.phon.forbidden.iter().any(|f| out.contains(f.as_str()))
    }
}

/// Default concepts; the first third are "core" words and kept short.
pub const GLOSSES: &[&str] = &[
    "water", "fire", "stone", "sky", "sun", "moon", "star", "tree", "river", "hill", "sea", "wind",
    "king", "home", "blood", "bone", "mountain", "forest", "valley", "lake", "island", "marsh",
    "bridge", "tower", "gate", "road", "field", "shadow", "light", "iron", "gold", "silver",
    "wolf", "raven", "serpent", "stag", "bear", "hawk", "old", "new", "high", "deep", "red",
    "black", "white", "green", "holy", "lost",
];

/// A generated language.
#[derive(Debug, Clone, Serialize)]
pub struct Conlang {
    pub phonology: Phonology,
    pub morphology: BTreeMap<String, String>,
    pub lexicon: BTreeMap<String, String>,
    pub names: Vec<GlossedName>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GlossedName {
    pub name: String,
    pub gloss: String,
    pub kind: String,
}

fn is_vowel_start(s: &str, vowels: &[String]) -> bool {
    vowels.iter().any(|v| s.starts_with(v.as_str()))
}
fn is_vowel_end(s: &str, vowels: &[String]) -> bool {
    vowels.iter().any(|v| s.ends_with(v.as_str()))
}

/// Join morphemes with simple sandhi: vowel+vowel drops the second vowel,
/// identical consonant boundaries merge.
pub fn join(a: &str, b: &str, vowels: &[String]) -> String {
    if is_vowel_end(a, vowels) && is_vowel_start(b, vowels) {
        let skip = b.chars().next().map(|c| c.len_utf8()).unwrap_or(0);
        if b.len() > skip {
            return format!("{a}{}", &b[skip..]);
        }
    }
    if let (Some(x), Some(y)) = (a.chars().last(), b.chars().next()) {
        if x == y {
            return format!("{a}{}", &b[y.len_utf8()..]);
        }
    }
    format!("{a}{b}")
}

/// Generate a language: lexicon for `glosses`, affixes and `names` glossed names.
pub fn generate(
    phon: Phonology,
    glosses: &[String],
    names: usize,
    seed: u64,
    attempts: usize,
    max_name_len: usize,
) -> Result<Conlang> {
    let mut rng = Rng::new(seed);
    let mut lang = Language::new(phon);
    let mut used: HashSet<String> = HashSet::new();
    let mut buf = String::new();
    let maxs = lang.phon.max_syllables.max(1);
    let mut morph = BTreeMap::new();
    for m in ["plural", "genitive", "place", "person"] {
        let mut ok = false;
        for _ in 0..attempts {
            if lang.word_into(&mut rng, 1, &mut buf) && !used.contains(&buf) {
                used.insert(buf.clone());
                morph.insert(m.to_string(), buf.clone());
                ok = true;
                break;
            }
        }
        if !ok {
            return Err(Error::Constraint(format!(
                "could not create a distinct '{m}' affix"
            )));
        }
    }
    let mut lex = BTreeMap::new();
    let core = glosses.len() / 3;
    for (i, g) in glosses.iter().enumerate() {
        let mut ok = false;
        for a in 0..attempts {
            // core words prefer 1 syllable; widen gradually if the space is crowded
            let base = if i < core { 1 } else { 2 };
            let syl = (base + rng.index(2) + a / (attempts / 4).max(1)).min(maxs);
            if lang.word_into(&mut rng, syl, &mut buf) && !used.contains(&buf) {
                used.insert(buf.clone());
                lex.insert(g.clone(), buf.clone());
                ok = true;
                break;
            }
        }
        if !ok {
            return Err(Error::Constraint(format!(
                "no homophone-free word for '{g}' after {attempts} attempts ({} words made)",
                lex.len()
            )));
        }
    }
    let keys: Vec<&String> = lex.keys().collect();
    let v = lang.phon.vowels.clone();
    let mut out_names = Vec::with_capacity(names);
    let mut seen = HashSet::new();
    let mut tries = 0;
    while out_names.len() < names && tries < names * 200 {
        tries += 1;
        let a = keys[rng.index(keys.len())];
        let b = keys[rng.index(keys.len())];
        let (name, gloss, kind) = match rng.index(3) {
            0 => (
                join(&join(&lex[a], &lex[b], &v), &morph["place"], &v),
                format!("{a}-{b} place"),
                "place",
            ),
            1 => (
                join(&lex[a], &morph["person"], &v),
                format!("{a} one"),
                "person",
            ),
            _ => (
                join(&join(&lex[a], &morph["genitive"], &v), &lex[b], &v),
                format!("{b} of {a}"),
                "title",
            ),
        };
        if a == b
            || name.chars().count() > max_name_len
            || lang
                .phon
                .forbidden
                .iter()
                .any(|f| name.contains(f.as_str()))
            || !seen.insert(name.clone())
        {
            continue;
        }
        out_names.push(GlossedName {
            name: crate::text::capitalize(&name),
            gloss,
            kind: kind.into(),
        });
    }
    Ok(Conlang {
        phonology: lang.phon,
        morphology: morph,
        lexicon: lex,
        names: out_names,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glosses() -> Vec<String> {
        GLOSSES.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn lexicon_is_unique_and_deterministic() {
        let p = Phonology::random(&mut Rng::new(5));
        assert!(p.validate().is_empty());
        let a = generate(p.clone(), &glosses(), 20, 5, 400, 14).unwrap();
        let b = generate(p, &glosses(), 20, 5, 400, 14).unwrap();
        assert_eq!(a.lexicon, b.lexicon);
        let words: HashSet<&String> = a.lexicon.values().collect();
        assert_eq!(words.len(), GLOSSES.len());
        for w in a.lexicon.values() {
            assert!(!a.phonology.forbidden.iter().any(|f| w.contains(f.as_str())));
        }
        assert_eq!(a.names.len(), 20);
        assert!(a.names.iter().all(|n| n.name.chars().count() <= 14));
    }

    #[test]
    fn tiny_inventory_fails_and_sandhi() {
        let p = Phonology {
            consonants: vec!["t".into()],
            vowels: vec!["a".into()],
            liquids: vec![],
            codas: vec![],
            patterns: vec![("CV".into(), 1.0)],
            forbidden: vec![],
            max_syllables: 1,
        };
        assert!(matches!(
            generate(p, &glosses(), 0, 1, 50, 14),
            Err(Error::Constraint(_))
        ));
        let v = vec!["a".to_string(), "o".to_string()];
        assert_eq!(join("vela", "ondor", &v), "velandor");
        assert_eq!(join("kat", "tor", &v), "kator");
        let bad = Phonology {
            patterns: vec![("CQV".into(), 1.0)],
            ..Phonology::random(&mut Rng::new(1))
        };
        assert_eq!(bad.validate().len(), 1);
    }
}
