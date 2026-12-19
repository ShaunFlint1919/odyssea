//! Platformer jump-arc calculator and ASCII level reachability checker.
//!
//! Units are tiles and seconds; the y axis points down (row 0 is the top of
//! the level). The simulation runs at a fixed timestep and models variable
//! jump height (jump cut on early release), coyote time, air control and a
//! heavier fall gravity.

use crate::common::{GaError, Result};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Fixed simulation timestep (60 Hz).
pub const DT: f64 = 1.0 / 60.0;
const MAX_STEPS: usize = 600;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Movement {
    /// Rising gravity in tiles/s^2.
    pub gravity: f64,
    /// Initial upward velocity in tiles/s.
    pub jump_velocity: f64,
    /// Ground run speed in tiles/s.
    pub run_speed: f64,
    /// Horizontal acceleration while airborne in tiles/s^2.
    pub air_accel: f64,
    /// Multiplier applied to gravity while falling.
    #[serde(default = "one")]
    pub fall_gravity_mult: f64,
    /// Vertical velocity multiplier when the jump button is released early.
    #[serde(default = "one")]
    pub jump_cut: f64,
    /// Grace period after leaving a ledge during which a jump is allowed.
    #[serde(default)]
    pub coyote_time: f64,
    /// Maximum fall speed in tiles/s.
    #[serde(default = "terminal")]
    pub terminal_velocity: f64,
}

fn one() -> f64 {
    1.0
}
fn terminal() -> f64 {
    40.0
}

#[derive(Debug, Deserialize)]
pub struct ParamsFile {
    pub movement: Movement,
}

impl Movement {
    pub fn validate(&self) -> Result<()> {
        let pos = [
            ("gravity", self.gravity),
            ("jump_velocity", self.jump_velocity),
            ("run_speed", self.run_speed),
            ("terminal_velocity", self.terminal_velocity),
            ("fall_gravity_mult", self.fall_gravity_mult),
        ];
        for (n, v) in pos {
            if !(v.is_finite() && v > 0.0) {
                return Err(GaError::Invalid(format!("{n} must be > 0")));
            }
        }
        if !(0.0..=1.0).contains(&self.jump_cut) || self.coyote_time < 0.0 || self.air_accel < 0.0 {
            return Err(GaError::Invalid(
                "jump_cut must be in [0,1], coyote_time and air_accel >= 0".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ArcStats {
    pub max_height: f64,
    pub min_height: f64,
    pub time_to_apex: f64,
    pub airtime_flat: f64,
    pub max_distance_flat: f64,
    pub coyote_bonus: f64,
}

/// One airborne trajectory sample: returns (apex height, time, landing x) on
/// flat ground for a given hold time and horizontal speed.
fn flat_jump(m: &Movement, hold: f64, vx: f64) -> (f64, f64, f64) {
    let (mut x, mut y, mut vy) = (0.0f64, 0.0f64, -m.jump_velocity);
    let mut apex = 0.0f64;
    let mut cut = false;
    for step in 1..=MAX_STEPS {
        let t = step as f64 * DT;
        if !cut && t > hold && vy < 0.0 {
            vy *= m.jump_cut;
            cut = true;
        }
        let g = if vy < 0.0 {
            m.gravity
        } else {
            m.gravity * m.fall_gravity_mult
        };
        vy = (vy + g * DT).min(m.terminal_velocity);
        y += vy * DT;
        x += vx * DT;
        apex = apex.max(-y);
        if y >= 0.0 && vy > 0.0 {
            return (apex, t, x);
        }
    }
    (apex, MAX_STEPS as f64 * DT, x)
}

pub fn arc_stats(m: &Movement) -> ArcStats {
    let (max_h, air, dist) = flat_jump(m, f64::INFINITY, m.run_speed);
    let (min_h, _, _) = flat_jump(m, 0.0, 0.0);
    ArcStats {
        max_height: max_h,
        min_height: min_h,
        time_to_apex: m.jump_velocity / m.gravity,
        airtime_flat: air,
        max_distance_flat: dist,
        coyote_bonus: m.run_speed * m.coyote_time,
    }
}

#[derive(Debug, Clone)]
pub struct Level {
    pub grid: Vec<Vec<char>>,
    pub start: (usize, usize),
    pub goal: (usize, usize),
}

impl Level {
    pub fn parse(text: &str) -> Result<Level> {
        let grid = crate::common::parse_grid(text, '.');
        let mut start = None;
        let mut goal = None;
        for (r, row) in grid.iter().enumerate() {
            for (c, &ch) in row.iter().enumerate() {
                match ch {
                    'S' => start = Some((r, c)),
                    'G' => goal = Some((r, c)),
                    '#' | '.' | ' ' => {}
                    other => {
                        return Err(GaError::Invalid(format!(
                            "unknown tile '{other}' at row {r} col {c}"
                        )))
                    }
                }
            }
        }
        let start = start.ok_or_else(|| GaError::Invalid("level has no S".into()))?;
        let goal = goal.ok_or_else(|| GaError::Invalid("level has no G".into()))?;
        Ok(Level { grid, start, goal })
    }
    fn h(&self) -> usize {
        self.grid.len()
    }
    fn w(&self) -> usize {
        self.grid.first().map_or(0, |r| r.len())
    }
    pub fn solid(&self, r: i64, c: i64) -> bool {
        if c < 0 || c >= self.w() as i64 {
            return true; // side walls
        }
        if r < 0 || r >= self.h() as i64 {
            return false; // open sky / pit
        }
        self.grid[r as usize][c as usize] == '#'
    }
    /// A cell is standable if it is empty with solid ground below.
    pub fn standable(&self, r: i64, c: i64) -> bool {
        r >= 0 && r + 1 < self.h() as i64 && !self.solid(r, c) && self.solid(r + 1, c)
    }
}

/// Simulate one airborne trajectory starting at feet position (x, y) and
/// return the standable cell where it lands, if any.
fn simulate_air(
    lv: &Level,
    m: &Movement,
    (x0, y0): (f64, f64),
    (vx0, vy0): (f64, f64),
    dir: f64,
    hold: f64,
) -> Option<(usize, usize)> {
    let (mut x, mut y, mut vx, mut vy) = (x0, y0, vx0, vy0);
    let mut cut = false;
    let target_vx = dir * m.run_speed;
    for step in 1..=MAX_STEPS {
        let t = step as f64 * DT;
        if !cut && t > hold && vy < 0.0 {
            vy *= m.jump_cut;
            cut = true;
        }
        let g = if vy < 0.0 {
            m.gravity
        } else {
            m.gravity * m.fall_gravity_mult
        };
        vy = (vy + g * DT).min(m.terminal_velocity);
        let dv = target_vx - vx;
        let max_dv = m.air_accel * DT;
        vx += dv.clamp(-max_dv, max_dv);
        // Horizontal move with wall collision (body centre is half a tile above feet).
        let nx = x + vx * DT;
        if lv.solid((y - 0.5).floor() as i64, nx.floor() as i64) {
            vx = 0.0;
        } else {
            x = nx;
        }
        let ny = y + vy * DT;
        let col = x.floor() as i64;
        if vy > 0.0 {
            // Feet entered a solid cell from above: land on top of it.
            let land_row = ny.floor() as i64;
            if lv.solid(land_row, col) && y <= land_row as f64 + 1e-9 {
                return lv
                    .standable(land_row - 1, col)
                    .then_some(((land_row - 1) as usize, col as usize));
            }
        } else if lv.solid((ny - 1.0).floor() as i64, col) {
            vy = 0.0; // head bump
            continue;
        }
        y = ny;
        if y > lv.h() as f64 + 2.0 {
            return None;
        }
    }
    None
}

#[derive(Debug, Clone, Serialize)]
pub struct ReachReport {
    pub standable_cells: usize,
    pub reachable_cells: usize,
    pub goal_reachable: bool,
    pub unreachable_ledges: Vec<(usize, usize)>,
    pub map: Vec<String>,
}

/// Breadth-first search over standable cells using walking, falling and
/// simulated jumps sampled over hold times, run-up speeds and air steering.
pub fn reachability(lv: &Level, m: &Movement) -> Result<ReachReport> {
    if !lv.standable(lv.start.0 as i64, lv.start.1 as i64) {
        return Err(GaError::Invalid("S must stand on solid ground".into()));
    }
    let (h, w) = (lv.h(), lv.w());
    let mut seen = vec![vec![false; w]; h];
    let mut q = VecDeque::new();
    seen[lv.start.0][lv.start.1] = true;
    q.push_back(lv.start);
    let holds = [0.0, 0.08, 0.16, 0.25, f64::INFINITY];
    while let Some((r, c)) = q.pop_front() {
        let mut targets: Vec<(usize, usize)> = Vec::new();
        let (ri, ci) = (r as i64, c as i64);
        let feet_y = (r + 1) as f64;
        for d in [-1i64, 1] {
            let nc = ci + d;
            if lv.standable(ri, nc) {
                targets.push((r, nc as usize));
            } else if !lv.solid(ri, nc) {
                // Walk off the ledge and fall with optional steering.
                for dir in [-1.0, 0.0, 1.0] {
                    let x0 = c as f64 + 0.5 + d as f64 * 0.51;
                    if let Some(t) =
                        simulate_air(lv, m, (x0, feet_y), (d as f64 * m.run_speed, 0.0), dir, 0.0)
                    {
                        targets.push(t);
                    }
                }
            }
        }
        for start_dir in [-1.0f64, 0.0, 1.0] {
            // Coyote time lets a running jump start past the ledge edge.
            let edge_open = start_dir != 0.0
                && !lv.solid(ri + 1, ci + start_dir as i64)
                && !lv.solid(ri, ci + start_dir as i64);
            let x0 = if edge_open {
                c as f64 + 0.5 + start_dir * (0.5 + m.run_speed * m.coyote_time).min(0.99)
            } else {
                c as f64 + 0.5
            };
            for dir in [-1.0, 0.0, 1.0] {
                for &hold in &holds {
                    if let Some(t) = simulate_air(
                        lv,
                        m,
                        (x0, feet_y),
                        (start_dir * m.run_speed, -m.jump_velocity),
                        dir,
                        hold,
                    ) {
                        targets.push(t);
                    }
                }
            }
        }
        for (tr, tc) in targets {
            if !seen[tr][tc] {
                seen[tr][tc] = true;
                q.push_back((tr, tc));
            }
        }
    }
    let mut standable = 0;
    let mut reachable = 0;
    let mut unreachable = Vec::new();
    let mut map = Vec::with_capacity(h);
    for (r, seen_row) in seen.iter().enumerate() {
        let mut line = String::with_capacity(w);
        for (c, &was_seen) in seen_row.iter().enumerate() {
            let ch = lv.grid[r][c];
            if lv.standable(r as i64, c as i64) {
                standable += 1;
                if was_seen {
                    reachable += 1;
                    line.push(if ch == '.' || ch == ' ' { '+' } else { ch });
                } else {
                    unreachable.push((r, c));
                    line.push(if ch == '.' || ch == ' ' { 'x' } else { ch });
                }
            } else {
                line.push(ch);
            }
        }
        map.push(line);
    }
    Ok(ReachReport {
        standable_cells: standable,
        reachable_cells: reachable,
        goal_reachable: seen[lv.goal.0][lv.goal.1],
        unreachable_ledges: unreachable,
        map,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mv() -> Movement {
        Movement {
            gravity: 60.0,
            jump_velocity: 18.0,
            run_speed: 8.0,
            air_accel: 40.0,
            fall_gravity_mult: 1.0,
            jump_cut: 0.4,
            coyote_time: 0.1,
            terminal_velocity: 40.0,
        }
    }

    #[test]
    fn apex_matches_closed_form() {
        let m = mv();
        let s = arc_stats(&m);
        let analytic = m.jump_velocity * m.jump_velocity / (2.0 * m.gravity);
        assert!(
            (s.max_height - analytic).abs() < 0.2,
            "{} vs {analytic}",
            s.max_height
        );
        assert!(s.min_height < s.max_height * 0.6);
    }

    #[test]
    fn small_gap_reachable_big_gap_not() {
        let m = mv();
        let ok = Level::parse("..........\n.S.....G..\n###...####\n").unwrap();
        assert!(reachability(&ok, &m).unwrap().goal_reachable);
        let bad = Level::parse("..............................\n.S..........................G.\n###.......................####\n").unwrap();
        assert!(!reachability(&bad, &m).unwrap().goal_reachable);
    }

    #[test]
    fn tall_wall_blocks() {
        let m = mv();
        let lv = Level::parse("....#....\n....#....\n....#....\n....#....\n....#....\n....#....\n.S..#..G.\n#########\n").unwrap();
        assert!(!reachability(&lv, &m).unwrap().goal_reachable);
        let low = Level::parse(".........\n.........\n....#....\n.S..#..G.\n#########\n").unwrap();
        assert!(reachability(&low, &m).unwrap().goal_reachable);
    }
}
