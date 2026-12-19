//! Crash-report deduplication by normalized stack-trace similarity.
//!
//! Frames are normalized (addresses, offsets, line numbers, generic args and
//! paths stripped; runtime/system frames dropped), then reports are compared
//! with a blend of set Jaccard similarity and normalized frame-level edit
//! distance, and clustered by single linkage (union–find).

use crate::common::{fnv1a, QaError, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CrashReport {
    pub id: String,
    #[serde(default)]
    pub message: String,
    pub stack: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct DedupConfig {
    /// Similarity in [0,1] at or above which two reports are linked.
    pub threshold: f64,
    /// Keep only the top K normalized frames.
    pub top_frames: usize,
    /// Weight of Jaccard vs. edit similarity (edit gets 1 - w).
    pub jaccard_weight: f64,
}

impl Default for DedupConfig {
    fn default() -> Self {
        DedupConfig {
            threshold: 0.7,
            top_frames: 8,
            jaccard_weight: 0.4,
        }
    }
}

const NOISE_PREFIXES: &[&str] = &[
    "std::",
    "core::",
    "alloc::",
    "__rust",
    "rust_begin_unwind",
    "libc",
    "ntdll",
    "kernel32",
    "kernelbase",
    "__libc",
    "_start",
    "abort",
    "raise",
    "pthread_",
    "msvcrt",
    "ucrtbase",
    "libsystem_",
    "<unknown>",
    "??",
];

/// Normalize one raw frame string; returns None for noise frames.
pub fn normalize_frame(raw: &str) -> Option<String> {
    let mut s = raw.trim().to_lowercase();
    // strip leading frame index "#12 " or "12: "
    let trimmed = s.trim_start_matches('#');
    let digits = trimmed.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 {
        let rest = &trimmed[digits..];
        if rest.starts_with(' ') || rest.starts_with(':') {
            s = rest.trim_start_matches([':', ' ']).to_string();
        }
    }
    // gdb style "0xADDR in func"
    if s.starts_with("0x") {
        s = s
            .split_once(' ')
            .map(|(_, r)| r.to_string())
            .unwrap_or_default();
    }
    if let Some(r) = s.strip_prefix("in ") {
        s = r.to_string();
    }
    // strip " at path:line" / " (path:line)" suffixes
    for sep in [" at ", " ("] {
        if let Some(i) = s.find(sep) {
            s.truncate(i);
        }
    }
    // remove generic/template arguments
    let mut out = String::with_capacity(s.len());
    let mut depth = 0i32;
    for c in s.chars() {
        match c {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    // drop hex addresses and +0x offsets, trailing hash suffixes (::h1234abcd)
    let tokens: Vec<String> = out
        .split_whitespace()
        .filter(|t| !t.starts_with("0x") && !t.starts_with("+0x"))
        .map(|t| {
            let t = match t.find("+0x") {
                Some(i) => &t[..i],
                None => t,
            };
            match t.rfind("::h") {
                Some(i) if t[i + 3..].chars().all(|c| c.is_ascii_hexdigit()) && t.len() - i > 8 => {
                    t[..i].to_string()
                }
                _ => t.to_string(),
            }
        })
        .collect();
    let mut s = tokens.join(" ");
    // module!function -> function ; strip path to basename
    if let Some(i) = s.rfind('!') {
        s = s[i + 1..].to_string();
    }
    if let Some(i) = s.rfind(['/', '\\']) {
        s = s[i + 1..].to_string();
    }
    // strip trailing ":123" line numbers
    while let Some(i) = s.rfind(':') {
        if i + 1 < s.len() && s[i + 1..].chars().all(|c| c.is_ascii_digit()) {
            s.truncate(i);
        } else {
            break;
        }
    }
    let s = s.trim().trim_end_matches("()").to_string();
    if s.is_empty() || NOISE_PREFIXES.iter().any(|p| s.starts_with(p)) {
        None
    } else {
        Some(s)
    }
}

pub fn normalize_stack(stack: &[String], top: usize) -> Vec<String> {
    stack
        .iter()
        .filter_map(|f| normalize_frame(f))
        .take(top)
        .collect()
}

fn edit_distance(a: &[String], b: &[String]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// Similarity in [0,1] between two normalized stacks.
pub fn similarity(a: &[String], b: &[String], jaccard_weight: f64) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let sa: BTreeSet<&String> = a.iter().collect();
    let sb: BTreeSet<&String> = b.iter().collect();
    let inter = sa.intersection(&sb).count() as f64;
    let union = sa.union(&sb).count() as f64;
    let jac = if union > 0.0 { inter / union } else { 0.0 };
    let ed = 1.0 - edit_distance(a, b) as f64 / a.len().max(b.len()) as f64;
    jaccard_weight * jac + (1.0 - jaccard_weight) * ed
}

/// [`similarity`] over interned stacks: `(frames, sorted distinct frames)`.
/// Same counts and the same float expressions, so the same value.
fn similarity_ids(
    (a, sa): (&[u32], &[u32]),
    (b, sb): (&[u32], &[u32]),
    jaccard_weight: f64,
    row: &mut Vec<usize>,
) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let (mut i, mut j, mut inter) = (0, 0, 0usize);
    while i < sa.len() && j < sb.len() {
        match sa[i].cmp(&sb[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                inter += 1;
                i += 1;
                j += 1;
            }
        }
    }
    let union = (sa.len() + sb.len() - inter) as f64;
    let inter = inter as f64;
    let jac = if union > 0.0 { inter / union } else { 0.0 };
    // single-row edit distance
    row.clear();
    row.extend(0..=b.len());
    for (i, &ai) in a.iter().enumerate() {
        let mut diag = row[0];
        row[0] = i + 1;
        for (j, &bj) in b.iter().enumerate() {
            let cost = usize::from(ai != bj);
            let v = (row[j + 1] + 1).min(row[j] + 1).min(diag + cost);
            diag = row[j + 1];
            row[j + 1] = v;
        }
    }
    let ed = 1.0 - row[b.len()] as f64 / a.len().max(b.len()) as f64;
    jaccard_weight * jac + (1.0 - jaccard_weight) * ed
}

/// Stable signature from the top three normalized frames.
pub fn signature(frames: &[String]) -> String {
    let key = frames.iter().take(3).cloned().collect::<Vec<_>>().join("|");
    format!("{:016x}", fnv1a(key.as_bytes()))
}

#[derive(Debug, Clone, Serialize)]
pub struct Cluster {
    pub signature: String,
    pub count: usize,
    pub top_frames: Vec<String>,
    pub report_ids: Vec<String>,
    pub sample_message: String,
    pub is_new: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DedupReport {
    pub reports: usize,
    pub clusters: Vec<Cluster>,
    pub new_signatures: Vec<String>,
}

fn find(p: &mut [usize], i: usize) -> usize {
    let mut r = i;
    while p[r] != r {
        r = p[r];
    }
    let mut c = i;
    while p[c] != r {
        let n = p[c];
        p[c] = r;
        c = n;
    }
    r
}

pub fn parse_reports(text: &str) -> Result<Vec<CrashReport>> {
    serde_json::from_str(text).map_err(|e| QaError::Parse(format!("crash reports: {e}")))
}

pub fn dedup(
    reports: &[CrashReport],
    cfg: &DedupConfig,
    baseline: &BTreeSet<String>,
) -> DedupReport {
    let norm: Vec<Vec<String>> = reports
        .iter()
        .map(|r| normalize_stack(&r.stack, cfg.top_frames))
        .collect();
    let n = reports.len();
    // Frames interned to integer ids (equal ids <=> equal strings), plus each
    // stack's sorted distinct ids for the Jaccard term.
    let mut ids: HashMap<&str, u32> = HashMap::new();
    let interned: Vec<Vec<u32>> = norm
        .iter()
        .map(|st| {
            st.iter()
                .map(|f| {
                    let next = ids.len() as u32;
                    *ids.entry(f.as_str()).or_insert(next)
                })
                .collect()
        })
        .collect();
    let sets: Vec<Vec<u32>> = interned
        .iter()
        .map(|st| {
            let mut v = st.clone();
            v.sort_unstable();
            v.dedup();
            v
        })
        .collect();
    let mut parent: Vec<usize> = (0..n).collect();
    let mut row: Vec<usize> = Vec::new();
    for i in 0..n {
        for j in (i + 1)..n {
            // single linkage only cares about the partition: a pair already in
            // one component cannot change it, so its similarity is not needed
            let (a, b) = (find(&mut parent, i), find(&mut parent, j));
            if a == b {
                continue;
            }
            let sim = similarity_ids(
                (&interned[i], &sets[i]),
                (&interned[j], &sets[j]),
                cfg.jaccard_weight,
                &mut row,
            );
            if sim >= cfg.threshold {
                parent[b.max(a)] = a.min(b);
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..n {
        let r = find(&mut parent, i);
        groups.entry(r).or_default().push(i);
    }
    let mut clusters: Vec<Cluster> = groups
        .values()
        .map(|members| {
            // representative = the most common normalized stack (ties: first)
            let mut freq: BTreeMap<&Vec<String>, usize> = BTreeMap::new();
            for &m in members {
                *freq.entry(&norm[m]).or_default() += 1;
            }
            let rep_stack = members
                .iter()
                .map(|&m| &norm[m])
                .max_by_key(|s| {
                    (
                        freq[s],
                        std::cmp::Reverse(members.iter().position(|&m| &norm[m] == *s)),
                    )
                })
                .cloned()
                .unwrap_or_default();
            let sig = signature(&rep_stack);
            let member_sigs: BTreeSet<String> =
                members.iter().map(|&m| signature(&norm[m])).collect();
            let known = member_sigs.iter().any(|s| baseline.contains(s));
            Cluster {
                is_new: !known,
                signature: sig,
                count: members.len(),
                top_frames: rep_stack.iter().take(3).cloned().collect(),
                report_ids: members.iter().map(|&m| reports[m].id.clone()).collect(),
                sample_message: reports[members[0]].message.clone(),
            }
        })
        .collect();
    clusters.sort_by(|a, b| b.count.cmp(&a.count).then(a.signature.cmp(&b.signature)));
    let new_signatures = if baseline.is_empty() {
        Vec::new()
    } else {
        clusters
            .iter()
            .filter(|c| c.is_new)
            .map(|c| c.signature.clone())
            .collect()
    };
    DedupReport {
        reports: n,
        clusters,
        new_signatures,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn frame_normalization() {
        assert_eq!(
            normalize_frame(
                "#3 0x00007ff6a1 in Game::Physics::Step<float>(int) at src/physics.cpp:120"
            )
            .as_deref(),
            Some("game::physics::step(int)")
        );
        assert_eq!(
            normalize_frame("game.exe!Render::Draw+0x1a").as_deref(),
            Some("render::draw")
        );
        assert_eq!(normalize_frame("std::panicking::begin_panic"), None);
        assert_eq!(
            normalize_frame("  5: mygame::ai::think::h0123456789abcdef").as_deref(),
            Some("mygame::ai::think")
        );
    }

    #[test]
    fn similar_traces_cluster_and_baseline_marks_new() {
        let reports = vec![
            CrashReport {
                id: "a".into(),
                message: "x".into(),
                stack: st(&["0x1 ai::think at a.cpp:1", "ai::tick", "main"]),
            },
            CrashReport {
                id: "b".into(),
                message: "x".into(),
                stack: st(&["0x9 ai::think at a.cpp:7", "ai::tick", "main"]),
            },
            CrashReport {
                id: "c".into(),
                message: "y".into(),
                stack: st(&["render::draw", "render::frame", "main"]),
            },
        ];
        let r = dedup(&reports, &DedupConfig::default(), &BTreeSet::new());
        assert_eq!(r.clusters.len(), 2);
        assert_eq!(r.clusters[0].count, 2);
        let base: BTreeSet<String> = [r.clusters[0].signature.clone()].into_iter().collect();
        let r2 = dedup(&reports, &DedupConfig::default(), &base);
        assert_eq!(r2.new_signatures.len(), 1);
    }

    #[test]
    fn similarity_bounds() {
        let a = st(&["a", "b", "c"]);
        assert!((similarity(&a, &a, 0.4) - 1.0).abs() < 1e-9);
        assert!(similarity(&a, &st(&["x", "y", "z"]), 0.4) < 1e-9);
    }
}
