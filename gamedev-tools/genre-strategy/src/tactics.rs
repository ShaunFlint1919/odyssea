//! Turn-based tactics combat simulator.
//!
//! Two teams start on opposite edges of a grid. Every round all living units
//! act in initiative order (random tie-break): advance toward the nearest
//! enemy, then attack if in range (hit chance = hit - evade, damage roll -
//! armor). Monte Carlo matchups between every pair of team compositions
//! produce a win-rate matrix; dominant compositions and side bias fail.

use crate::common::{GsError, GsResult, Rng};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct TacticsConfig {
    pub width: i32,
    pub height: i32,
    #[serde(default = "d_rounds")]
    pub max_rounds: u32,
    /// Fail if a team's mean win rate against all others exceeds this.
    pub dominance: f64,
    /// Fail if mirror matches favour one side by more than this.
    pub side_bias: f64,
    pub units: Vec<UnitDef>,
    pub teams: Vec<TeamDef>,
}
fn d_rounds() -> u32 {
    40
}

#[derive(Debug, Clone, Deserialize)]
pub struct UnitDef {
    pub name: String,
    pub hp: i32,
    pub atk_min: i32,
    pub atk_max: i32,
    pub hit: f64,
    #[serde(default)]
    pub evade: f64,
    #[serde(default)]
    pub armor: i32,
    pub initiative: i32,
    #[serde(rename = "move")]
    pub mv: i32,
    pub range: i32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TeamDef {
    pub name: String,
    pub units: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default)]
struct Live {
    def: usize,
    team: u8,
    hp: i32,
    x: i32,
    y: i32,
}

/// Reusable battle buffers so the simulation loop does not allocate.
pub struct Arena {
    units: Vec<Live>,
    order: Vec<(i64, usize)>,
    occ: Vec<i16>,
}

impl Arena {
    pub fn new(cfg: &TacticsConfig) -> Self {
        Arena {
            units: Vec::with_capacity(64),
            order: Vec::with_capacity(64),
            occ: vec![-1; (cfg.width * cfg.height) as usize],
        }
    }
}

/// Battle outcome: 0 = left team wins, 1 = right team wins, 2 = draw.
pub fn battle(
    cfg: &TacticsConfig,
    left: &[usize],
    right: &[usize],
    rng: &mut Rng,
    a: &mut Arena,
) -> u8 {
    a.units.clear();
    a.occ.iter_mut().for_each(|o| *o = -1);
    for (team, comp) in [left, right].into_iter().enumerate() {
        for (k, &def) in comp.iter().enumerate() {
            let col = k as i32 / cfg.height;
            let row = k as i32 % cfg.height;
            let y = (cfg.height - comp.len().min(cfg.height as usize) as i32) / 2 + row;
            let x = if team == 0 { col } else { cfg.width - 1 - col };
            let idx = a.units.len();
            a.occ[(y * cfg.width + x) as usize] = idx as i16;
            a.units.push(Live {
                def,
                team: team as u8,
                hp: cfg.units[def].hp,
                x,
                y,
            });
        }
    }
    for _ in 0..cfg.max_rounds {
        a.order.clear();
        for (i, u) in a.units.iter().enumerate() {
            if u.hp > 0 {
                let key =
                    cfg.units[u.def].initiative as i64 * 1_000_000 + rng.below(1_000_000) as i64;
                a.order.push((key, i));
            }
        }
        a.order.sort_unstable_by_key(|p| std::cmp::Reverse(p.0));
        for oi in 0..a.order.len() {
            let i = a.order[oi].1;
            if a.units[i].hp <= 0 {
                continue;
            }
            act(cfg, i, rng, a);
        }
        let alive = |t: u8| a.units.iter().any(|u| u.team == t && u.hp > 0);
        match (alive(0), alive(1)) {
            (true, false) => return 0,
            (false, true) => return 1,
            (false, false) => return 2,
            _ => {}
        }
    }
    2
}

fn dist(p: &Live, q: &Live) -> i32 {
    (p.x - q.x).abs() + (p.y - q.y).abs()
}

fn act(cfg: &TacticsConfig, i: usize, rng: &mut Rng, a: &mut Arena) {
    let me = a.units[i];
    let d = &cfg.units[me.def];
    let target = a
        .units
        .iter()
        .enumerate()
        .filter(|(_, u)| u.team != me.team && u.hp > 0)
        .min_by_key(|(_, u)| (dist(&me, u), u.hp))
        .map(|(j, _)| j);
    let Some(t) = target else { return };
    let mut steps = d.mv;
    while steps > 0 && dist(&a.units[i], &a.units[t]) > d.range {
        let (cx, cy) = (a.units[i].x, a.units[i].y);
        let cur = dist(&a.units[i], &a.units[t]);
        let mut best = None;
        for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let (nx, ny) = (cx + dx, cy + dy);
            if nx < 0 || ny < 0 || nx >= cfg.width || ny >= cfg.height {
                continue;
            }
            if a.occ[(ny * cfg.width + nx) as usize] >= 0 {
                continue;
            }
            let nd = (nx - a.units[t].x).abs() + (ny - a.units[t].y).abs();
            if nd < cur && best.map(|(_, _, bd)| nd < bd).unwrap_or(true) {
                best = Some((nx, ny, nd));
            }
        }
        let Some((nx, ny, _)) = best else { break };
        a.occ[(cy * cfg.width + cx) as usize] = -1;
        a.occ[(ny * cfg.width + nx) as usize] = i as i16;
        a.units[i].x = nx;
        a.units[i].y = ny;
        steps -= 1;
    }
    if dist(&a.units[i], &a.units[t]) <= d.range {
        let td = &cfg.units[a.units[t].def];
        let p = (d.hit - td.evade).clamp(0.05, 0.95);
        if rng.chance(p) {
            let dmg = (rng.range_i64(d.atk_min as i64, d.atk_max as i64) as i32 - td.armor).max(1);
            a.units[t].hp -= dmg;
            if a.units[t].hp <= 0 {
                let (tx, ty) = (a.units[t].x, a.units[t].y);
                a.occ[(ty * cfg.width + tx) as usize] = -1;
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TacticsReport {
    pub teams: Vec<String>,
    /// matrix[i][j] = win rate of team i vs team j (draws count half).
    pub matrix: Vec<Vec<f64>>,
    pub mean_win_rate: Vec<f64>,
    /// Mirror-match left-side win rate minus right-side win rate.
    pub side_bias: Vec<f64>,
    pub battles_per_pair: u32,
    pub failures: Vec<String>,
    pub pass: bool,
}

fn resolve_teams(cfg: &TacticsConfig) -> GsResult<Vec<Vec<usize>>> {
    let cap = (cfg.height * cfg.width / 2).max(1) as usize;
    cfg.teams
        .iter()
        .map(|t| {
            if t.units.is_empty() || t.units.len() > cap.min(64) {
                return Err(GsError::Invalid(format!(
                    "team '{}' must have 1..={} units",
                    t.name,
                    cap.min(64)
                )));
            }
            t.units
                .iter()
                .map(|n| {
                    cfg.units.iter().position(|u| &u.name == n).ok_or_else(|| {
                        GsError::Invalid(format!("team '{}': unknown unit '{n}'", t.name))
                    })
                })
                .collect()
        })
        .collect()
}

pub fn analyze(cfg: &TacticsConfig, battles: u32, seed: u64) -> GsResult<TacticsReport> {
    if cfg.width < 2 || cfg.height < 1 || cfg.teams.len() < 2 {
        return Err(GsError::Invalid(
            "need a grid of at least 2x1 and 2+ teams".into(),
        ));
    }
    let comps = resolve_teams(cfg)?;
    let n = comps.len();
    let battles = battles.max(2);
    let pairs: Vec<(usize, usize)> = (0..n).flat_map(|i| (i..n).map(move |j| (i, j))).collect();
    let results: Vec<(usize, usize, f64, f64)> = pairs
        .par_iter()
        .enumerate()
        .map(|(pi, &(i, j))| {
            let mut rng = Rng::stream(seed, pi as u64);
            let mut arena = Arena::new(cfg);
            let (mut score_i, mut left_wins, mut right_wins) = (0.0, 0u32, 0u32);
            for b in 0..battles {
                let i_left = b % 2 == 0;
                let (l, r) = if i_left {
                    (&comps[i], &comps[j])
                } else {
                    (&comps[j], &comps[i])
                };
                let out = battle(cfg, l, r, &mut rng, &mut arena);
                match out {
                    0 => left_wins += 1,
                    1 => right_wins += 1,
                    _ => {}
                }
                score_i += match (out, i_left) {
                    (2, _) => 0.5,
                    (0, true) | (1, false) => 1.0,
                    _ => 0.0,
                };
            }
            let side = (left_wins as f64 - right_wins as f64) / battles as f64;
            (i, j, score_i / battles as f64, side)
        })
        .collect();
    let mut matrix = vec![vec![0.5; n]; n];
    let mut side_bias = vec![0.0; n];
    for (i, j, w, side) in results {
        if i == j {
            side_bias[i] = side;
        } else {
            matrix[i][j] = w;
            matrix[j][i] = 1.0 - w;
        }
    }
    let mean_win_rate: Vec<f64> = (0..n)
        .map(|i| {
            (0..n)
                .filter(|&j| j != i)
                .map(|j| matrix[i][j])
                .sum::<f64>()
                / (n - 1) as f64
        })
        .collect();
    let names: Vec<String> = cfg.teams.iter().map(|t| t.name.clone()).collect();
    let mut failures = Vec::new();
    for i in 0..n {
        if mean_win_rate[i] > cfg.dominance {
            failures.push(format!(
                "team '{}' dominates: mean win rate {:.3} > {:.3}",
                names[i], mean_win_rate[i], cfg.dominance
            ));
        }
        if side_bias[i].abs() > cfg.side_bias {
            failures.push(format!(
                "mirror match '{}' side bias {:+.3} exceeds ±{:.3}",
                names[i], side_bias[i], cfg.side_bias
            ));
        }
    }
    Ok(TacticsReport {
        teams: names,
        matrix,
        mean_win_rate,
        side_bias,
        battles_per_pair: battles,
        pass: failures.is_empty(),
        failures,
    })
}

pub fn render(r: &TacticsReport) -> String {
    let mut s = format!(
        "win-rate matrix (row vs column, {} battles per pair)\n{:>14}",
        r.battles_per_pair, ""
    );
    for t in &r.teams {
        s += &format!(" {:>10.10}", t);
    }
    s += "       mean  side-bias\n";
    for (i, t) in r.teams.iter().enumerate() {
        s += &format!("{:>14.14}", t);
        for v in &r.matrix[i] {
            s += &format!(" {:>10.3}", v);
        }
        s += &format!(" {:>10.3} {:>+10.3}\n", r.mean_win_rate[i], r.side_bias[i]);
    }
    for f in &r.failures {
        s += &format!("FAIL: {f}\n");
    }
    s += if r.pass {
        "RESULT: pass\n"
    } else {
        "RESULT: fail\n"
    };
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(name: &str, hp: i32, atk: i32) -> UnitDef {
        UnitDef {
            name: name.into(),
            hp,
            atk_min: atk,
            atk_max: atk + 2,
            hit: 0.8,
            evade: 0.1,
            armor: 0,
            initiative: 5,
            mv: 2,
            range: 1,
        }
    }

    fn cfg(strong_hp: i32) -> TacticsConfig {
        TacticsConfig {
            width: 6,
            height: 4,
            max_rounds: 40,
            dominance: 0.8,
            side_bias: 0.3,
            units: vec![unit("grunt", 20, 4), unit("titan", strong_hp, 6)],
            teams: vec![
                TeamDef {
                    name: "grunts".into(),
                    units: vec!["grunt".into(), "grunt".into()],
                },
                TeamDef {
                    name: "titans".into(),
                    units: vec!["titan".into(), "titan".into()],
                },
            ],
        }
    }

    #[test]
    fn stronger_team_wins_more_and_is_flagged() {
        let r = analyze(&cfg(200), 200, 3).unwrap();
        assert!(r.matrix[1][0] > 0.9);
        assert!((r.matrix[0][1] + r.matrix[1][0] - 1.0).abs() < 1e-12);
        assert!(!r.pass);
    }

    #[test]
    fn reproducible_and_unknown_unit_rejected() {
        let a = analyze(&cfg(22), 100, 7).unwrap();
        let b = analyze(&cfg(22), 100, 7).unwrap();
        assert_eq!(a.matrix, b.matrix);
        let mut bad = cfg(22);
        bad.teams[0].units.push("ghost".into());
        assert!(analyze(&bad, 10, 1).is_err());
    }
}
