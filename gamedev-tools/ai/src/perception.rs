//! Perception: sight cones with grid line-of-sight (Amanatides–Woo DDA) and hearing
//! with sound propagated around walls (path distance), plus designer test cases.

use crate::common::Grid;
use crate::pathbench::{Algo, Searcher};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// True if the segment between two points (in tile units) crosses no blocked cell.
/// Passing exactly through a corner is blocked only when both side cells are blocked.
pub fn line_of_sight(grid: &Grid, from: (f64, f64), to: (f64, f64)) -> bool {
    let (mut x, mut y) = (from.0.floor() as i32, from.1.floor() as i32);
    let (tx, ty) = (to.0.floor() as i32, to.1.floor() as i32);
    if !grid.open(x, y) || !grid.open(tx, ty) {
        return false;
    }
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let step_x = if dx > 0.0 { 1 } else { -1 };
    let step_y = if dy > 0.0 { 1 } else { -1 };
    let t_delta_x = if dx != 0.0 {
        1.0 / dx.abs()
    } else {
        f64::INFINITY
    };
    let t_delta_y = if dy != 0.0 {
        1.0 / dy.abs()
    } else {
        f64::INFINITY
    };
    let frac = |v: f64, s: i32| {
        if s > 0 {
            v.floor() + 1.0 - v
        } else {
            v - v.floor()
        }
    };
    let mut t_max_x = if dx != 0.0 {
        frac(from.0, step_x) * t_delta_x
    } else {
        f64::INFINITY
    };
    let mut t_max_y = if dy != 0.0 {
        frac(from.1, step_y) * t_delta_y
    } else {
        f64::INFINITY
    };
    let max_steps = grid.width + grid.height + 4;
    for _ in 0..max_steps {
        if (x, y) == (tx, ty) {
            return true;
        }
        if (t_max_x - t_max_y).abs() < 1e-12 {
            // Exact corner crossing.
            if !grid.open(x + step_x, y) && !grid.open(x, y + step_y) {
                return false;
            }
            x += step_x;
            y += step_y;
            t_max_x += t_delta_x;
            t_max_y += t_delta_y;
        } else if t_max_x < t_max_y {
            x += step_x;
            t_max_x += t_delta_x;
        } else {
            y += step_y;
            t_max_y += t_delta_y;
        }
        if !grid.open(x, y) {
            return false;
        }
    }
    (x, y) == (tx, ty)
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Observer {
    pub pos: (usize, usize),
    /// 0 = east (+x), 90 = south (+y, rows grow downward).
    #[serde(default)]
    pub facing_deg: f64,
    #[serde(default = "d_fov")]
    pub fov_deg: f64,
    #[serde(default = "d_range")]
    pub range: f64,
    /// Hearing radius (path distance) for a noise of loudness 1.
    #[serde(default = "d_hear")]
    pub hearing: f64,
}
fn d_fov() -> f64 {
    90.0
}
fn d_range() -> f64 {
    10.0
}
fn d_hear() -> f64 {
    6.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Sense {
    Seen,
    Heard,
    Unnoticed,
}

#[derive(Debug, Serialize, Clone, Copy)]
pub struct Percept {
    pub distance: f64,
    pub angle_off: f64,
    pub in_range: bool,
    pub in_cone: bool,
    pub los: bool,
    pub sound_path: Option<f64>,
    pub result: Sense,
}

/// Evaluates what `obs` perceives of a target at `target` making `noise` (0 = silent).
pub fn perceive(
    grid: &Grid,
    search: &mut Searcher,
    obs: &Observer,
    target: (usize, usize),
    noise: f64,
) -> Percept {
    let o = (obs.pos.0 as f64 + 0.5, obs.pos.1 as f64 + 0.5);
    let t = (target.0 as f64 + 0.5, target.1 as f64 + 0.5);
    let (dx, dy) = (t.0 - o.0, t.1 - o.1);
    let distance = (dx * dx + dy * dy).sqrt();
    let angle_off = if distance < 1e-9 {
        0.0
    } else {
        let a = dy.atan2(dx).to_degrees() - obs.facing_deg;
        (a + 180.0).rem_euclid(360.0) - 180.0
    }
    .abs();
    let in_range = distance <= obs.range;
    let in_cone = angle_off <= obs.fov_deg / 2.0 + 1e-9;
    let los = in_range && in_cone && line_of_sight(grid, o, t);
    let sound_path = if noise > 0.0 {
        search
            .find(grid, Algo::Astar, true, obs.pos, target)
            .map(|r| r.cost)
    } else {
        None
    };
    let result = if los {
        Sense::Seen
    } else if sound_path.is_some_and(|d| d <= obs.hearing * noise) {
        Sense::Heard
    } else {
        Sense::Unnoticed
    };
    Percept {
        distance,
        angle_off,
        in_range,
        in_cone,
        los,
        sound_path,
        result,
    }
}

#[derive(Debug, Deserialize)]
pub struct Suite {
    pub map: String,
    pub observers: BTreeMap<String, Observer>,
    pub cases: Vec<TestCase>,
}

#[derive(Debug, Deserialize)]
pub struct TestCase {
    pub name: String,
    pub observer: String,
    pub target: (usize, usize),
    #[serde(default)]
    pub noise: f64,
    pub expect: Sense,
}

/// ASCII coverage map: `o` observer, `*` visible, `.` hidden floor, `#` wall.
pub fn coverage(grid: &Grid, obs: &Observer) -> (String, usize) {
    let mut s = String::new();
    let mut n = 0;
    let o = (obs.pos.0 as f64 + 0.5, obs.pos.1 as f64 + 0.5);
    for y in 0..grid.height {
        for x in 0..grid.width {
            let c = if (x, y) == obs.pos {
                'o'
            } else if grid.cost[grid.idx(x, y)] == 0 {
                '#'
            } else {
                let t = (x as f64 + 0.5, y as f64 + 0.5);
                let (dx, dy) = (t.0 - o.0, t.1 - o.1);
                let d = (dx * dx + dy * dy).sqrt();
                let ang = ((dy.atan2(dx).to_degrees() - obs.facing_deg + 180.0).rem_euclid(360.0)
                    - 180.0)
                    .abs();
                if d <= obs.range && ang <= obs.fov_deg / 2.0 && line_of_sight(grid, o, t) {
                    n += 1;
                    '*'
                } else {
                    '.'
                }
            };
            s.push(c);
        }
        s.push('\n');
    }
    (s, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn los_blocked_by_wall_and_corners() {
        let g = Grid::parse(".....\n..#..\n.....\n").unwrap();
        assert!(!line_of_sight(&g, (0.5, 1.5), (4.5, 1.5)));
        assert!(line_of_sight(&g, (0.5, 0.5), (4.5, 0.5)));
        let c = Grid::parse(".#\n#.\n").unwrap();
        assert!(!line_of_sight(&c, (0.5, 0.5), (1.5, 1.5)));
        let c2 = Grid::parse("..\n#.\n").unwrap();
        assert!(line_of_sight(&c2, (0.5, 0.5), (1.5, 1.5)));
    }

    #[test]
    fn cone_and_hearing() {
        let g = Grid::parse("..........\n....#.....\n..........\n").unwrap();
        let mut s = Searcher::new(&g);
        let obs = Observer {
            pos: (0, 1),
            facing_deg: 0.0,
            fov_deg: 90.0,
            range: 10.0,
            hearing: 4.0,
        };
        assert_eq!(perceive(&g, &mut s, &obs, (3, 1), 0.0).result, Sense::Seen);
        assert_eq!(
            perceive(&g, &mut s, &obs, (7, 1), 0.0).result,
            Sense::Unnoticed
        );
        // Behind the wall but loud enough to hear around it.
        assert_eq!(perceive(&g, &mut s, &obs, (6, 1), 2.0).result, Sense::Heard);
        let back = Observer {
            facing_deg: 180.0,
            ..obs
        };
        assert_eq!(
            perceive(&g, &mut s, &back, (3, 1), 0.0).result,
            Sense::Unnoticed
        );
    }
}
