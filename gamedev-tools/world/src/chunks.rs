//! World-partition streaming planner: evaluates candidate cell sizes, derives load radii
//! from the view distance, and checks per-cell and resident memory/object budgets.

use crate::common::{Rng, WorldError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WorldSpec {
    /// World extent: [min_x, min_y, max_x, max_y].
    pub bounds: [f64; 4],
    pub view_distance: f64,
    pub budget: Budget,
    #[serde(default = "default_candidates")]
    pub candidate_cells: Vec<f64>,
    /// Fixed bookkeeping cost per loaded cell, in KB.
    #[serde(default = "default_overhead")]
    pub cell_overhead_kb: f64,
    #[serde(default)]
    pub objects: Vec<Object>,
}

fn default_candidates() -> Vec<f64> {
    vec![64.0, 128.0, 256.0, 512.0, 1024.0]
}
fn default_overhead() -> f64 {
    64.0
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Budget {
    /// Peak resident memory for all loaded cells, MB.
    pub memory_mb: f64,
    pub max_cell_memory_mb: f64,
    pub max_objects_per_cell: usize,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Object {
    pub name: String,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub radius: f64,
    pub memory_kb: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CellPlan {
    pub cell_size: f64,
    pub grid: [usize; 2],
    pub load_radius_cells: usize,
    pub cells_loaded_max: usize,
    pub max_cell_memory_mb: f64,
    pub max_cell_objects: usize,
    pub peak_resident_mb: f64,
    pub mean_resident_mb: f64,
    /// Worst memory streamed in when the player crosses one cell boundary.
    pub worst_stream_in_mb: f64,
    /// Objects larger than a cell, kept in an always-resident layer.
    pub spanning_objects: usize,
    pub persistent_mb: f64,
    pub violations: Vec<String>,
    pub valid: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub chosen: Option<f64>,
    pub candidates: Vec<CellPlan>,
}

/// Evaluate one candidate cell size.
pub fn evaluate(spec: &WorldSpec, cell: f64) -> CellPlan {
    let [x0, y0, x1, y1] = spec.bounds;
    let gw = (((x1 - x0) / cell).ceil() as usize).max(1);
    let gh = (((y1 - y0) / cell).ceil() as usize).max(1);
    let mut mem = vec![0.0f64; gw * gh];
    let mut cnt = vec![0usize; gw * gh];
    // Objects larger than a cell are promoted to an always-resident layer; the rest
    // belong to the cell containing their centre, so each is counted exactly once.
    let mut spanning = 0;
    let mut persistent_kb = 0.0;
    let to_cell =
        |v: f64, lo: f64, n: usize| (((v - lo) / cell).floor().max(0.0) as usize).min(n - 1);
    for o in &spec.objects {
        if o.radius * 2.0 > cell {
            spanning += 1;
            persistent_kb += o.memory_kb;
            continue;
        }
        let i = to_cell(o.y, y0, gh) * gw + to_cell(o.x, x0, gw);
        mem[i] += o.memory_kb;
        cnt[i] += 1;
    }
    for m in mem.iter_mut() {
        *m += spec.cell_overhead_kb;
    }
    // Load radius: a cell is loaded if any part of it may be within view distance of the
    // player anywhere in the current cell.
    let r = (spec.view_distance / cell).ceil() as i64;
    let reach = spec.view_distance + cell * std::f64::consts::SQRT_2;
    let mut offsets = Vec::new();
    for dy in -r - 1..=r + 1 {
        for dx in -r - 1..=r + 1 {
            let d = ((dx * dx + dy * dy) as f64).sqrt() * cell;
            if d <= reach {
                offsets.push((dx, dy));
            }
        }
    }
    let window = |cx: usize, cy: usize| -> f64 {
        let mut s = 0.0;
        for &(dx, dy) in &offsets {
            let (nx, ny) = (cx as i64 + dx, cy as i64 + dy);
            if nx >= 0 && ny >= 0 && (nx as usize) < gw && (ny as usize) < gh {
                s += mem[ny as usize * gw + nx as usize];
            }
        }
        s
    };
    // Offsets (relative to the new centre) that enter the window when moving one cell in +x.
    let entering: Vec<(i64, i64)> = offsets
        .iter()
        .copied()
        .filter(|&(dx, dy)| !offsets.contains(&(dx + 1, dy)))
        .collect();
    let (mut peak, mut total) = (persistent_kb, 0.0f64);
    let mut worst_in = 0.0f64;
    for cy in 0..gh {
        for cx in 0..gw {
            let w = window(cx, cy) + persistent_kb;
            peak = peak.max(w);
            total += w;
            // Moving +x: newly loaded cells are those in the new window but not the old.
            if cx + 1 < gw {
                let mut s = 0.0;
                for &(dx, dy) in &entering {
                    let (nx, ny) = (cx as i64 + 1 + dx, cy as i64 + dy);
                    if nx >= 0 && ny >= 0 && (nx as usize) < gw && (ny as usize) < gh {
                        s += mem[ny as usize * gw + nx as usize];
                    }
                }
                worst_in = worst_in.max(s);
            }
        }
    }
    let max_cell_kb = mem.iter().cloned().fold(0.0, f64::max);
    let max_cnt = cnt.iter().copied().max().unwrap_or(0);
    let mut violations = Vec::new();
    let b = &spec.budget;
    if peak / 1024.0 > b.memory_mb {
        violations.push(format!(
            "peak resident {:.1} MB > budget {} MB",
            peak / 1024.0,
            b.memory_mb
        ));
    }
    if max_cell_kb / 1024.0 > b.max_cell_memory_mb {
        violations.push(format!(
            "cell memory {:.1} MB > {} MB",
            max_cell_kb / 1024.0,
            b.max_cell_memory_mb
        ));
    }
    if max_cnt > b.max_objects_per_cell {
        violations.push(format!(
            "cell holds {max_cnt} objects > {}",
            b.max_objects_per_cell
        ));
    }
    let round = |v: f64| (v * 1000.0).round() / 1000.0;
    CellPlan {
        cell_size: cell,
        grid: [gw, gh],
        load_radius_cells: r as usize,
        cells_loaded_max: offsets.len(),
        max_cell_memory_mb: round(max_cell_kb / 1024.0),
        max_cell_objects: max_cnt,
        peak_resident_mb: round(peak / 1024.0),
        mean_resident_mb: round(total / (gw * gh) as f64 / 1024.0),
        worst_stream_in_mb: round(worst_in / 1024.0),
        spanning_objects: spanning,
        persistent_mb: round(persistent_kb / 1024.0),
        valid: violations.is_empty(),
        violations,
    }
}

/// Evaluate every candidate and pick the valid one with the lowest peak resident memory
/// (ties broken by lower stream-in cost, then larger cells).
pub fn plan(spec: &WorldSpec) -> Result<Plan, WorldError> {
    let [x0, y0, x1, y1] = spec.bounds;
    if x1 <= x0 || y1 <= y0 {
        return Err(WorldError::Invalid(
            "bounds must be [min_x, min_y, max_x, max_y]".into(),
        ));
    }
    if spec.candidate_cells.iter().any(|&c| c.is_nan() || c <= 0.0)
        || spec.candidate_cells.is_empty()
    {
        return Err(WorldError::Invalid(
            "candidate cell sizes must be positive".into(),
        ));
    }
    for &c in &spec.candidate_cells {
        let cells = ((x1 - x0) / c).ceil() * ((y1 - y0) / c).ceil();
        if cells > 4_000_000.0 {
            return Err(WorldError::Invalid(format!(
                "cell size {c} yields too many cells"
            )));
        }
    }
    let candidates: Vec<CellPlan> = spec
        .candidate_cells
        .iter()
        .map(|&c| evaluate(spec, c))
        .collect();
    let chosen = candidates
        .iter()
        .filter(|c| c.valid)
        .min_by(|a, b| {
            a.peak_resident_mb
                .total_cmp(&b.peak_resident_mb)
                .then(a.worst_stream_in_mb.total_cmp(&b.worst_stream_in_mb))
                .then(b.cell_size.total_cmp(&a.cell_size))
        })
        .map(|c| c.cell_size);
    Ok(Plan { chosen, candidates })
}

/// Synthesize a clustered object list (towns of small props plus scattered large landmarks).
pub fn synthesize(bounds: [f64; 4], count: usize, seed: u64) -> Vec<Object> {
    let mut rng = Rng::new(seed);
    let [x0, y0, x1, y1] = bounds;
    let clusters: Vec<(f64, f64)> = (0..(count / 200).max(1))
        .map(|_| (rng.range_f64(x0, x1), rng.range_f64(y0, y1)))
        .collect();
    (0..count)
        .map(|i| {
            if i % 50 == 0 {
                Object {
                    name: format!("landmark_{i}"),
                    x: rng.range_f64(x0, x1),
                    y: rng.range_f64(y0, y1),
                    radius: rng.range_f64(20.0, 120.0),
                    memory_kb: rng.range_f64(4096.0, 16384.0),
                }
            } else {
                let (cx, cy) = clusters[rng.below(clusters.len())];
                let spread = (x1 - x0).min(y1 - y0) * 0.05;
                Object {
                    name: format!("prop_{i}"),
                    x: (cx + rng.range_f64(-spread, spread)).clamp(x0, x1),
                    y: (cy + rng.range_f64(-spread, spread)).clamp(y0, y1),
                    radius: rng.range_f64(0.5, 4.0),
                    memory_kb: rng.range_f64(16.0, 512.0),
                }
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(objects: Vec<Object>, mem: f64) -> WorldSpec {
        WorldSpec {
            bounds: [0.0, 0.0, 1024.0, 1024.0],
            view_distance: 200.0,
            budget: Budget {
                memory_mb: mem,
                max_cell_memory_mb: 256.0,
                max_objects_per_cell: 1000,
            },
            candidate_cells: vec![64.0, 128.0, 256.0],
            cell_overhead_kb: 64.0,
            objects,
        }
    }

    #[test]
    fn large_objects_go_persistent() {
        let s = spec(
            vec![
                Object {
                    name: "small".into(),
                    x: 128.0,
                    y: 128.0,
                    radius: 10.0,
                    memory_kb: 1024.0,
                },
                Object {
                    name: "huge".into(),
                    x: 500.0,
                    y: 500.0,
                    radius: 100.0,
                    memory_kb: 2048.0,
                },
            ],
            1000.0,
        );
        let p = evaluate(&s, 128.0);
        assert_eq!(p.spanning_objects, 1);
        assert_eq!(p.max_cell_objects, 1);
        assert!((p.max_cell_memory_mb - (1024.0 + 64.0) / 1024.0).abs() < 1e-3);
        assert!((p.persistent_mb - 2.0).abs() < 1e-3);
        assert!(p.peak_resident_mb >= 3.0);
    }

    #[test]
    fn plan_picks_valid_and_detects_over_budget() {
        let objs = synthesize([0.0, 0.0, 1024.0, 1024.0], 2000, 3);
        let ok = plan(&spec(objs.clone(), 4096.0)).unwrap();
        assert!(ok.chosen.is_some());
        let bad = plan(&spec(objs, 1.0)).unwrap();
        assert!(bad.chosen.is_none());
        assert!(bad.candidates.iter().all(|c| !c.violations.is_empty()));
    }

    #[test]
    fn synthesize_deterministic() {
        let a = synthesize([0.0, 0.0, 100.0, 100.0], 300, 9);
        let b = synthesize([0.0, 0.0, 100.0, 100.0], 300, 9);
        assert_eq!(
            serde_json::to_string(&a).unwrap(),
            serde_json::to_string(&b).unwrap()
        );
    }
}
