//! VR comfort analysis of artificial camera motion logs.

use crate::rng::Rng;
use serde::{Deserialize, Serialize};

/// One logged frame of game-driven camera motion (excludes head tracking).
#[derive(Clone, Copy, Debug, Default)]
pub struct Frame {
    pub t: f64,
    pub p: [f64; 3],
    pub yaw: f64,
    pub pitch: f64,
    pub roll: f64,
    pub frame_ms: f64,
}

/// Comfort thresholds.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub refresh_hz: f64,
    /// Sustained linear acceleration limit (m/s²).
    pub max_accel: f64,
    pub max_speed: f64,
    /// Smooth-turn yaw rate limit (deg/s).
    pub max_yaw_rate: f64,
    /// Horizon tilt limit (deg) for camera roll / pitch.
    pub max_tilt_deg: f64,
    /// Exceedances shorter than this are tolerated (ms).
    pub grace_ms: f64,
    /// A per-frame jump larger than this is a teleport (m).
    pub teleport_m: f64,
    /// A per-frame yaw jump larger than this is a snap turn (deg).
    pub snap_deg: f64,
    pub max_miss_pct: f64,
    pub min_score: f64,
}

impl Default for Profile {
    fn default() -> Self {
        Profile {
            refresh_hz: 90.0,
            max_accel: 2.0,
            max_speed: 6.0,
            max_yaw_rate: 60.0,
            max_tilt_deg: 5.0,
            grace_ms: 250.0,
            teleport_m: 0.75,
            snap_deg: 15.0,
            max_miss_pct: 1.0,
            min_score: 70.0,
        }
    }
}

/// A sustained exceedance.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Violation {
    pub kind: String,
    pub start_s: f64,
    pub duration_s: f64,
    pub peak: f64,
    pub limit: f64,
}

/// Analysis result.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub frames: usize,
    pub duration_s: f64,
    pub teleports: usize,
    pub snap_turns: usize,
    pub max_speed: f64,
    pub max_accel: f64,
    pub max_yaw_rate: f64,
    pub max_tilt_deg: f64,
    pub vection_index: f64,
    pub frame_misses: usize,
    pub miss_pct: f64,
    pub longest_miss_streak: usize,
    pub violations: Vec<Violation>,
    pub score: f64,
    pub rating: String,
    pub pass: bool,
}

struct Tracker {
    kind: &'static str,
    limit: f64,
    start: Option<f64>,
    peak: f64,
}

impl Tracker {
    fn new(kind: &'static str, limit: f64) -> Self {
        Tracker {
            kind,
            limit,
            start: None,
            peak: 0.0,
        }
    }
    fn update(&mut self, t: f64, v: f64, grace_s: f64, out: &mut Vec<Violation>) {
        if v > self.limit {
            if self.start.is_none() {
                self.start = Some(t);
                self.peak = 0.0;
            }
            self.peak = self.peak.max(v);
        } else {
            self.close(t, grace_s, out);
        }
    }
    fn close(&mut self, t: f64, grace_s: f64, out: &mut Vec<Violation>) {
        if let Some(s) = self.start.take() {
            if t - s >= grace_s {
                out.push(Violation {
                    kind: self.kind.into(),
                    start_s: s,
                    duration_s: t - s,
                    peak: self.peak,
                    limit: self.limit,
                });
            }
        }
    }
}

fn wrap_deg(d: f64) -> f64 {
    (d + 180.0).rem_euclid(360.0) - 180.0
}

/// Analyse a camera log.
pub fn analyze(frames: &[Frame], pr: &Profile) -> Report {
    let grace = pr.grace_ms / 1000.0;
    let budget = 1000.0 / pr.refresh_hz * 1.05;
    let mut out = Vec::with_capacity(16);
    let mut tr = [
        Tracker::new("acceleration", pr.max_accel),
        Tracker::new("speed", pr.max_speed),
        Tracker::new("yaw-rate", pr.max_yaw_rate),
        Tracker::new("horizon-tilt", pr.max_tilt_deg),
    ];
    let (mut vf, mut af, mut yawf) = ([0.0f64; 3], 0.0f64, 0.0f64);
    let (mut teleports, mut snaps, mut misses, mut streak, mut longest) = (0, 0, 0, 0, 0);
    let (mut mx_s, mut mx_a, mut mx_y, mut mx_t, mut vection) =
        (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for (i, f) in frames.iter().enumerate() {
        if f.frame_ms > budget {
            misses += 1;
            streak += 1;
            longest = longest.max(streak);
        } else {
            streak = 0;
        }
        let tilt = f.roll.abs().max(f.pitch.abs());
        mx_t = mx_t.max(tilt);
        if i == 0 {
            tr[3].update(f.t, tilt, grace, &mut out);
            continue;
        }
        let prev = &frames[i - 1];
        let dt = f.t - prev.t;
        if dt <= 0.0 {
            continue;
        }
        let d = [f.p[0] - prev.p[0], f.p[1] - prev.p[1], f.p[2] - prev.p[2]];
        let disp = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let alpha = dt / (0.05 + dt);
        if disp > pr.teleport_m {
            teleports += 1;
        } else {
            let mut dv = 0.0;
            for k in 0..3 {
                let nv = vf[k] + alpha * (d[k] / dt - vf[k]);
                dv += (nv - vf[k]) * (nv - vf[k]);
                vf[k] = nv;
            }
            af += alpha * (dv.sqrt() / dt - af);
        }
        let dyaw = wrap_deg(f.yaw - prev.yaw);
        if dyaw.abs() > pr.snap_deg {
            snaps += 1;
        } else {
            yawf += alpha * (dyaw.abs() / dt - yawf);
        }
        let speed = (vf[0] * vf[0] + vf[1] * vf[1] + vf[2] * vf[2]).sqrt();
        mx_s = mx_s.max(speed);
        mx_a = mx_a.max(af);
        mx_y = mx_y.max(yawf);
        vection += ((speed / pr.max_speed).min(1.5) + (yawf / pr.max_yaw_rate).min(1.5)) * 0.5 * dt;
        let vals = [af, speed, yawf, tilt];
        for (t, v) in tr.iter_mut().zip(vals) {
            t.update(f.t, v, grace, &mut out);
        }
    }
    let end = frames.last().map_or(0.0, |f| f.t);
    for t in tr.iter_mut() {
        t.close(end, grace, &mut out);
    }
    let duration = end - frames.first().map_or(0.0, |f| f.t);
    let vection_index = if duration > 0.0 {
        vection / duration
    } else {
        0.0
    };
    let miss_pct = 100.0 * misses as f64 / frames.len().max(1) as f64;
    let penalty: f64 = out
        .iter()
        .map(|v| v.duration_s * 8.0 * (v.peak / v.limit).min(4.0))
        .sum();
    let score = (100.0 - penalty - miss_pct * 4.0 - vection_index * 20.0).clamp(0.0, 100.0);
    let rating = if score >= 80.0 {
        "comfortable"
    } else if score >= 55.0 {
        "moderate"
    } else {
        "intense"
    };
    out.sort_by(|a, b| a.start_s.total_cmp(&b.start_s));
    Report {
        frames: frames.len(),
        duration_s: duration,
        teleports,
        snap_turns: snaps,
        max_speed: mx_s,
        max_accel: mx_a,
        max_yaw_rate: mx_y,
        max_tilt_deg: mx_t,
        vection_index,
        frame_misses: misses,
        miss_pct,
        longest_miss_streak: longest,
        pass: score >= pr.min_score && miss_pct <= pr.max_miss_pct,
        violations: out,
        score,
        rating: rating.into(),
    }
}

/// Seeded synthetic camera log. `harsh` adds smooth turning, sustained
/// accelerations, head-bob roll and frame misses.
pub fn generate(seed: u64, seconds: f64, hz: f64, harsh: bool) -> Vec<Frame> {
    let mut rng = Rng::new(seed);
    let n = (seconds * hz) as usize;
    let dt = 1.0 / hz;
    let mut out = Vec::with_capacity(n);
    let (mut pos, mut yaw, mut speed, mut target) = ([0.0f64; 3], 0.0f64, 0.0f64, 0.0f64);
    let mut next_change = 0.0;
    for i in 0..n {
        let t = i as f64 * dt;
        if t >= next_change {
            next_change = t + rng.range(2.0, 5.0);
            target = if rng.chance(0.3) {
                0.0
            } else {
                rng.range(1.0, 3.0)
            };
            if !harsh && rng.chance(0.4) {
                yaw += if rng.chance(0.5) { 30.0 } else { -30.0 };
            }
            if !harsh && rng.chance(0.2) {
                pos[0] += 3.0 * yaw.to_radians().sin();
                pos[2] += 3.0 * yaw.to_radians().cos();
            }
        }
        if harsh {
            speed += (target - speed).clamp(-2.5 * dt, 2.5 * dt);
            yaw += 110.0 * (t * 0.4).sin() * dt;
        } else {
            speed = target;
        }
        pos[0] += speed * yaw.to_radians().sin() * dt;
        pos[2] += speed * yaw.to_radians().cos() * dt;
        let roll = if harsh {
            8.0 * (t * 2.0 * std::f64::consts::PI * 1.8).sin() * (speed / 3.0)
        } else {
            0.0
        };
        let base = 1000.0 / hz;
        let frame_ms = if rng.chance(if harsh { 0.06 } else { 0.002 }) {
            base * rng.range(1.2, 2.0)
        } else {
            base * rng.range(0.75, 0.98)
        };
        out.push(Frame {
            t,
            p: [pos[0], 1.7, pos[2]],
            yaw: wrap_deg(yaw),
            pitch: 0.0,
            roll,
            frame_ms,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn still_camera_is_comfortable() {
        let frames: Vec<Frame> = (0..900)
            .map(|i| Frame {
                t: i as f64 / 90.0,
                frame_ms: 10.0,
                ..Frame::default()
            })
            .collect();
        let r = analyze(&frames, &Profile::default());
        assert!(r.violations.is_empty());
        assert_eq!(r.score, 100.0);
        assert_eq!(r.rating, "comfortable");
    }

    #[test]
    fn smooth_fast_turning_is_flagged_but_snaps_are_not() {
        let smooth: Vec<Frame> = (0..450)
            .map(|i| Frame {
                t: i as f64 / 90.0,
                yaw: wrap_deg(i as f64 * 120.0 / 90.0),
                frame_ms: 10.0,
                ..Frame::default()
            })
            .collect();
        let r = analyze(&smooth, &Profile::default());
        assert!(r.violations.iter().any(|v| v.kind == "yaw-rate"));
        let snaps: Vec<Frame> = (0..450)
            .map(|i| Frame {
                t: i as f64 / 90.0,
                yaw: wrap_deg((i / 45) as f64 * 30.0),
                frame_ms: 10.0,
                ..Frame::default()
            })
            .collect();
        let r = analyze(&snaps, &Profile::default());
        assert!(r.violations.is_empty());
        assert_eq!(r.snap_turns, 9);
    }

    #[test]
    fn teleports_do_not_count_as_acceleration() {
        let frames: Vec<Frame> = (0..300)
            .map(|i| Frame {
                t: i as f64 / 90.0,
                p: [(i / 100) as f64 * 5.0, 0.0, 0.0],
                frame_ms: 10.0,
                ..Frame::default()
            })
            .collect();
        let r = analyze(&frames, &Profile::default());
        assert_eq!(r.teleports, 2);
        assert!(r.max_accel < 1e-9);
    }

    #[test]
    fn harsh_generator_scores_below_gentle() {
        let p = Profile::default();
        let g = analyze(&generate(1, 30.0, 90.0, false), &p);
        let h = analyze(&generate(1, 30.0, 90.0, true), &p);
        assert!(g.pass, "{g:?}");
        assert!(!h.pass);
        assert!(h.score < g.score);
    }
}
