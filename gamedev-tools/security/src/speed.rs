//! Server-side movement validation: speed / acceleration limits, teleport
//! detection, wall clipping against a grid map (Amanatides-Woo voxel
//! traversal of each movement segment) and airborne-time limits.

use crate::common::{round_to, Rng, SecError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GridMap {
    /// World units per cell.
    pub cell: f64,
    /// Row-major; `#` = solid, anything else = free. Row index is y.
    pub rows: Vec<String>,
}

impl GridMap {
    pub fn solid(&self, cx: i64, cy: i64) -> bool {
        if cx < 0 || cy < 0 {
            return true;
        }
        match self.rows.get(cy as usize) {
            Some(r) => r.as_bytes().get(cx as usize).is_none_or(|&c| c == b'#'),
            None => true,
        }
    }

    fn cell_of(&self, v: f64) -> i64 {
        (v / self.cell).floor() as i64
    }

    /// First solid cell touched by the segment a->b, if any.
    pub fn segment_hits_solid(&self, a: [f64; 2], b: [f64; 2]) -> Option<(i64, i64)> {
        let (mut cx, mut cy) = (self.cell_of(a[0]), self.cell_of(a[1]));
        let (ex, ey) = (self.cell_of(b[0]), self.cell_of(b[1]));
        if self.solid(cx, cy) {
            return Some((cx, cy));
        }
        let d = [b[0] - a[0], b[1] - a[1]];
        let step = [d[0].signum() as i64, d[1].signum() as i64];
        let next_boundary = |c: i64, s: i64| (c + if s > 0 { 1 } else { 0 }) as f64 * self.cell;
        let mut t_max = [f64::INFINITY; 2];
        let mut t_delta = [f64::INFINITY; 2];
        for k in 0..2 {
            if d[k] != 0.0 {
                let c = if k == 0 { cx } else { cy };
                t_max[k] = (next_boundary(c, step[k]) - a[k]) / d[k];
                t_delta[k] = self.cell / d[k].abs();
            }
        }
        let max_steps = (ex - cx).abs() + (ey - cy).abs() + 2;
        for _ in 0..max_steps {
            if cx == ex && cy == ey {
                break;
            }
            if t_max[0] < t_max[1] {
                cx += step[0];
                t_max[0] += t_delta[0];
            } else {
                cy += step[1];
                t_max[1] += t_delta[1];
            }
            if self.solid(cx, cy) {
                return Some((cx, cy));
            }
        }
        None
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sample {
    /// Server time in ms.
    pub t: f64,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub grounded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerMoves {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub samples: Vec<Sample>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MoveLog {
    pub map: GridMap,
    pub players: Vec<PlayerMoves>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoveRules {
    /// Max horizontal speed (units/s).
    pub max_speed: f64,
    /// Max horizontal acceleration (units/s^2).
    pub max_accel: f64,
    /// Any single step longer than this is a teleport.
    pub teleport_dist: f64,
    /// Max continuous airborne time (ms).
    pub max_air_ms: f64,
    /// Multiplicative slack for speed/accel (network jitter).
    pub tolerance: f64,
    /// Weighted violation score at which a player is flagged.
    pub flag_score: f64,
}

impl Default for MoveRules {
    fn default() -> Self {
        MoveRules {
            max_speed: 7.0,
            max_accel: 40.0,
            teleport_dist: 5.0,
            max_air_ms: 1500.0,
            tolerance: 1.1,
            flag_score: 3.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ViolationKind {
    TimeReversal,
    Speed,
    Accel,
    Teleport,
    WallClip,
    Fly,
}

impl ViolationKind {
    pub fn weight(self) -> f64 {
        match self {
            ViolationKind::Speed => 1.0,
            ViolationKind::Accel => 0.5,
            _ => 3.0,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Violation {
    pub kind: ViolationKind,
    pub t: f64,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlayerVerdict {
    pub id: String,
    pub samples: usize,
    pub score: f64,
    pub flagged: bool,
    pub counts: BTreeMap<String, usize>,
    pub examples: Vec<Violation>,
}

pub fn validate_player(p: &PlayerMoves, map: &GridMap, r: &MoveRules) -> PlayerVerdict {
    let mut v: Vec<Violation> = Vec::new();
    let s = &p.samples;
    let mut prev_vel: Option<[f64; 2]> = None;
    let mut air_start: Option<f64> = None;
    let mut air_flagged = false;
    for i in 0..s.len() {
        let c = &s[i];
        if !c.grounded {
            let start = *air_start.get_or_insert(c.t);
            if !air_flagged && c.t - start > r.max_air_ms {
                v.push(Violation {
                    kind: ViolationKind::Fly,
                    t: c.t,
                    detail: format!("airborne {:.0} ms > {:.0}", c.t - start, r.max_air_ms),
                });
                air_flagged = true;
            }
        } else {
            air_start = None;
            air_flagged = false;
        }
        if i == 0 {
            continue;
        }
        let a = &s[i - 1];
        let dt = (c.t - a.t) / 1000.0;
        if dt <= 0.0 {
            v.push(Violation {
                kind: ViolationKind::TimeReversal,
                t: c.t,
                detail: format!("timestamp {} after {}", c.t, a.t),
            });
            prev_vel = None;
            continue;
        }
        let d = [c.x - a.x, c.y - a.y];
        let dist = (d[0] * d[0] + d[1] * d[1]).sqrt();
        if dist > r.teleport_dist {
            v.push(Violation {
                kind: ViolationKind::Teleport,
                t: c.t,
                detail: format!(
                    "moved {:.2} u in {:.0} ms from ({:.1},{:.1}) to ({:.1},{:.1})",
                    dist,
                    dt * 1000.0,
                    a.x,
                    a.y,
                    c.x,
                    c.y
                ),
            });
            prev_vel = None;
            continue;
        }
        let speed = dist / dt;
        if speed > r.max_speed * r.tolerance {
            v.push(Violation {
                kind: ViolationKind::Speed,
                t: c.t,
                detail: format!("speed {:.2} u/s > {:.2}", speed, r.max_speed),
            });
        }
        let vel = [d[0] / dt, d[1] / dt];
        if let Some(pv) = prev_vel {
            // Only speed *gain* is checked: collisions legitimately stop a
            // player dead, but nothing legitimately launches them.
            let acc = (speed - (pv[0] * pv[0] + pv[1] * pv[1]).sqrt()) / dt;
            if acc > r.max_accel * r.tolerance {
                v.push(Violation {
                    kind: ViolationKind::Accel,
                    t: c.t,
                    detail: format!("accel {:.1} u/s^2 > {:.1}", acc, r.max_accel),
                });
            }
        }
        prev_vel = Some(vel);
        if let Some((cx, cy)) = map.segment_hits_solid([a.x, a.y], [c.x, c.y]) {
            v.push(Violation {
                kind: ViolationKind::WallClip,
                t: c.t,
                detail: format!("path crosses solid cell ({cx},{cy})"),
            });
        }
    }
    let score = round_to(v.iter().map(|x| x.kind.weight()).sum(), 2);
    let mut counts = BTreeMap::new();
    for x in &v {
        *counts
            .entry(
                serde_json::to_value(x.kind)
                    .ok()
                    .and_then(|j| j.as_str().map(String::from))
                    .unwrap_or_default(),
            )
            .or_insert(0) += 1;
    }
    // Keep the first example of each kind for the report.
    let mut seen = std::collections::BTreeSet::new();
    let examples = v.into_iter().filter(|x| seen.insert(x.kind)).collect();
    PlayerVerdict {
        id: p.id.clone(),
        samples: s.len(),
        score,
        flagged: score >= r.flag_score,
        counts,
        examples,
    }
}

pub fn validate_log(log: &MoveLog, r: &MoveRules) -> crate::common::Result<Vec<PlayerVerdict>> {
    if log.map.cell <= 0.0 || log.map.rows.is_empty() {
        return Err(SecError::Invalid(
            "map must have a positive cell size and at least one row".into(),
        ));
    }
    Ok(log
        .players
        .iter()
        .map(|p| validate_player(p, &log.map, r))
        .collect())
}

// ---------------------------------------------------------------- generator

pub fn gen_map(rng: &mut Rng, w: usize, h: usize) -> GridMap {
    let mut g = vec![vec![b'.'; w]; h];
    for x in 0..w {
        g[0][x] = b'#';
        g[h - 1][x] = b'#';
    }
    for row in g.iter_mut() {
        row[0] = b'#';
        row[w - 1] = b'#';
    }
    for _ in 0..(w * h / 60) {
        let (x, y) = (
            2 + rng.below(w as u64 - 6) as usize,
            2 + rng.below(h as u64 - 6) as usize,
        );
        let horiz = rng.chance(0.5);
        for k in 0..4 {
            let (cx, cy) = if horiz { (x + k, y) } else { (x, y + k) };
            g[cy][cx] = b'#';
        }
    }
    GridMap {
        cell: 1.0,
        rows: g
            .into_iter()
            .map(|r| String::from_utf8(r).unwrap_or_default())
            .collect(),
    }
}

/// kind: legit | speedhack | teleport | noclip | fly
pub fn gen_player(
    rng: &mut Rng,
    id: &str,
    kind: &str,
    map: &GridMap,
    r: &MoveRules,
    ticks: usize,
) -> PlayerMoves {
    let dt = 0.05;
    let free = |rng: &mut Rng| loop {
        let x = rng.range(1.0, map.rows[0].len() as f64 - 1.0);
        let y = rng.range(1.0, map.rows.len() as f64 - 1.0);
        if !map.solid(x.floor() as i64, y.floor() as i64) {
            return [x, y];
        }
    };
    let speed_mul = if kind == "speedhack" { 1.7 } else { 0.92 };
    let mut pos = free(rng);
    let mut goal = free(rng);
    let mut vel = [0.0f64; 2];
    let (mut z, mut vz, mut grounded) = (0.0f64, 0.0f64, true);
    let mut samples = Vec::with_capacity(ticks);
    for i in 0..ticks {
        let t = i as f64 * 50.0;
        let to = [goal[0] - pos[0], goal[1] - pos[1]];
        let dist = (to[0] * to[0] + to[1] * to[1]).sqrt();
        if dist < 0.5 {
            goal = free(rng);
        }
        let vmax = r.max_speed * speed_mul;
        let desired = if dist > 1e-9 {
            [to[0] / dist * vmax, to[1] / dist * vmax]
        } else {
            [0.0, 0.0]
        };
        let mut dv = [desired[0] - vel[0], desired[1] - vel[1]];
        let dvl = (dv[0] * dv[0] + dv[1] * dv[1]).sqrt();
        let amax = r.max_accel * 0.9 * speed_mul.max(1.0) * dt;
        if dvl > amax {
            dv = [dv[0] / dvl * amax, dv[1] / dvl * amax];
        }
        vel = [vel[0] + dv[0], vel[1] + dv[1]];
        let next = [pos[0] + vel[0] * dt, pos[1] + vel[1] * dt];
        if kind == "noclip" || map.segment_hits_solid(pos, next).is_none() {
            pos = next;
        } else {
            vel = [0.0, 0.0];
            goal = free(rng);
        }
        if kind == "teleport" && i % 60 == 59 {
            pos = free(rng);
            vel = [0.0, 0.0];
        }
        if kind == "noclip"
            && map.solid(pos[0].floor() as i64, pos[1].floor() as i64)
            && rng.chance(0.02)
        {
            goal = free(rng);
        }
        // Jumps: ballistic arc; the fly hack simply hovers.
        if grounded && rng.chance(0.03) {
            grounded = false;
            vz = 5.0;
        }
        if !grounded {
            if kind == "fly" {
                z = 2.0;
            } else {
                vz -= 15.0 * dt;
                z += vz * dt;
                if z <= 0.0 {
                    z = 0.0;
                    grounded = true;
                }
            }
        }
        samples.push(Sample {
            t,
            x: round_to(pos[0], 4),
            y: round_to(pos[1], 4),
            z: round_to(z, 3),
            grounded,
        });
    }
    PlayerMoves {
        id: id.to_string(),
        label: Some(kind.to_string()),
        samples,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_map() -> GridMap {
        GridMap {
            cell: 1.0,
            rows: vec![
                "#####".into(),
                "#...#".into(),
                "#.#.#".into(),
                "#...#".into(),
                "#####".into(),
            ],
        }
    }

    #[test]
    fn traversal_detects_wall_and_corner() {
        let m = tiny_map();
        assert_eq!(m.segment_hits_solid([1.5, 2.5], [3.5, 2.5]), Some((2, 2)));
        assert_eq!(m.segment_hits_solid([1.5, 1.5], [3.5, 1.5]), None);
        // Diagonal cutting the corner of the pillar at (2,2).
        assert!(m.segment_hits_solid([1.9, 1.5], [2.5, 3.5]).is_some());
    }

    #[test]
    fn legit_clean_cheaters_flagged() {
        let mut rng = Rng::new(11);
        let map = gen_map(&mut rng, 30, 30);
        let r = MoveRules::default();
        for kind in ["legit", "speedhack", "teleport", "noclip", "fly"] {
            let p = gen_player(&mut rng, kind, kind, &map, &r, 600);
            let v = validate_player(&p, &map, &r);
            assert_eq!(v.flagged, kind != "legit", "{kind}: {:?}", v.counts);
        }
    }

    #[test]
    fn time_reversal_is_a_violation() {
        let s = |t, x| Sample {
            t,
            x,
            y: 1.5,
            z: 0.0,
            grounded: true,
        };
        let p = PlayerMoves {
            id: "a".into(),
            label: None,
            samples: vec![s(0.0, 1.5), s(50.0, 1.6), s(40.0, 1.7)],
        };
        let v = validate_player(&p, &tiny_map(), &MoveRules::default());
        assert_eq!(v.counts.get("time_reversal"), Some(&1));
    }
}
