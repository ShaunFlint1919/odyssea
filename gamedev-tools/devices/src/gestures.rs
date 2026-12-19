//! Touch gesture recogniser (tap, double tap, long press, swipes, pinch),
//! confusion-matrix evaluation and threshold tuning.

use crate::error::{DevError, Result};
use crate::io::Table;
use crate::rng::Rng;
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

/// Gesture classes; the last entry is the "unknown" prediction.
pub const CLASSES: [&str; 10] = [
    "tap",
    "double_tap",
    "long_press",
    "swipe_left",
    "swipe_right",
    "swipe_up",
    "swipe_down",
    "pinch_in",
    "pinch_out",
    "unknown",
];
pub const UNKNOWN: usize = 9;

pub fn class_index(name: &str) -> Option<usize> {
    CLASSES.iter().position(|c| *c == name)
}

/// Touch phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Down,
    Move,
    Up,
}

/// One touch event.
#[derive(Clone, Copy, Debug)]
pub struct TouchEvent {
    pub t: f64,
    pub finger: usize,
    pub phase: Phase,
    pub x: f64,
    pub y: f64,
}

/// A labelled gesture recording.
#[derive(Clone, Debug)]
pub struct Gesture {
    pub id: String,
    pub label: usize,
    pub events: Vec<TouchEvent>,
}

/// Recogniser thresholds (pixels, milliseconds).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Thresholds {
    pub tap_max_ms: f64,
    pub slop_px: f64,
    pub double_tap_gap_ms: f64,
    pub long_press_ms: f64,
    pub swipe_min_px: f64,
    pub swipe_min_speed: f64,
    pub pinch_min_ratio: f64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            tap_max_ms: 200.0,
            slop_px: 12.0,
            double_tap_gap_ms: 300.0,
            long_press_ms: 500.0,
            swipe_min_px: 60.0,
            swipe_min_speed: 0.3,
            pinch_min_ratio: 1.25,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Stroke {
    t0: f64,
    x0: f64,
    y0: f64,
    t1: f64,
    x1: f64,
    y1: f64,
    dev: f64,
}

/// Threshold-independent summary of a gesture's events: everything
/// [`classify`] needs, so a grid search scans each event list only once.
#[derive(Clone, Copy)]
pub struct Features {
    max_active: usize,
    d0: Option<f64>,
    d1: Option<f64>,
    strokes: [Stroke; 3],
    ns: usize,
}

/// Classify one gesture.
pub fn classify(g: &Gesture, th: &Thresholds) -> usize {
    decide(&features(g), th)
}

/// Scan a gesture's events (no thresholds involved).
pub fn features(g: &Gesture) -> Features {
    let mut active = 0usize;
    let mut max_active = 0usize;
    let mut pos = [[0.0f64; 2]; 8];
    let mut down = [false; 8];
    let mut d0: Option<f64> = None;
    let mut d1: Option<f64> = None;
    let mut strokes = [Stroke::default(); 3];
    let mut ns = 0usize;
    for e in &g.events {
        let f = e.finger.min(7);
        match e.phase {
            Phase::Down => {
                active += 1;
                max_active = max_active.max(active);
                down[f] = true;
                pos[f] = [e.x, e.y];
                if active == 2 && d0.is_none() {
                    d0 = Some(finger_dist(&pos, &down));
                }
                if active == 1 && ns < 3 {
                    strokes[ns] = Stroke {
                        t0: e.t,
                        x0: e.x,
                        y0: e.y,
                        t1: e.t,
                        x1: e.x,
                        y1: e.y,
                        dev: 0.0,
                    };
                }
            }
            Phase::Move | Phase::Up => {
                pos[f] = [e.x, e.y];
                if active == 1 && ns < 3 {
                    let s = &mut strokes[ns];
                    s.t1 = e.t;
                    s.x1 = e.x;
                    s.y1 = e.y;
                    s.dev = s.dev.max((e.x - s.x0).hypot(e.y - s.y0));
                }
                if e.phase == Phase::Up {
                    if active >= 2 && d1.is_none() && d0.is_some() {
                        d1 = Some(finger_dist(&pos, &down));
                    }
                    if active == 1 && max_active == 1 {
                        ns += 1;
                    }
                    down[f] = false;
                    active = active.saturating_sub(1);
                }
            }
        }
    }
    Features {
        max_active,
        d0,
        d1,
        strokes,
        ns,
    }
}

/// Classify from precomputed features.
pub fn decide(f: &Features, th: &Thresholds) -> usize {
    let Features {
        max_active,
        d0,
        d1,
        ref strokes,
        ns,
    } = *f;
    if max_active >= 2 {
        return match (d0, d1) {
            (Some(a), Some(b)) if a > 1e-6 => {
                let r = b / a;
                if r >= th.pinch_min_ratio {
                    8
                } else if r <= 1.0 / th.pinch_min_ratio {
                    7
                } else {
                    UNKNOWN
                }
            }
            _ => UNKNOWN,
        };
    }
    let tap_like = |s: &Stroke| s.t1 - s.t0 <= th.tap_max_ms && s.dev <= th.slop_px;
    match ns {
        1 => {
            let s = &strokes[0];
            let dur = (s.t1 - s.t0).max(1e-6);
            if s.dev <= th.slop_px {
                if dur >= th.long_press_ms {
                    2
                } else if dur <= th.tap_max_ms {
                    0
                } else {
                    UNKNOWN
                }
            } else {
                let (dx, dy) = (s.x1 - s.x0, s.y1 - s.y0);
                let dist = dx.hypot(dy);
                if dist >= th.swipe_min_px && dist / dur >= th.swipe_min_speed {
                    if dx.abs() >= dy.abs() {
                        if dx < 0.0 {
                            3
                        } else {
                            4
                        }
                    } else if dy < 0.0 {
                        5
                    } else {
                        6
                    }
                } else {
                    UNKNOWN
                }
            }
        }
        2 if tap_like(&strokes[0])
            && tap_like(&strokes[1])
            && strokes[1].t0 - strokes[0].t1 <= th.double_tap_gap_ms =>
        {
            1
        }
        _ => UNKNOWN,
    }
}

fn finger_dist(pos: &[[f64; 2]; 8], down: &[bool; 8]) -> f64 {
    let mut it = (0..8).filter(|&i| down[i]);
    match (it.next(), it.next()) {
        (Some(a), Some(b)) => (pos[a][0] - pos[b][0]).hypot(pos[a][1] - pos[b][1]),
        _ => 0.0,
    }
}

/// Parse `gid,label,t_ms,finger,phase,x,y` rows grouped by gid (order kept).
pub fn parse(t: &Table) -> Result<Vec<Gesture>> {
    let gid = t.str_col("gid")?;
    let label = t.str_col("label")?;
    let phase = t.str_col("phase")?;
    let (ts, fs, xs, ys) = (
        t.f64_col("t_ms")?,
        t.f64_col("finger")?,
        t.f64_col("x")?,
        t.f64_col("y")?,
    );
    let mut out: Vec<Gesture> = Vec::new();
    for i in 0..t.len() {
        let ph = match phase[i] {
            "down" => Phase::Down,
            "move" => Phase::Move,
            "up" => Phase::Up,
            other => {
                return Err(DevError::Parse {
                    context: format!("{} row {}", t.source, i + 1),
                    msg: format!("unknown phase '{other}'"),
                })
            }
        };
        let lab = class_index(label[i]).ok_or_else(|| DevError::Parse {
            context: format!("{} row {}", t.source, i + 1),
            msg: format!("unknown label '{}'", label[i]),
        })?;
        if out.last().is_none_or(|g| g.id != gid[i]) {
            out.push(Gesture {
                id: gid[i].to_string(),
                label: lab,
                events: Vec::new(),
            });
        }
        if let Some(g) = out.last_mut() {
            g.events.push(TouchEvent {
                t: ts[i],
                finger: fs[i] as usize,
                phase: ph,
                x: xs[i],
                y: ys[i],
            });
        }
    }
    Ok(out)
}

/// Serialise gestures to CSV.
pub fn to_csv(gs: &[Gesture]) -> String {
    let mut s = String::from("gid,label,t_ms,finger,phase,x,y\n");
    for g in gs {
        for e in &g.events {
            let ph = match e.phase {
                Phase::Down => "down",
                Phase::Move => "move",
                Phase::Up => "up",
            };
            s.push_str(&format!(
                "{},{},{:.1},{},{},{:.1},{:.1}\n",
                g.id, CLASSES[g.label], e.t, e.finger, ph, e.x, e.y
            ));
        }
    }
    s
}

/// Confusion matrix `m[actual][predicted]`.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Confusion {
    pub m: [[u32; 10]; 10],
}

impl Confusion {
    pub fn total(&self) -> u32 {
        self.m.iter().flatten().sum()
    }
    pub fn accuracy(&self) -> f64 {
        let ok: u32 = (0..10).map(|i| self.m[i][i]).sum();
        ok as f64 / self.total().max(1) as f64
    }
    pub fn recall(&self, c: usize) -> f64 {
        let row: u32 = self.m[c].iter().sum();
        self.m[c][c] as f64 / row.max(1) as f64
    }
    pub fn precision(&self, c: usize) -> f64 {
        let col: u32 = (0..10).map(|r| self.m[r][c]).sum();
        self.m[c][c] as f64 / col.max(1) as f64
    }
}

pub fn evaluate(gs: &[Gesture], th: &Thresholds) -> Confusion {
    let mut m = [[0u32; 10]; 10];
    for g in gs {
        m[g.label][classify(g, th)] += 1;
    }
    Confusion { m }
}

/// [`evaluate`] over precomputed `(label, features)` pairs.
fn evaluate_features(fs: &[(usize, Features)], th: &Thresholds) -> Confusion {
    let mut m = [[0u32; 10]; 10];
    for (label, f) in fs {
        m[*label][decide(f, th)] += 1;
    }
    Confusion { m }
}

/// Grid search over the most sensitive thresholds; ties prefer the base values.
pub fn tune(gs: &[Gesture], base: &Thresholds) -> (Thresholds, f64) {
    let fs: Vec<(usize, Features)> = gs.iter().map(|g| (g.label, features(g))).collect();
    let evaluate = |_: &[Gesture], th: &Thresholds| evaluate_features(&fs, th);
    let mut best = (*base, evaluate(gs, base).accuracy());
    for tap in [150.0, 200.0, 250.0, 300.0] {
        for slop in [8.0, 12.0, 16.0, 24.0] {
            for lp in [350.0, 450.0, 550.0] {
                for sw in [30.0, 50.0, 80.0] {
                    for gap in [200.0, 300.0, 400.0] {
                        if tap >= lp {
                            continue;
                        }
                        let th = Thresholds {
                            tap_max_ms: tap,
                            slop_px: slop,
                            long_press_ms: lp,
                            swipe_min_px: sw,
                            double_tap_gap_ms: gap,
                            ..*base
                        };
                        let acc = evaluate(gs, &th).accuracy();
                        if acc > best.1 + 1e-12 {
                            best = (th, acc);
                        }
                    }
                }
            }
        }
    }
    best
}

fn push_stroke(
    ev: &mut Vec<TouchEvent>,
    rng: &mut Rng,
    f: usize,
    t0: f64,
    dur: f64,
    from: [f64; 2],
    to: [f64; 2],
    wobble: f64,
) {
    ev.push(TouchEvent {
        t: t0,
        finger: f,
        phase: Phase::Down,
        x: from[0],
        y: from[1],
    });
    let steps = (dur / 16.0).floor() as usize;
    for k in 1..=steps {
        let u = (k as f64 * 16.0 / dur).min(1.0);
        ev.push(TouchEvent {
            t: t0 + k as f64 * 16.0,
            finger: f,
            phase: Phase::Move,
            x: from[0] + (to[0] - from[0]) * u + rng.gauss() * wobble,
            y: from[1] + (to[1] - from[1]) * u + rng.gauss() * wobble,
        });
    }
    ev.push(TouchEvent {
        t: t0 + dur,
        finger: f,
        phase: Phase::Up,
        x: to[0],
        y: to[1],
    });
}

/// Seeded synthetic labelled dataset; `noise` scales jitter and ambiguity.
pub fn generate(seed: u64, per_class: usize, noise: f64) -> Vec<Gesture> {
    let mut rng = Rng::new(seed);
    let mut out = Vec::new();
    for n in 0..per_class * 9 {
        let label = n % 9;
        let c = [rng.range(200.0, 880.0), rng.range(300.0, 1600.0)];
        let mut ev = Vec::new();
        let w = 1.5 * noise;
        match label {
            0 => {
                let d = (110.0 + rng.gauss() * 45.0 * noise).clamp(40.0, 280.0);
                push_stroke(&mut ev, &mut rng, 0, 0.0, d, c, c, w);
            }
            1 => {
                let d1 = rng.range(50.0, 150.0);
                let gap = rng.range(60.0, 220.0 + 80.0 * noise);
                let d2 = rng.range(50.0, 150.0);
                push_stroke(&mut ev, &mut rng, 0, 0.0, d1, c, c, w);
                let c2 = [c[0] + rng.gauss() * 4.0, c[1] + rng.gauss() * 4.0];
                push_stroke(&mut ev, &mut rng, 0, d1 + gap, d2, c2, c2, w);
            }
            2 => {
                let d = rng.range(420.0, 1000.0);
                let to = [
                    c[0] + rng.gauss() * 3.0 * noise,
                    c[1] + rng.gauss() * 3.0 * noise,
                ];
                push_stroke(&mut ev, &mut rng, 0, 0.0, d, c, to, w);
            }
            3..=6 => {
                let dist = rng.range(40.0 + 30.0 * (1.0 - noise), 450.0);
                let dur = rng.range(80.0, 320.0);
                let perp = rng.gauss() * 0.15 * dist;
                let (dx, dy) = match label {
                    3 => (-dist, perp),
                    4 => (dist, perp),
                    5 => (perp, -dist),
                    _ => (perp, dist),
                };
                push_stroke(
                    &mut ev,
                    &mut rng,
                    0,
                    0.0,
                    dur,
                    c,
                    [c[0] + dx, c[1] + dy],
                    w * 2.0,
                );
            }
            _ => {
                let d0 = rng.range(150.0, 300.0);
                let ratio = rng.range(1.35, 2.5);
                let r = if label == 7 { 1.0 / ratio } else { ratio };
                let ang = rng.range(0.0, PI);
                let (ux, uy) = (ang.cos(), ang.sin());
                let dur = rng.range(250.0, 500.0);
                let lag = rng.range(0.0, 40.0);
                let half0 = d0 / 2.0;
                let half1 = d0 * r / 2.0;
                let mut a = Vec::new();
                let mut b = Vec::new();
                push_stroke(
                    &mut a,
                    &mut rng,
                    0,
                    0.0,
                    dur + lag,
                    [c[0] - ux * half0, c[1] - uy * half0],
                    [c[0] - ux * half1, c[1] - uy * half1],
                    w,
                );
                push_stroke(
                    &mut b,
                    &mut rng,
                    1,
                    lag,
                    dur,
                    [c[0] + ux * half0, c[1] + uy * half0],
                    [c[0] + ux * half1, c[1] + uy * half1],
                    w,
                );
                a.extend(b);
                a.sort_by(|p, q| {
                    p.t.total_cmp(&q.t)
                        .then((p.phase == Phase::Up).cmp(&(q.phase == Phase::Up)))
                });
                ev = a;
            }
        }
        out.push(Gesture {
            id: format!("g{n:04}"),
            label,
            events: ev,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_basic_gestures() {
        let mut rng = Rng::new(1);
        let mut ev = Vec::new();
        push_stroke(
            &mut ev,
            &mut rng,
            0,
            0.0,
            90.0,
            [100.0, 100.0],
            [101.0, 100.0],
            0.5,
        );
        let th = Thresholds::default();
        assert_eq!(
            classify(
                &Gesture {
                    id: "a".into(),
                    label: 0,
                    events: ev
                },
                &th
            ),
            0
        );
        let mut ev = Vec::new();
        push_stroke(
            &mut ev,
            &mut rng,
            0,
            0.0,
            150.0,
            [100.0, 100.0],
            [400.0, 110.0],
            0.5,
        );
        assert_eq!(
            classify(
                &Gesture {
                    id: "b".into(),
                    label: 4,
                    events: ev
                },
                &th
            ),
            4
        );
    }

    #[test]
    fn generated_dataset_is_mostly_recognised() {
        let gs = generate(7, 30, 1.0);
        let c = evaluate(&gs, &Thresholds::default());
        assert_eq!(c.total(), 270);
        assert!(c.accuracy() > 0.85, "accuracy {}", c.accuracy());
        assert!(c.recall(7) > 0.95 && c.recall(8) > 0.95);
    }

    #[test]
    fn bad_thresholds_hurt_and_tuning_recovers() {
        let gs = generate(3, 20, 1.0);
        let bad = Thresholds {
            long_press_ms: 150.0,
            tap_max_ms: 100.0,
            swipe_min_px: 250.0,
            ..Thresholds::default()
        };
        let bad_acc = evaluate(&gs, &bad).accuracy();
        let (_, tuned) = tune(&gs, &bad);
        assert!(bad_acc < 0.8);
        assert!(tuned > bad_acc + 0.1);
    }

    #[test]
    fn csv_round_trip() {
        let gs = generate(2, 2, 1.0);
        let t = Table::parse(&to_csv(&gs), "mem").unwrap();
        let back = parse(&t).unwrap();
        assert_eq!(back.len(), gs.len());
        assert_eq!(evaluate(&back, &Thresholds::default()).total(), 18);
    }
}
