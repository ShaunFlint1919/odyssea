//! Retarget bone-map validator: missing/duplicate mappings, hierarchy-order
//! mismatches, left/right swaps and per-segment scale-ratio outliers.

use crate::bvh::{load_clip, Joint};
use crate::common::{load_structured, Report, Result, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
pub struct MappingFile {
    /// Path to the source skeleton (BVH, clip JSON or skeleton JSON).
    pub source: String,
    pub target: String,
    /// source bone name -> target bone name
    pub map: BTreeMap<String, String>,
    /// Target bones that must be mapped.
    #[serde(default)]
    pub required: Vec<String>,
    /// Allowed relative deviation of a segment's scale from the median.
    #[serde(default = "default_tol")]
    pub scale_tolerance: f64,
}

fn default_tol() -> f64 {
    0.25
}

#[derive(Debug, Clone, Deserialize)]
struct SkeletonFile {
    joints: Vec<Joint>,
}

pub fn load_skeleton(path: &Path) -> Result<Vec<Joint>> {
    if path.extension().and_then(|e| e.to_str()) == Some("bvh") {
        Ok(load_clip(path)?.joints)
    } else {
        Ok(load_structured::<SkeletonFile>(path)?.joints)
    }
}

/// Rest-pose world positions (offsets accumulated, no rotation).
pub fn rest_positions(joints: &[Joint]) -> Vec<Vec3> {
    let mut p = vec![Vec3::ZERO; joints.len()];
    for (i, j) in joints.iter().enumerate() {
        p[i] = match j.parent {
            Some(par) if par < i => p[par] + j.offset,
            _ => j.offset,
        };
    }
    p
}

fn is_ancestor(joints: &[Joint], anc: usize, mut j: usize) -> bool {
    let mut guard = 0;
    while let Some(p) = joints[j].parent {
        if p == anc {
            return true;
        }
        if p >= joints.len() || guard > joints.len() {
            return false;
        }
        j = p;
        guard += 1;
    }
    false
}

fn side(name: &str) -> Option<char> {
    let l = name.to_ascii_lowercase();
    if l.contains("left") || l.ends_with("_l") || l.starts_with("l_") || l.ends_with(".l") {
        Some('L')
    } else if l.contains("right") || l.ends_with("_r") || l.starts_with("r_") || l.ends_with(".r") {
        Some('R')
    } else {
        None
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Segment {
    pub source: String,
    pub target: String,
    pub source_length: f64,
    pub target_length: f64,
    pub ratio: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RetargetReport {
    pub mapped: usize,
    pub source_bones: usize,
    pub target_bones: usize,
    pub median_scale: f64,
    pub segments: Vec<Segment>,
    pub report: Report,
}

pub fn check(m: &MappingFile, src: &[Joint], tgt: &[Joint]) -> RetargetReport {
    let mut r = Report::default();
    let si: HashMap<&str, usize> = src
        .iter()
        .enumerate()
        .map(|(i, j)| (j.name.as_str(), i))
        .collect();
    let ti: HashMap<&str, usize> = tgt
        .iter()
        .enumerate()
        .map(|(i, j)| (j.name.as_str(), i))
        .collect();
    // Resolved pairs (source idx -> target idx).
    let mut pairs: HashMap<usize, usize> = HashMap::new();
    let mut used_targets: HashMap<&str, &str> = HashMap::new();
    for (s, t) in &m.map {
        let (a, b) = (si.get(s.as_str()), ti.get(t.as_str()));
        if a.is_none() {
            r.error(
                "unknown-source-bone",
                format!("'{s}' is not in the source skeleton"),
            );
        }
        if b.is_none() {
            r.error(
                "unknown-target-bone",
                format!("'{t}' (from '{s}') is not in the target skeleton"),
            );
        }
        if let Some(prev) = used_targets.insert(t.as_str(), s.as_str()) {
            r.error(
                "duplicate-target",
                format!("'{t}' is mapped from both '{prev}' and '{s}'"),
            );
            continue;
        }
        if let (Some(&a), Some(&b)) = (a, b) {
            pairs.insert(a, b);
            if let (Some(x), Some(y)) = (side(s), side(t)) {
                if x != y {
                    r.warn("side-swap", format!("'{s}' ({x}) maps to '{t}' ({y})"));
                }
            }
        }
    }
    for req in &m.required {
        if !ti.contains_key(req.as_str()) {
            r.error(
                "unknown-target-bone",
                format!("required '{req}' is not in the target skeleton"),
            );
        } else if !used_targets.contains_key(req.as_str()) {
            r.error(
                "unmapped-required",
                format!("required target bone '{req}' has no source"),
            );
        }
    }
    if let Some(root) = src.iter().position(|j| j.parent.is_none()) {
        if !pairs.contains_key(&root) {
            r.error(
                "root-unmapped",
                format!("source root '{}' is not mapped", src[root].name),
            );
        }
    }
    // Hierarchy order + segment scale against the nearest mapped ancestor.
    let (sp, tp) = (rest_positions(src), rest_positions(tgt));
    let mut segments = Vec::new();
    let mut order: Vec<usize> = pairs.keys().copied().collect();
    order.sort_unstable();
    for &b in &order {
        let bt = pairs[&b];
        let mut anc = src[b].parent;
        while let Some(a) = anc {
            if pairs.contains_key(&a) {
                break;
            }
            anc = if a < src.len() { src[a].parent } else { None };
        }
        let Some(a) = anc else { continue };
        let at = pairs[&a];
        if !is_ancestor(tgt, at, bt) {
            r.error(
                "hierarchy-mismatch",
                format!(
                    "'{}' is under '{}' in the source but '{}' is not under '{}' in the target",
                    src[b].name, src[a].name, tgt[bt].name, tgt[at].name
                ),
            );
            continue;
        }
        let (ls, lt) = (sp[a].distance(sp[b]), tp[at].distance(tp[bt]));
        if ls > 1e-6 && lt > 1e-9 {
            segments.push(Segment {
                source: src[b].name.clone(),
                target: tgt[bt].name.clone(),
                source_length: ls,
                target_length: lt,
                ratio: lt / ls,
            });
        } else if (ls > 1e-6) != (lt > 1e-9) {
            r.warn(
                "zero-length-segment",
                format!(
                    "segment ending at '{}'/'{}' is zero-length on one side",
                    src[b].name, tgt[bt].name
                ),
            );
        }
    }
    let mut ratios: Vec<f64> = segments.iter().map(|s| s.ratio).collect();
    ratios.sort_by(f64::total_cmp);
    let median = if ratios.is_empty() {
        1.0
    } else {
        ratios[ratios.len() / 2]
    };
    for s in &segments {
        let dev = (s.ratio / median - 1.0).abs();
        if dev > m.scale_tolerance * 2.0 {
            r.error(
                "scale-outlier",
                format!(
                    "'{}'->'{}' scale {:.3} deviates {:.0}% from median {:.3}",
                    s.source,
                    s.target,
                    s.ratio,
                    dev * 100.0,
                    median
                ),
            );
        } else if dev > m.scale_tolerance {
            r.warn(
                "scale-outlier",
                format!(
                    "'{}'->'{}' scale {:.3} vs median {:.3}",
                    s.source, s.target, s.ratio, median
                ),
            );
        }
    }
    RetargetReport {
        mapped: pairs.len(),
        source_bones: src.len(),
        target_bones: tgt.len(),
        median_scale: median,
        segments,
        report: r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sk(spec: &[(&str, Option<usize>, [f64; 3])]) -> Vec<Joint> {
        spec.iter()
            .map(|(n, p, o)| Joint {
                name: n.to_string(),
                parent: *p,
                offset: (*o).into(),
                channels: vec![],
                end_site: None,
            })
            .collect()
    }

    fn mapping(pairs: &[(&str, &str)]) -> MappingFile {
        MappingFile {
            source: String::new(),
            target: String::new(),
            map: pairs
                .iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
            required: vec!["pelvis".into()],
            scale_tolerance: 0.2,
        }
    }

    #[test]
    fn uniform_scale_passes() {
        let s = sk(&[
            ("Hips", None, [0.0, 90.0, 0.0]),
            ("Spine", Some(0), [0.0, 10.0, 0.0]),
            ("Head", Some(1), [0.0, 50.0, 0.0]),
        ]);
        let t = sk(&[
            ("pelvis", None, [0.0, 0.9, 0.0]),
            ("spine", Some(0), [0.0, 0.1, 0.0]),
            ("head", Some(1), [0.0, 0.5, 0.0]),
        ]);
        let rep = check(
            &mapping(&[("Hips", "pelvis"), ("Spine", "spine"), ("Head", "head")]),
            &s,
            &t,
        );
        assert_eq!(
            rep.report.errors() + rep.report.warnings(),
            0,
            "{}",
            rep.report.render()
        );
        assert!((rep.median_scale - 0.01).abs() < 1e-9);
    }

    #[test]
    fn detects_hierarchy_duplicates_and_scale() {
        let s = sk(&[
            ("Hips", None, [0.0; 3]),
            ("Spine", Some(0), [0.0, 10.0, 0.0]),
            ("Head", Some(1), [0.0, 50.0, 0.0]),
            ("LeftArm", Some(1), [20.0, 0.0, 0.0]),
        ]);
        let t = sk(&[
            ("pelvis", None, [0.0; 3]),
            ("spine", Some(0), [0.0, 10.0, 0.0]),
            ("head", Some(0), [0.0, 500.0, 0.0]),
            ("arm_r", Some(1), [20.0, 0.0, 0.0]),
        ]);
        let rep = check(
            &mapping(&[
                ("Hips", "pelvis"),
                ("Spine", "spine"),
                ("Head", "head"),
                ("LeftArm", "arm_r"),
                ("Nope", "ghost"),
            ]),
            &s,
            &t,
        );
        let r = &rep.report;
        assert!(r.has_code("hierarchy-mismatch"));
        assert!(r.has_code("unknown-source-bone"));
        assert!(r.has_code("side-swap"));
    }

    #[test]
    fn detects_duplicate_targets_and_missing_required() {
        let s = sk(&[
            ("Hips", None, [0.0; 3]),
            ("A", Some(0), [0.0, 10.0, 0.0]),
            ("B", Some(0), [0.0, 10.0, 0.0]),
        ]);
        let t = sk(&[
            ("root", None, [0.0; 3]),
            ("x", Some(0), [0.0, 0.1, 0.0]),
            ("pelvis", Some(0), [0.0; 3]),
        ]);
        let rep = check(
            &mapping(&[("Hips", "root"), ("A", "x"), ("B", "x")]),
            &s,
            &t,
        );
        assert!(rep.report.has_code("duplicate-target"));
        assert!(rep.report.has_code("unmapped-required"));
    }
}
