//! Cutscene timeline linting: camera coverage/overlaps/short cuts, animation
//! lane overlaps, audio/subtitle sync drift, subtitle reading speed, frame
//! alignment, event ranges and missing asset references.

use crate::error::{load_toml, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

fn d_min_cut() -> u32 {
    12
}
fn d_drift() -> f32 {
    0.1
}
fn d_cps() -> f32 {
    17.0
}

/// A timed clip on any track.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Clip {
    pub start: f32,
    pub end: f32,
    #[serde(default)]
    pub asset: Option<String>,
    /// Dialogue line id linking audio and subtitles.
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    /// Animation lane (e.g. character); clips on one lane may not overlap.
    #[serde(default)]
    pub lane: Option<String>,
}

/// A point event.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub time: f32,
    pub name: String,
}

/// Cutscene definition.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cutscene {
    pub name: String,
    pub fps: f32,
    pub duration: f32,
    #[serde(default = "d_min_cut")]
    pub min_cut_frames: u32,
    #[serde(default = "d_drift")]
    pub max_drift: f32,
    #[serde(default = "d_cps")]
    pub max_cps: f32,
    /// Asset manifest; empty disables the missing-asset check.
    #[serde(default)]
    pub assets: Vec<String>,
    #[serde(default)]
    pub camera: Vec<Clip>,
    #[serde(default)]
    pub anim: Vec<Clip>,
    #[serde(default)]
    pub audio: Vec<Clip>,
    #[serde(default)]
    pub subtitle: Vec<Clip>,
    #[serde(default)]
    pub event: Vec<Event>,
}

impl Cutscene {
    /// Load from TOML.
    pub fn load(path: &Path) -> Result<Self> {
        load_toml(path)
    }
}

/// One lint finding.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub rule: &'static str,
    pub error: bool,
    pub time: f32,
    pub message: String,
}

struct Sink(Vec<Finding>);
impl Sink {
    fn err(&mut self, rule: &'static str, time: f32, message: String) {
        self.0.push(Finding {
            rule,
            error: true,
            time,
            message,
        });
    }
    fn warn(&mut self, rule: &'static str, time: f32, message: String) {
        self.0.push(Finding {
            rule,
            error: false,
            time,
            message,
        });
    }
}

const EPS: f32 = 1e-4;

/// Indices of `clips` sorted by start time.
fn order(clips: &[Clip]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..clips.len()).collect();
    idx.sort_by(|&a, &b| clips[a].start.total_cmp(&clips[b].start));
    idx
}

fn overlaps(track: &str, rule: &'static str, clips: &[&Clip], out: &mut Sink) {
    // `clips` sorted by start: track the furthest end seen so far.
    let mut max_end = f32::NEG_INFINITY;
    for c in clips {
        if c.start < max_end - EPS {
            out.err(
                rule,
                c.start,
                format!(
                    "{track} clip at {:.3}s overlaps previous clip ending {:.3}s",
                    c.start, max_end
                ),
            );
        }
        max_end = max_end.max(c.end);
    }
}

/// Run every rule.
pub fn lint(cs: &Cutscene) -> Vec<Finding> {
    let mut out = Sink(Vec::new());
    let tracks: [(&str, &[Clip]); 4] = [
        ("camera", &cs.camera),
        ("anim", &cs.anim),
        ("audio", &cs.audio),
        ("subtitle", &cs.subtitle),
    ];
    let frame = 1.0 / cs.fps;
    for (name, clips) in tracks {
        for c in clips {
            if c.end <= c.start {
                out.err(
                    "clip-range",
                    c.start,
                    format!(
                        "{name} clip {:.3}..{:.3} has non-positive length",
                        c.start, c.end
                    ),
                );
            }
            if c.start < -EPS || c.end > cs.duration + EPS {
                out.err(
                    "clip-range",
                    c.start,
                    format!(
                        "{name} clip {:.3}..{:.3} outside 0..{}",
                        c.start, c.end, cs.duration
                    ),
                );
            }
            for t in [c.start, c.end] {
                let f = t * cs.fps;
                if (f - f.round()).abs() > 1e-3 {
                    out.warn(
                        "frame-align",
                        t,
                        format!("{name} time {t:.4}s is not on a frame boundary ({f:.3})"),
                    );
                }
            }
        }
    }
    // Camera: coverage, overlaps, short cuts.
    let cam: Vec<&Clip> = order(&cs.camera)
        .into_iter()
        .map(|i| &cs.camera[i])
        .collect();
    if cam.is_empty() {
        out.err("camera-gap", 0.0, "no camera clips".into());
    }
    overlaps("camera", "camera-overlap", &cam, &mut out);
    let mut cursor = 0.0f32;
    for c in &cam {
        if c.start > cursor + EPS {
            out.err(
                "camera-gap",
                cursor,
                format!("no camera from {cursor:.3}s to {:.3}s", c.start),
            );
        }
        cursor = cursor.max(c.end);
        let frames = ((c.end - c.start) / frame).round() as i64;
        if frames < cs.min_cut_frames as i64 {
            out.err(
                "short-cut",
                c.start,
                format!(
                    "camera cut at {:.3}s lasts {frames} frames (< {})",
                    c.start, cs.min_cut_frames
                ),
            );
        }
    }
    if !cam.is_empty() && cursor < cs.duration - EPS {
        out.err(
            "camera-gap",
            cursor,
            format!("no camera from {cursor:.3}s to end {:.3}s", cs.duration),
        );
    }
    // Animation lanes.
    let mut lanes: BTreeMap<&str, Vec<&Clip>> = BTreeMap::new();
    for i in order(&cs.anim) {
        let c = &cs.anim[i];
        lanes
            .entry(c.lane.as_deref().unwrap_or("default"))
            .or_default()
            .push(c);
    }
    for (lane, clips) in &lanes {
        overlaps(
            &format!("anim lane '{lane}'"),
            "anim-overlap",
            clips,
            &mut out,
        );
    }
    // Subtitles: overlap and reading speed.
    let subs: Vec<&Clip> = order(&cs.subtitle)
        .into_iter()
        .map(|i| &cs.subtitle[i])
        .collect();
    overlaps("subtitle", "subtitle-overlap", &subs, &mut out);
    for s in &subs {
        let chars = s.text.as_deref().map_or(0, |t| t.chars().count());
        let dur = (s.end - s.start).max(EPS);
        let cps = chars as f32 / dur;
        if cps > cs.max_cps {
            out.err(
                "reading-speed",
                s.start,
                format!(
                    "subtitle at {:.3}s needs {cps:.1} chars/s (> {})",
                    s.start, cs.max_cps
                ),
            );
        }
    }
    // Audio <-> subtitle sync by line id.
    let sub_by_line: BTreeMap<&str, &Clip> = cs
        .subtitle
        .iter()
        .filter_map(|s| s.line.as_deref().map(|l| (l, s)))
        .collect();
    let mut audio_lines = BTreeSet::new();
    for a in &cs.audio {
        let Some(line) = a.line.as_deref() else {
            continue;
        };
        audio_lines.insert(line);
        match sub_by_line.get(line) {
            None => out.warn(
                "subtitle-missing",
                a.start,
                format!("dialogue line '{line}' has no subtitle"),
            ),
            Some(s) => {
                let drift = s.start - a.start;
                if drift.abs() > cs.max_drift {
                    out.err(
                        "av-drift",
                        a.start,
                        format!(
                            "line '{line}': subtitle starts {drift:+.3}s from audio (max {})",
                            cs.max_drift
                        ),
                    );
                }
            }
        }
    }
    for (line, s) in &sub_by_line {
        if !audio_lines.contains(line) {
            out.warn(
                "audio-missing",
                s.start,
                format!("subtitle line '{line}' has no audio"),
            );
        }
    }
    // Events.
    let mut seen = BTreeSet::new();
    for e in &cs.event {
        if e.time < -EPS || e.time > cs.duration + EPS {
            out.err(
                "event-range",
                e.time,
                format!(
                    "event '{}' at {:.3}s outside 0..{}",
                    e.name, e.time, cs.duration
                ),
            );
        }
        if !seen.insert((e.name.as_str(), (e.time * cs.fps).round() as i64)) {
            out.warn(
                "event-duplicate",
                e.time,
                format!("event '{}' fires twice on the same frame", e.name),
            );
        }
    }
    // Asset references.
    if !cs.assets.is_empty() {
        let manifest: BTreeSet<&str> = cs.assets.iter().map(String::as_str).collect();
        for (name, clips) in tracks {
            for c in clips {
                if let Some(a) = c.asset.as_deref() {
                    if !manifest.contains(a) {
                        out.err(
                            "missing-asset",
                            c.start,
                            format!("{name} clip references unknown asset '{a}'"),
                        );
                    }
                }
            }
        }
    }
    out.0
        .sort_by(|a, b| a.time.total_cmp(&b.time).then(a.rule.cmp(b.rule)));
    out.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"
name = "t"
fps = 30.0
duration = 4.0
assets = ["cam_a", "cam_b", "vo_1"]
camera = [ { start = 0.0, end = 2.0, asset = "cam_a" }, { start = 2.0, end = 4.0, asset = "cam_b" } ]
audio = [ { start = 0.5, end = 1.5, asset = "vo_1", line = "L1" } ]
subtitle = [ { start = 0.5, end = 1.5, line = "L1", text = "Hello there." } ]
event = [ { time = 1.0, name = "boom" } ]
"#;

    #[test]
    fn clean_timeline_has_no_findings() {
        let cs: Cutscene = toml::from_str(GOOD).unwrap();
        let f = lint(&cs);
        assert!(f.is_empty(), "{f:?}");
    }

    #[test]
    fn detects_each_problem() {
        let mut cs: Cutscene = toml::from_str(GOOD).unwrap();
        cs.camera[1].start = 1.9; // overlap
        cs.camera[1].end = 2.1; // short cut + gap to end
        cs.subtitle[0].start = 0.9; // drift
        cs.subtitle[0].text = Some("x".repeat(200)); // reading speed
        cs.audio[0].asset = Some("vo_missing".into());
        cs.event.push(Event {
            time: 9.0,
            name: "late".into(),
        });
        let rules: BTreeSet<&str> = lint(&cs)
            .iter()
            .filter(|f| f.error)
            .map(|f| f.rule)
            .collect();
        for r in [
            "camera-overlap",
            "short-cut",
            "camera-gap",
            "av-drift",
            "reading-speed",
            "missing-asset",
            "event-range",
        ] {
            assert!(rules.contains(r), "missing {r}: {rules:?}");
        }
    }
}
