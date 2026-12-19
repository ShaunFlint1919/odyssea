//! Multiplayer spawn fairness on a grid map. Dijkstra distance fields from every spawn
//! measure distance to objectives, to enemy spawns and map territory per team.
//!
//! Map legend: `#` wall, `.` floor, `~` slow terrain (cost 3), `A`..`H` team spawns,
//! `O` objectives (any other char is floor).

use crate::common::{Grid, WorldError, N4};
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

pub const UNREACHABLE: u32 = u32::MAX;

fn cost(c: char) -> Option<u32> {
    match c {
        '#' => None,
        '~' => Some(3),
        _ => Some(1),
    }
}

/// Dijkstra distance field from multiple sources. Reuses `dist` and `heap` buffers.
pub fn distance_field(map: &Grid<char>, sources: &[(usize, usize)], dist: &mut Vec<u32>) {
    dist.clear();
    dist.resize(map.data.len(), UNREACHABLE);
    let mut heap = BinaryHeap::new();
    for &(x, y) in sources {
        let i = map.idx(x, y);
        dist[i] = 0;
        heap.push(Reverse((0u32, i)));
    }
    while let Some(Reverse((d, i))) = heap.pop() {
        if d > dist[i] {
            continue;
        }
        let (x, y) = ((i % map.w) as i64, (i / map.w) as i64);
        for (ox, oy) in N4 {
            let (nx, ny) = (x + ox, y + oy);
            if !map.in_bounds(nx, ny) {
                continue;
            }
            let j = map.idx(nx as usize, ny as usize);
            if let Some(c) = cost(map.data[j]) {
                let nd = d + c;
                if nd < dist[j] {
                    dist[j] = nd;
                    heap.push(Reverse((nd, j)));
                }
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SpawnInfo {
    pub team: char,
    pub x: usize,
    pub y: usize,
    pub objective_distances: Vec<Option<u32>>,
    pub nearest_enemy_spawn: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TeamSummary {
    pub team: char,
    pub spawns: usize,
    /// Mean over spawns of distance to each objective.
    pub mean_objective_distance: Vec<f64>,
    pub min_enemy_spawn_distance: Option<u32>,
    /// Fraction of walkable cells this team reaches first.
    pub territory: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FairnessReport {
    pub objectives: Vec<(usize, usize)>,
    pub spawns: Vec<SpawnInfo>,
    pub teams: Vec<TeamSummary>,
    /// Per objective: (max-min)/max of team mean distances.
    pub objective_imbalance: Vec<f64>,
    pub territory_imbalance: f64,
    pub problems: Vec<String>,
    pub ok: bool,
}

#[derive(Debug, Clone)]
pub struct Thresholds {
    pub max_imbalance: f64,
    pub max_territory_imbalance: f64,
    pub min_enemy_distance: u32,
}

pub fn analyze(map: &Grid<char>, th: &Thresholds) -> Result<FairnessReport, WorldError> {
    let mut spawn_pos: BTreeMap<char, Vec<(usize, usize)>> = BTreeMap::new();
    let mut objectives = Vec::new();
    for y in 0..map.h {
        for x in 0..map.w {
            match *map.get(x, y) {
                c @ 'A'..='H' => spawn_pos.entry(c).or_default().push((x, y)),
                'O' => objectives.push((x, y)),
                _ => {}
            }
        }
    }
    if spawn_pos.len() < 2 {
        return Err(WorldError::Invalid(
            "map needs spawns for at least two teams (A..H)".into(),
        ));
    }
    let mut problems = Vec::new();
    let mut dist = Vec::new();
    // Per-objective fields are shared by all spawns.
    let mut obj_fields = Vec::new();
    for &o in &objectives {
        distance_field(map, &[o], &mut dist);
        obj_fields.push(dist.clone());
    }
    let mut team_fields = BTreeMap::new();
    for (&t, pos) in &spawn_pos {
        distance_field(map, pos, &mut dist);
        team_fields.insert(t, dist.clone());
    }
    let opt = |d: u32| if d == UNREACHABLE { None } else { Some(d) };
    let mut spawns = Vec::new();
    for (&t, pos) in &spawn_pos {
        for &(x, y) in pos {
            let i = map.idx(x, y);
            let objective_distances: Vec<Option<u32>> =
                obj_fields.iter().map(|f| opt(f[i])).collect();
            let nearest_enemy_spawn = team_fields
                .iter()
                .filter(|(&other, _)| other != t)
                .filter_map(|(_, f)| opt(f[i]))
                .min();
            for (k, d) in objective_distances.iter().enumerate() {
                if d.is_none() {
                    problems.push(format!(
                        "spawn {t} at ({x},{y}) cannot reach objective #{k}"
                    ));
                }
            }
            if let Some(d) = nearest_enemy_spawn {
                if d < th.min_enemy_distance {
                    problems.push(format!(
                        "spawn {t} at ({x},{y}) is {d} from an enemy spawn (< {})",
                        th.min_enemy_distance
                    ));
                }
            }
            spawns.push(SpawnInfo {
                team: t,
                x,
                y,
                objective_distances,
                nearest_enemy_spawn,
            });
        }
    }
    // Territory: walkable cells strictly closer to one team.
    let mut owned: BTreeMap<char, usize> = BTreeMap::new();
    let mut walkable = 0usize;
    for i in 0..map.data.len() {
        if cost(map.data[i]).is_none() {
            continue;
        }
        walkable += 1;
        let mut best = (UNREACHABLE, None);
        let mut tie = false;
        for (&t, f) in &team_fields {
            if f[i] < best.0 {
                best = (f[i], Some(t));
                tie = false;
            } else if f[i] == best.0 {
                tie = true;
            }
        }
        if let (false, Some(t)) = (tie, best.1) {
            *owned.entry(t).or_default() += 1;
        }
    }
    let mut teams = Vec::new();
    for &t in spawn_pos.keys() {
        let mine: Vec<&SpawnInfo> = spawns.iter().filter(|s| s.team == t).collect();
        let mean_objective_distance = (0..objectives.len())
            .map(|k| {
                let ds: Vec<u32> = mine
                    .iter()
                    .filter_map(|s| s.objective_distances[k])
                    .collect();
                if ds.is_empty() {
                    f64::INFINITY
                } else {
                    ds.iter().map(|&d| d as f64).sum::<f64>() / ds.len() as f64
                }
            })
            .collect();
        teams.push(TeamSummary {
            team: t,
            spawns: mine.len(),
            mean_objective_distance,
            min_enemy_spawn_distance: mine.iter().filter_map(|s| s.nearest_enemy_spawn).min(),
            territory: *owned.get(&t).unwrap_or(&0) as f64 / walkable.max(1) as f64,
        });
    }
    let rel = |vals: &mut dyn Iterator<Item = f64>| -> f64 {
        let v: Vec<f64> = vals.collect();
        let hi = v.iter().cloned().fold(f64::MIN, f64::max);
        let lo = v.iter().cloned().fold(f64::MAX, f64::min);
        if !hi.is_finite() {
            1.0
        } else if hi <= 0.0 {
            0.0
        } else {
            (hi - lo) / hi
        }
    };
    let objective_imbalance: Vec<f64> = (0..objectives.len())
        .map(|k| rel(&mut teams.iter().map(|t| t.mean_objective_distance[k])))
        .collect();
    let territory_imbalance = rel(&mut teams.iter().map(|t| t.territory));
    for (k, &imb) in objective_imbalance.iter().enumerate() {
        if imb > th.max_imbalance {
            problems.push(format!(
                "objective #{k} at {:?}: team distance imbalance {:.1}% > {:.1}%",
                objectives[k],
                imb * 100.0,
                th.max_imbalance * 100.0
            ));
        }
    }
    if territory_imbalance > th.max_territory_imbalance {
        problems.push(format!(
            "territory imbalance {:.1}% > {:.1}%",
            territory_imbalance * 100.0,
            th.max_territory_imbalance * 100.0
        ));
    }
    Ok(FairnessReport {
        ok: problems.is_empty(),
        objectives,
        spawns,
        teams,
        objective_imbalance,
        territory_imbalance,
        problems,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::parse_ascii;

    fn th() -> Thresholds {
        Thresholds {
            max_imbalance: 0.1,
            max_territory_imbalance: 0.2,
            min_enemy_distance: 4,
        }
    }

    #[test]
    fn symmetric_map_is_fair() {
        let m = parse_ascii("#########\n#A..O..B#\n#.......#\n#########\n", '#').unwrap();
        let r = analyze(&m, &th()).unwrap();
        assert!(r.ok, "{:?}", r.problems);
        assert_eq!(r.objective_imbalance, vec![0.0]);
        assert!((r.teams[0].territory - r.teams[1].territory).abs() < 1e-9);
    }

    #[test]
    fn lopsided_map_fails() {
        let m = parse_ascii("###########\n#A.O.....B#\n###########\n", '#').unwrap();
        let r = analyze(&m, &th()).unwrap();
        assert!(!r.ok);
        assert!(r.objective_imbalance[0] > 0.5);
    }

    #[test]
    fn slow_terrain_costs_more() {
        let m = parse_ascii("#####\n#A~O#\n#####\n", '#').unwrap();
        let mut d = Vec::new();
        distance_field(&m, &[(1, 1)], &mut d);
        assert_eq!(d[m.idx(3, 1)], 4);
        assert_eq!(d[m.idx(0, 0)], UNREACHABLE);
    }
}
