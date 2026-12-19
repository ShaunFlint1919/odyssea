//! 2D sprite-animation timeline validator: frame durations, sheet bounds,
//! declared frame ranges, loop/ping-pong cycle lengths, tick alignment and
//! hitbox frames vs attack windows.

use crate::common::Report;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayMode {
    Once,
    Loop,
    PingPong,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Frame {
    pub index: u32,
    pub duration_ms: f64,
    #[serde(default)]
    pub hitbox: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Window {
    pub start_ms: f64,
    pub end_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Animation {
    pub name: String,
    pub mode: PlayMode,
    pub frames: Vec<Frame>,
    /// Inclusive sheet-index range this animation is expected to cover.
    #[serde(default)]
    pub range: Option<[u32; 2]>,
    #[serde(default)]
    pub attack_windows: Vec<Window>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sheet {
    pub name: String,
    pub frame_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Timeline {
    pub sheet: Sheet,
    /// Engine tick; durations that are not multiples are flagged.
    #[serde(default)]
    pub tick_ms: Option<f64>,
    pub animations: Vec<Animation>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AnimSummary {
    pub name: String,
    pub mode: PlayMode,
    pub frames: usize,
    /// Single pass through the frame list.
    pub pass_ms: f64,
    /// One full cycle (ping-pong excludes repeated endpoints).
    pub cycle_ms: f64,
    pub hitbox_frames: usize,
}

/// Frame start times for one forward pass.
pub fn frame_starts(a: &Animation) -> Vec<f64> {
    let mut t = 0.0;
    a.frames
        .iter()
        .map(|f| {
            let s = t;
            t += f.duration_ms.max(0.0);
            s
        })
        .collect()
}

pub fn cycle_ms(a: &Animation) -> f64 {
    let pass: f64 = a.frames.iter().map(|f| f.duration_ms.max(0.0)).sum();
    match a.mode {
        PlayMode::Once | PlayMode::Loop => pass,
        PlayMode::PingPong if a.frames.len() >= 2 => {
            let first = a.frames[0].duration_ms.max(0.0);
            let last = a.frames[a.frames.len() - 1].duration_ms.max(0.0);
            2.0 * pass - first - last
        }
        PlayMode::PingPong => pass,
    }
}

pub fn summarize(t: &Timeline) -> Vec<AnimSummary> {
    t.animations
        .iter()
        .map(|a| AnimSummary {
            name: a.name.clone(),
            mode: a.mode,
            frames: a.frames.len(),
            pass_ms: a.frames.iter().map(|f| f.duration_ms.max(0.0)).sum(),
            cycle_ms: cycle_ms(a),
            hitbox_frames: a.frames.iter().filter(|f| f.hitbox).count(),
        })
        .collect()
}

pub fn lint(t: &Timeline) -> Report {
    let mut r = Report::default();
    let mut used = vec![false; t.sheet.frame_count as usize];
    let mut names = std::collections::HashSet::new();
    if let Some(tick) = t.tick_ms {
        if !(tick > 0.0) {
            r.error("bad-tick", format!("tick_ms {tick} must be > 0"));
        }
    }
    for a in &t.animations {
        let an = &a.name;
        if !names.insert(an.as_str()) {
            r.error("duplicate-animation", format!("'{an}' declared twice"));
        }
        if a.frames.is_empty() {
            r.error("empty-animation", format!("'{an}' has no frames"));
            continue;
        }
        for (i, f) in a.frames.iter().enumerate() {
            if !(f.duration_ms > 0.0 && f.duration_ms.is_finite()) {
                r.error(
                    "bad-duration",
                    format!("'{an}' frame #{i} duration {} ms", f.duration_ms),
                );
            }
            match used.get_mut(f.index as usize) {
                Some(u) => *u = true,
                None => r.error(
                    "frame-out-of-sheet",
                    format!(
                        "'{an}' frame #{i} uses sheet index {} (sheet has {})",
                        f.index, t.sheet.frame_count
                    ),
                ),
            }
            if let Some(tick) = t.tick_ms.filter(|t| *t > 0.0) {
                let k = f.duration_ms / tick;
                if (k - k.round()).abs() > 1e-3 {
                    r.warn(
                        "off-tick",
                        format!(
                            "'{an}' frame #{i} {} ms is {k:.2} ticks of {tick} ms",
                            f.duration_ms
                        ),
                    );
                }
            }
        }
        if let Some([lo, hi]) = a.range {
            if lo > hi {
                r.error(
                    "bad-range",
                    format!("'{an}' range [{lo}, {hi}] is reversed"),
                );
            } else {
                let missing: Vec<u32> = (lo..=hi)
                    .filter(|i| !a.frames.iter().any(|f| f.index == *i))
                    .collect();
                if !missing.is_empty() {
                    r.error(
                        "missing-frame",
                        format!("'{an}' range [{lo}, {hi}] is missing sheet frames {missing:?}"),
                    );
                }
                let outside: Vec<u32> = a
                    .frames
                    .iter()
                    .map(|f| f.index)
                    .filter(|i| *i < lo || *i > hi)
                    .collect();
                if !outside.is_empty() {
                    r.warn(
                        "frame-outside-range",
                        format!("'{an}' uses {outside:?} outside its range"),
                    );
                }
            }
        }
        if a.mode == PlayMode::PingPong && a.frames.len() < 3 {
            r.warn(
                "short-ping-pong",
                format!(
                    "'{an}' ping-pong with {} frame(s) behaves like a loop",
                    a.frames.len()
                ),
            );
        }
        if a.mode == PlayMode::Loop
            && a.frames.len() > 1
            && a.frames[0].index == a.frames[a.frames.len() - 1].index
        {
            r.warn(
                "loop-seam-duplicate",
                format!("'{an}' first and last frame are identical; the seam holds twice"),
            );
        }
        // Hitbox frames vs attack windows (forward pass timeline).
        let starts = frame_starts(a);
        let pass: f64 = a.frames.iter().map(|f| f.duration_ms.max(0.0)).sum();
        for (wi, w) in a.attack_windows.iter().enumerate() {
            if !(w.end_ms > w.start_ms) || w.start_ms < 0.0 {
                r.error(
                    "bad-window",
                    format!("'{an}' window #{wi} [{}, {}] ms", w.start_ms, w.end_ms),
                );
                continue;
            }
            if w.end_ms > pass + 1e-6 {
                r.error(
                    "window-out-of-range",
                    format!(
                        "'{an}' window #{wi} ends at {} ms, animation is {pass} ms",
                        w.end_ms
                    ),
                );
            }
            let has_hit = a
                .frames
                .iter()
                .zip(&starts)
                .any(|(f, &s)| f.hitbox && s < w.end_ms && s + f.duration_ms > w.start_ms);
            if !has_hit {
                r.error(
                    "window-without-hitbox",
                    format!(
                        "'{an}' window #{wi} [{}, {}] ms has no hitbox frame",
                        w.start_ms, w.end_ms
                    ),
                );
            }
        }
        for (i, (f, &s)) in a.frames.iter().zip(&starts).enumerate() {
            if !f.hitbox {
                continue;
            }
            let e = s + f.duration_ms;
            let inside = a
                .attack_windows
                .iter()
                .any(|w| s >= w.start_ms - 1e-6 && e <= w.end_ms + 1e-6);
            if !inside {
                r.error(
                    "hitbox-outside-window",
                    format!("'{an}' frame #{i} (sheet {}) hitbox active {s}-{e} ms outside every attack window", f.index),
                );
            }
        }
    }
    let unused: Vec<usize> = used
        .iter()
        .enumerate()
        .filter(|(_, u)| !**u)
        .map(|(i, _)| i)
        .collect();
    if !unused.is_empty() {
        r.warn(
            "unused-sheet-frames",
            format!("sheet frames never used: {unused:?}"),
        );
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tl(json: &str) -> Timeline {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn cycle_lengths() {
        let t = tl(r#"{"sheet":{"name":"s","frame_count":4},"animations":[
            {"name":"p","mode":"ping_pong","frames":[{"index":0,"duration_ms":100},{"index":1,"duration_ms":50},{"index":2,"duration_ms":100},{"index":3,"duration_ms":100}]}]}"#);
        let s = summarize(&t);
        assert_eq!(s[0].pass_ms, 350.0);
        assert_eq!(s[0].cycle_ms, 500.0);
        assert_eq!(lint(&t).errors(), 0);
    }

    #[test]
    fn hitbox_and_range_errors() {
        let t = tl(
            r#"{"sheet":{"name":"s","frame_count":4},"tick_ms":50,"animations":[
            {"name":"atk","mode":"once","range":[0,3],
             "frames":[{"index":0,"duration_ms":50},{"index":1,"duration_ms":50,"hitbox":true},{"index":3,"duration_ms":70},{"index":9,"duration_ms":0}],
             "attack_windows":[{"start_ms":100,"end_ms":150}]}]}"#,
        );
        let r = lint(&t);
        for code in [
            "hitbox-outside-window",
            "window-without-hitbox",
            "missing-frame",
            "frame-out-of-sheet",
            "bad-duration",
            "off-tick",
        ] {
            assert!(r.has_code(code), "missing {code}\n{}", r.render());
        }
    }
}
