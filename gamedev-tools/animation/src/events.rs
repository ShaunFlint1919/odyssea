//! Animation event-track linter: range, duplicates, ordering, required
//! events per clip tag, and footstep timing against foot-contact curves
//! (given explicitly or derived from a BVH/JSON clip via FK).

use crate::bvh::load_clip;
use crate::common::{Report, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub name: String,
    pub time: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ClipEvents {
    pub name: String,
    /// Length in seconds.
    pub length: f64,
    #[serde(default = "default_fps")]
    pub fps: f64,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, rename = "loop")]
    pub looping: bool,
    #[serde(default)]
    pub events: Vec<Event>,
    /// Contact curves (0..1) sampled at `fps`, keyed by curve name.
    #[serde(default)]
    pub curves: BTreeMap<String, Vec<f64>>,
    /// Optional motion source: derive curves from joint heights.
    #[serde(default)]
    pub source: Option<String>,
    /// curve name -> joint name, used with `source`.
    #[serde(default)]
    pub contact_joints: BTreeMap<String, String>,
    #[serde(default = "default_contact_height")]
    pub contact_height: f64,
}

fn default_fps() -> f64 {
    30.0
}
fn default_contact_height() -> f64 {
    0.5
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Rules {
    #[serde(default)]
    pub required_by_tag: BTreeMap<String, Vec<String>>,
    /// event name -> contact curve name it must align with.
    #[serde(default)]
    pub contact_events: BTreeMap<String, String>,
    #[serde(default = "default_tol")]
    pub tolerance: f64,
    #[serde(default = "default_dup")]
    pub duplicate_window: f64,
    #[serde(default)]
    pub known_events: Vec<String>,
}

fn default_tol() -> f64 {
    0.05
}
fn default_dup() -> f64 {
    0.02
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventsFile {
    #[serde(default)]
    pub rules: Rules,
    pub clips: Vec<ClipEvents>,
}

/// Fill `curves` from `source` + `contact_joints` (heights relative to the
/// lowest contact joint). Paths resolve relative to `base`.
pub fn derive_curves(clip: &mut ClipEvents, base: &Path) -> Result<()> {
    let Some(src) = &clip.source else {
        return Ok(());
    };
    let motion = load_clip(&base.join(src))?;
    motion.check_structure()?;
    let wp = motion.world_positions();
    let mut idx = Vec::new();
    for (curve, joint) in &clip.contact_joints {
        let j = motion.joint_index(joint).ok_or_else(|| {
            crate::common::AnimError::Invalid(format!(
                "clip '{}': joint '{joint}' not in {src}",
                clip.name
            ))
        })?;
        idx.push((curve.clone(), j));
    }
    let ground = idx
        .iter()
        .flat_map(|&(_, j)| wp.iter().map(move |f| f[j].y))
        .fold(f64::INFINITY, f64::min);
    for (curve, j) in idx {
        let c = wp
            .iter()
            .map(|f| {
                if f[j].y - ground <= clip.contact_height {
                    1.0
                } else {
                    0.0
                }
            })
            .collect();
        clip.curves.insert(curve, c);
    }
    clip.fps = motion.fps();
    clip.length = motion.duration();
    Ok(())
}

/// Times (seconds) where a contact curve rises through 0.5.
pub fn contact_onsets(curve: &[f64], fps: f64, looping: bool) -> Vec<f64> {
    let mut out = Vec::new();
    let n = curve.len();
    if n < 2 || fps <= 0.0 {
        return out;
    }
    for f in 1..n {
        let (a, b) = (curve[f - 1], curve[f]);
        if a < 0.5 && b >= 0.5 {
            let t = (0.5 - a) / (b - a);
            out.push((f as f64 - 1.0 + t) / fps);
        }
    }
    // A looping clip that starts planted after ending lifted has an onset at 0.
    if looping && curve[n - 1] < 0.5 && curve[0] >= 0.5 {
        out.push(0.0);
    }
    out
}

fn time_dist(a: f64, b: f64, length: f64, looping: bool) -> f64 {
    let d = (a - b).abs();
    if looping && length > 0.0 {
        d.min(length - d).abs()
    } else {
        d
    }
}

pub fn lint(file: &EventsFile) -> Report {
    let mut r = Report::default();
    let rules = &file.rules;
    for c in &file.clips {
        let cn = &c.name;
        if !(c.length > 0.0) {
            r.error("bad-length", format!("clip '{cn}' length {}", c.length));
            continue;
        }
        let eps = 1e-6;
        for e in &c.events {
            if !(e.time >= -eps && e.time <= c.length + eps) {
                r.error(
                    "out-of-range",
                    format!(
                        "'{cn}': '{}' at {:.3}s outside [0, {:.3}]",
                        e.name, e.time, c.length
                    ),
                );
            }
            if !rules.known_events.is_empty() && !rules.known_events.contains(&e.name) {
                r.warn(
                    "unknown-event",
                    format!("'{cn}': '{}' is not a known event", e.name),
                );
            }
        }
        if c.events.windows(2).any(|w| w[1].time < w[0].time) {
            r.warn("unsorted", format!("'{cn}': events are not sorted by time"));
        }
        let mut by_name: HashMap<&str, Vec<f64>> = HashMap::new();
        for e in &c.events {
            by_name.entry(e.name.as_str()).or_default().push(e.time);
        }
        for (name, times) in &mut by_name {
            times.sort_by(f64::total_cmp);
            for w in times.windows(2) {
                if w[1] - w[0] <= rules.duplicate_window {
                    r.error(
                        "duplicate-event",
                        format!("'{cn}': '{name}' at {:.3}s and {:.3}s", w[0], w[1]),
                    );
                }
            }
            if c.looping && times.len() > 1 {
                let wrap = times[0] + c.length - times[times.len() - 1];
                if wrap <= rules.duplicate_window {
                    r.error(
                        "duplicate-event",
                        format!("'{cn}': '{name}' repeats across the loop seam"),
                    );
                }
            }
        }
        for tag in &c.tags {
            for req in rules.required_by_tag.get(tag).into_iter().flatten() {
                if !by_name.contains_key(req.as_str()) {
                    r.error(
                        "missing-required",
                        format!("'{cn}' (tag '{tag}') has no '{req}' event"),
                    );
                }
            }
        }
        // Footstep timing vs contact curves.
        for (event, curve_name) in &rules.contact_events {
            let Some(curve) = c.curves.get(curve_name) else {
                if by_name.contains_key(event.as_str()) {
                    r.warn(
                        "missing-curve",
                        format!("'{cn}': no curve '{curve_name}' to check '{event}'"),
                    );
                }
                continue;
            };
            let expected = (c.length * c.fps).round() as usize + 1;
            if curve.len().abs_diff(expected) > 1 {
                r.warn(
                    "curve-length",
                    format!(
                        "'{cn}': curve '{curve_name}' has {} samples, expected ~{expected}",
                        curve.len()
                    ),
                );
            }
            let onsets = contact_onsets(curve, c.fps, c.looping);
            let times = by_name.get(event.as_str()).cloned().unwrap_or_default();
            for &t in &times {
                let near = onsets
                    .iter()
                    .map(|&o| time_dist(o, t, c.length, c.looping))
                    .fold(f64::INFINITY, f64::min);
                if near > rules.tolerance {
                    r.error(
                        "event-off-contact",
                        format!(
                            "'{cn}': '{event}' at {t:.3}s is {} from any '{curve_name}' contact",
                            if near.is_finite() {
                                format!("{near:.3}s")
                            } else {
                                "far".into()
                            }
                        ),
                    );
                }
            }
            for &o in &onsets {
                if !times
                    .iter()
                    .any(|&t| time_dist(o, t, c.length, c.looping) <= rules.tolerance)
                {
                    r.error(
                        "missing-contact-event",
                        format!("'{cn}': '{curve_name}' contact at {o:.3}s has no '{event}'"),
                    );
                }
            }
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(events: Vec<(&str, f64)>) -> EventsFile {
        let mut curve = vec![0.0; 31];
        for v in curve.iter_mut().skip(10).take(10) {
            *v = 1.0;
        }
        EventsFile {
            rules: Rules {
                required_by_tag: [("locomotion".to_string(), vec!["step".to_string()])].into(),
                contact_events: [("step".to_string(), "L".to_string())].into(),
                tolerance: 0.05,
                duplicate_window: 0.02,
                known_events: vec![],
            },
            clips: vec![ClipEvents {
                name: "walk".into(),
                length: 1.0,
                fps: 30.0,
                tags: vec!["locomotion".into()],
                looping: true,
                events: events
                    .into_iter()
                    .map(|(n, t)| Event {
                        name: n.into(),
                        time: t,
                    })
                    .collect(),
                curves: [("L".to_string(), curve)].into(),
                ..Default::default()
            }],
        }
    }

    #[test]
    fn onset_detection() {
        let o = contact_onsets(&[0.0, 0.0, 1.0, 1.0, 0.0], 10.0, false);
        assert_eq!(o.len(), 1);
        assert!((o[0] - 0.15).abs() < 1e-9);
        assert_eq!(contact_onsets(&[1.0, 1.0, 0.0], 10.0, true), vec![0.0]);
    }

    #[test]
    fn aligned_footstep_passes() {
        // Contact rises between frames 9 and 10 -> 9.5/30 s.
        let r = lint(&file(vec![("step", 9.5 / 30.0)]));
        assert_eq!(r.errors(), 0, "{}", r.render());
    }

    #[test]
    fn misaligned_duplicate_and_range_errors() {
        let r = lint(&file(vec![("step", 0.6), ("step", 0.61), ("step", 1.5)]));
        assert!(r.has_code("event-off-contact"));
        assert!(r.has_code("duplicate-event"));
        assert!(r.has_code("out-of-range"));
        assert!(r.has_code("missing-contact-event"));
        let r2 = lint(&file(vec![]));
        assert!(r2.has_code("missing-required"));
    }
}
