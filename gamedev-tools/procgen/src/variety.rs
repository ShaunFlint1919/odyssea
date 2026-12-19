//! Diversity metrics for generator output: uniqueness, Shannon entropy,
//! sampled pairwise edit distance, near-duplicates, mode collapse and
//! per-field uniqueness for JSON records.

use crate::fx::FxMap;
use crate::rng::Rng;
use crate::text::norm_distance;
use serde::Serialize;
use std::collections::BTreeMap;

/// Diversity report.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub samples: usize,
    pub unique: usize,
    pub unique_ratio: f64,
    /// Shannon entropy of the output distribution (bits).
    pub entropy_bits: f64,
    /// Entropy normalised by log2(samples), 0..1.
    pub entropy_norm: f64,
    /// Share of the single most common output (mode collapse indicator).
    pub mode_share: f64,
    pub mode: String,
    /// Entropy of character bigrams (bits).
    pub bigram_entropy_bits: f64,
    pub mean_pairwise_distance: f64,
    pub near_duplicate_ratio: f64,
    pub pairs_sampled: usize,
    pub mean_length: f64,
    pub length_stddev: f64,
    /// For JSON objects: unique ratio of each top-level field.
    pub field_unique_ratio: BTreeMap<String, f64>,
}

fn entropy<I: IntoIterator<Item = usize>>(counts: I, total: usize) -> f64 {
    if total == 0 {
        return 0.0;
    }
    let t = total as f64;
    counts
        .into_iter()
        .filter(|&c| c > 0)
        .map(|c| {
            let p = c as f64 / t;
            -p * p.log2()
        })
        .sum()
}

fn clip(s: &str) -> &[u8] {
    &s.as_bytes()[..s.len().min(256)]
}

fn round4(x: f64) -> f64 {
    (x * 10_000.0).round() / 10_000.0
}

/// Canonical string for a JSON value (strings as-is, others serialised with sorted keys).
pub fn canonical(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Analyse samples. `records` optionally carries the parsed JSON per sample
/// for per-field statistics. `max_pairs` pairs are sampled with `seed`.
pub fn analyze(
    samples: &[String],
    records: &[serde_json::Value],
    max_pairs: usize,
    near: f64,
    seed: u64,
) -> Report {
    let n = samples.len();
    let mut r = Report {
        samples: n,
        ..Default::default()
    };
    if n == 0 {
        return r;
    }
    let mut freq: FxMap<&str, usize> = FxMap::with_capacity_and_hasher(n, Default::default());
    for s in samples {
        *freq.entry(s.as_str()).or_insert(0) += 1;
    }
    r.unique = freq.len();
    r.unique_ratio = round4(r.unique as f64 / n as f64);
    r.entropy_bits = round4(entropy(freq.values().copied(), n));
    r.entropy_norm = if n > 1 {
        round4(r.entropy_bits / (n as f64).log2())
    } else {
        1.0
    };
    // deterministic mode: highest count, ties broken lexicographically
    let (mode, mc) = freq
        .iter()
        .map(|(k, v)| (*k, *v))
        .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(a.0)))
        .unwrap_or(("", 0));
    r.mode_share = round4(mc as f64 / n as f64);
    r.mode = mode.chars().take(80).collect();
    let mut bigrams: FxMap<(char, char), usize> = FxMap::default();
    let mut total_bg = 0;
    let mut lens = Vec::with_capacity(n);
    for s in samples {
        let mut prev = '^';
        let mut len = 0usize;
        for c in s.chars().chain(std::iter::once('$')) {
            *bigrams.entry((prev, c)).or_insert(0) += 1;
            total_bg += 1;
            prev = c;
            len += 1;
        }
        lens.push((len - 1) as f64);
    }
    r.bigram_entropy_bits = round4(entropy(bigrams.values().copied(), total_bg));
    let mean = lens.iter().sum::<f64>() / n as f64;
    r.mean_length = round4(mean);
    r.length_stddev =
        round4((lens.iter().map(|l| (l - mean).powi(2)).sum::<f64>() / n as f64).sqrt());
    // pairwise distances: all pairs if few, otherwise a seeded sample
    let all = n * (n - 1) / 2;
    let mut rng = Rng::new(seed);
    let mut row = Vec::with_capacity(258);
    let (mut sum, mut cnt, mut nearc) = (0.0, 0usize, 0usize);
    let mut visit = |i: usize, j: usize| {
        let d = norm_distance(clip(&samples[i]), clip(&samples[j]), &mut row);
        sum += d;
        cnt += 1;
        if d < near {
            nearc += 1;
        }
    };
    if all <= max_pairs {
        for i in 0..n {
            for j in i + 1..n {
                visit(i, j);
            }
        }
    } else {
        for _ in 0..max_pairs {
            let i = rng.index(n);
            let mut j = rng.index(n - 1);
            if j >= i {
                j += 1;
            }
            visit(i, j);
        }
    }
    r.pairs_sampled = cnt;
    if cnt > 0 {
        r.mean_pairwise_distance = round4(sum / cnt as f64);
        r.near_duplicate_ratio = round4(nearc as f64 / cnt as f64);
    }
    // per-field uniqueness
    let mut fields: BTreeMap<String, FxMap<String, usize>> = BTreeMap::new();
    let mut objs = 0;
    for v in records {
        if let Some(o) = v.as_object() {
            objs += 1;
            for (k, val) in o {
                *fields
                    .entry(k.clone())
                    .or_default()
                    .entry(canonical(val))
                    .or_insert(0) += 1;
            }
        }
    }
    for (k, m) in fields {
        r.field_unique_ratio
            .insert(k, round4(m.len() as f64 / objs.max(1) as f64));
    }
    r
}

/// Thresholds; a failed threshold is reported by name.
#[derive(Debug, Clone)]
pub struct Thresholds {
    pub min_unique: f64,
    pub min_entropy: f64,
    pub min_distance: f64,
    pub max_mode: f64,
    pub max_near_dup: f64,
}

/// Names and values of failed thresholds.
pub fn failures(r: &Report, t: &Thresholds) -> Vec<String> {
    let mut f = Vec::new();
    if r.samples == 0 {
        f.push("no samples".into());
        return f;
    }
    if r.unique_ratio < t.min_unique {
        f.push(format!(
            "unique_ratio {} < {}",
            r.unique_ratio, t.min_unique
        ));
    }
    if r.entropy_norm < t.min_entropy {
        f.push(format!(
            "entropy_norm {} < {}",
            r.entropy_norm, t.min_entropy
        ));
    }
    if r.mean_pairwise_distance < t.min_distance {
        f.push(format!(
            "mean_pairwise_distance {} < {}",
            r.mean_pairwise_distance, t.min_distance
        ));
    }
    if r.mode_share > t.max_mode {
        f.push(format!(
            "mode_share {} > {} (mode collapse on {:?})",
            r.mode_share, t.max_mode, r.mode
        ));
    }
    if r.near_duplicate_ratio > t.max_near_dup {
        f.push(format!(
            "near_duplicate_ratio {} > {}",
            r.near_duplicate_ratio, t.max_near_dup
        ));
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t() -> Thresholds {
        Thresholds {
            min_unique: 0.9,
            min_entropy: 0.8,
            min_distance: 0.3,
            max_mode: 0.2,
            max_near_dup: 0.2,
        }
    }

    #[test]
    fn diverse_set_passes() {
        let s: Vec<String> = [
            "korvath",
            "ilune",
            "sabremo",
            "tey",
            "dunmarrow",
            "quill",
            "ophexa",
            "zarn",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let r = analyze(&s, &[], 1000, 0.15, 1);
        assert_eq!(r.unique, 8);
        assert!((r.entropy_norm - 1.0).abs() < 1e-9);
        assert_eq!(r.pairs_sampled, 28);
        assert!(failures(&r, &t()).is_empty(), "{:?}", failures(&r, &t()));
    }

    #[test]
    fn collapsed_set_fails_and_fields() {
        let mut s: Vec<String> = vec!["goblin".into(); 8];
        s.push("goblins".into());
        s.push("orc".into());
        let recs: Vec<serde_json::Value> = s
            .iter()
            .map(|x| serde_json::json!({"name": x, "kind": "foe"}))
            .collect();
        let r = analyze(&s, &recs, 5, 0.15, 1);
        assert_eq!(r.mode, "goblin");
        assert_eq!(r.pairs_sampled, 5);
        let f = failures(&r, &t());
        assert!(f.iter().any(|x| x.starts_with("mode_share")));
        assert!(f.iter().any(|x| x.starts_with("unique_ratio")));
        assert_eq!(r.field_unique_ratio["kind"], 0.1);
    }
}
