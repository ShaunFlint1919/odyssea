//! Influence / threat maps: per-team propagation with exponential decay and momentum,
//! ownership, frontlines, safest and most contested cells.

use crate::common::{neighbor_masks, Grid, DIRS8, SQRT2};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Unit {
    pub team: String,
    pub pos: (usize, usize),
    #[serde(default = "one")]
    pub strength: f64,
}
fn one() -> f64 {
    1.0
}

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub map: String,
    pub teams: Vec<String>,
    pub units: Vec<Unit>,
    /// Exponential decay per tile of distance.
    #[serde(default = "d_decay")]
    pub decay: f64,
    /// Blend factor between old and propagated value each iteration (0..1].
    #[serde(default = "d_momentum")]
    pub momentum: f64,
    #[serde(default = "d_iter")]
    pub iterations: usize,
    /// Influence below this is ignored when deciding ownership.
    #[serde(default = "d_thresh")]
    pub threshold: f64,
    /// A cell is contested when runner-up >= this fraction of the leader.
    #[serde(default = "d_contest")]
    pub contest_ratio: f64,
    #[serde(default)]
    pub expect: Vec<Expect>,
}
fn d_decay() -> f64 {
    0.25
}
fn d_momentum() -> f64 {
    0.7
}
fn d_iter() -> usize {
    60
}
fn d_thresh() -> f64 {
    0.05
}
fn d_contest() -> f64 {
    0.75
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Expect {
    pub cell: (usize, usize),
    /// Team name, "contested" or "neutral".
    pub owner: String,
}

/// Propagated influence per team (`maps[t][cell]`).
pub struct InfluenceMap {
    pub teams: Vec<String>,
    pub maps: Vec<Vec<f64>>,
}

/// Iterative propagation: `v' = lerp(v, max(seed, max_n v_n * e^(-decay*step)), momentum)`.
pub fn propagate(grid: &Grid, cfg: &Config) -> Result<InfluenceMap, String> {
    let n = grid.width * grid.height;
    let mut maps = Vec::with_capacity(cfg.teams.len());
    let mut seed = vec![0.0f64; n];
    let mut cur = vec![0.0f64; n];
    let mut nxt = vec![0.0f64; n];
    let (fs, fd) = ((-cfg.decay).exp(), (-cfg.decay * SQRT2).exp());
    let m = cfg.momentum.clamp(0.0, 1.0);
    let masks = neighbor_masks(grid, true);
    let w = grid.width as isize;
    let offs: [isize; 8] = std::array::from_fn(|k| DIRS8[k].1 as isize * w + DIRS8[k].0 as isize);
    let fk: [f64; 8] = std::array::from_fn(|k| if k >= 4 { fd } else { fs });
    for team in &cfg.teams {
        seed.iter_mut().for_each(|s| *s = 0.0);
        for u in cfg.units.iter().filter(|u| &u.team == team) {
            if u.pos.0 >= grid.width
                || u.pos.1 >= grid.height
                || grid.cost[grid.idx(u.pos.0, u.pos.1)] == 0
            {
                return Err(format!(
                    "unit of {} at {:?} is outside the map or in a wall",
                    u.team, u.pos
                ));
            }
            let i = grid.idx(u.pos.0, u.pos.1);
            seed[i] += u.strength;
        }
        cur.copy_from_slice(&seed);
        for _ in 0..cfg.iterations {
            for i in 0..n {
                if grid.cost[i] == 0 {
                    nxt[i] = 0.0;
                    continue;
                }
                let mut best = seed[i];
                // Fixed 8-way loop with selects (no data-dependent branches): an illegal
                // move contributes -inf, which leaves `max` unchanged, matching the
                // original skip of blocked / corner-cutting neighbours.
                let bits = masks[i];
                for k in 0..8 {
                    let legal = (bits >> k) & 1 != 0;
                    let j = if legal {
                        (i as isize + offs[k]) as usize
                    } else {
                        i
                    };
                    let v = cur[j] * fk[k];
                    best = best.max(if legal { v } else { f64::NEG_INFINITY });
                }
                nxt[i] = cur[i] + (best - cur[i]) * m;
            }
            std::mem::swap(&mut cur, &mut nxt);
        }
        maps.push(cur.clone());
    }
    for u in &cfg.units {
        if !cfg.teams.contains(&u.team) {
            return Err(format!("unit team {:?} not listed in teams", u.team));
        }
    }
    Ok(InfluenceMap {
        teams: cfg.teams.clone(),
        maps,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    Wall,
    Neutral,
    Contested,
    Team(usize),
}

#[derive(Debug, Serialize)]
pub struct Summary {
    pub owned_cells: Vec<(String, usize)>,
    pub contested_cells: usize,
    /// Contested cells plus team cells bordering another team's territory.
    pub frontline_cells: usize,
    /// Per team: (cell, margin) where the team's lead over all others is largest.
    pub safest: Vec<(String, (usize, usize), f64)>,
    /// Cell with the highest runner-up influence (maximum tension), and its value.
    pub most_contested: Option<((usize, usize), f64)>,
}

impl InfluenceMap {
    fn top2(&self, i: usize) -> (usize, f64, f64) {
        let (mut bt, mut b1, mut b2) = (0, f64::NEG_INFINITY, f64::NEG_INFINITY);
        for (t, m) in self.maps.iter().enumerate() {
            let v = m[i];
            if v > b1 {
                b2 = b1;
                b1 = v;
                bt = t;
            } else if v > b2 {
                b2 = v;
            }
        }
        (bt, b1, b2.max(0.0))
    }

    pub fn owner(&self, grid: &Grid, cfg: &Config, i: usize) -> Owner {
        if grid.cost[i] == 0 {
            return Owner::Wall;
        }
        if self.maps.is_empty() {
            return Owner::Neutral;
        }
        let (t, a, b) = self.top2(i);
        if a < cfg.threshold {
            Owner::Neutral
        } else if b >= cfg.threshold && b >= a * cfg.contest_ratio {
            Owner::Contested
        } else {
            Owner::Team(t)
        }
    }

    pub fn summarize(&self, grid: &Grid, cfg: &Config) -> (Summary, Vec<Owner>) {
        let n = grid.width * grid.height;
        let owners: Vec<Owner> = (0..n).map(|i| self.owner(grid, cfg, i)).collect();
        let mut owned = vec![0usize; self.teams.len()];
        let (mut contested, mut front) = (0, 0);
        for i in 0..n {
            match owners[i] {
                Owner::Team(t) => {
                    owned[t] += 1;
                    let (x, y) = grid.xy(i);
                    let is_front = DIRS8[..4].iter().any(|&(dx, dy)| {
                        let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                        grid.in_bounds(nx, ny)
                            && matches!(owners[grid.idx(nx as usize, ny as usize)], Owner::Team(o) if o != t)
                    });
                    front += usize::from(is_front);
                }
                Owner::Contested => {
                    contested += 1;
                    front += 1;
                }
                _ => {}
            }
        }
        let mut safest = Vec::new();
        for (t, name) in self.teams.iter().enumerate() {
            let mut best: Option<(usize, f64)> = None;
            for i in (0..n).filter(|&i| grid.cost[i] != 0) {
                let other = self
                    .maps
                    .iter()
                    .enumerate()
                    .filter(|&(o, _)| o != t)
                    .map(|(_, m)| m[i])
                    .fold(0.0, f64::max);
                let margin = self.maps[t][i] - other;
                if best.is_none_or(|(_, b)| margin > b) {
                    best = Some((i, margin));
                }
            }
            if let Some((i, m)) = best {
                safest.push((name.clone(), grid.xy(i), m));
            }
        }
        let most_contested = (0..n)
            .filter(|&i| grid.cost[i] != 0)
            .map(|i| (i, self.top2(i).2))
            .filter(|&(_, v)| v > 0.0)
            .fold(None::<(usize, f64)>, |acc, (i, v)| match acc {
                Some((_, b)) if b >= v => acc,
                _ => Some((i, v)),
            })
            .map(|(i, v)| (grid.xy(i), v));
        let owned_cells = self.teams.iter().cloned().zip(owned).collect();
        (
            Summary {
                owned_cells,
                contested_cells: contested,
                frontline_cells: front,
                safest,
                most_contested,
            },
            owners,
        )
    }

    /// Owner letters: team initial (upper case), `+` contested, `.` neutral, `#` wall.
    pub fn render(&self, grid: &Grid, owners: &[Owner]) -> String {
        let mut s = String::new();
        for y in 0..grid.height {
            for x in 0..grid.width {
                s.push(match owners[grid.idx(x, y)] {
                    Owner::Wall => '#',
                    Owner::Neutral => '.',
                    Owner::Contested => '+',
                    Owner::Team(t) => self.teams[t]
                        .chars()
                        .next()
                        .unwrap_or('?')
                        .to_ascii_uppercase(),
                });
            }
            s.push('\n');
        }
        s
    }
}

pub fn owner_name(teams: &[String], o: Owner) -> String {
    match o {
        Owner::Wall => "wall".into(),
        Owner::Neutral => "neutral".into(),
        Owner::Contested => "contested".into(),
        Owner::Team(t) => teams[t].clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(units: Vec<Unit>) -> Config {
        Config {
            map: String::new(),
            teams: vec!["blue".into(), "red".into()],
            units,
            decay: 0.3,
            momentum: 0.7,
            iterations: 60,
            threshold: 0.05,
            contest_ratio: 0.75,
            expect: vec![],
        }
    }

    #[test]
    fn two_armies_make_a_frontline_in_the_middle() {
        let g = Grid::parse(&".".repeat(21)).unwrap();
        let c = cfg(vec![
            Unit {
                team: "blue".into(),
                pos: (0, 0),
                strength: 5.0,
            },
            Unit {
                team: "red".into(),
                pos: (20, 0),
                strength: 5.0,
            },
        ]);
        let im = propagate(&g, &c).unwrap();
        let (s, owners) = im.summarize(&g, &c);
        assert_eq!(owners[0], Owner::Team(0));
        assert_eq!(owners[20], Owner::Team(1));
        assert_eq!(owners[10], Owner::Contested);
        assert_eq!(s.safest[0].1, (0, 0));
        assert_eq!(s.most_contested.unwrap().0, (10, 0));
    }

    #[test]
    fn walls_block_and_decay_is_monotonic() {
        let g = Grid::parse("....#....\n....#....\n").unwrap();
        let c = cfg(vec![Unit {
            team: "blue".into(),
            pos: (0, 0),
            strength: 1.0,
        }]);
        let im = propagate(&g, &c).unwrap();
        assert!(im.maps[0][g.idx(1, 0)] > im.maps[0][g.idx(3, 0)]);
        assert_eq!(im.maps[0][g.idx(6, 0)], 0.0);
        let bad = cfg(vec![Unit {
            team: "green".into(),
            pos: (0, 0),
            strength: 1.0,
        }]);
        assert!(propagate(&g, &bad).is_err());
    }
}
