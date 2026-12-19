//! Poisson-disk prop/foliage scatter (Bridson) with density masks, slope/height limits,
//! per-layer minimum distance and cross-layer clearance.

use crate::common::{Grid, Rng, WorldError};
use crate::terrain::slope_deg;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct ScatterConfig {
    pub width: f64,
    pub height: f64,
    #[serde(rename = "layer")]
    pub layers: Vec<LayerDef>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LayerDef {
    pub name: String,
    /// Minimum distance between instances of this layer.
    pub min_distance: f64,
    /// Footprint radius used against other layers' instances.
    #[serde(default)]
    pub clearance: f64,
    /// Global keep probability multiplier.
    #[serde(default = "one")]
    pub density: f64,
    /// Optional grayscale density mask PNG (relative to the config file).
    pub mask: Option<String>,
    /// Max terrain slope in degrees (needs a heightmap).
    pub max_slope: Option<f64>,
    /// Normalised height window (needs a heightmap).
    pub min_height: Option<f64>,
    pub max_height: Option<f64>,
    /// Validation: fail if fewer instances are placed.
    #[serde(default)]
    pub min_count: usize,
    /// Random uniform scale range.
    #[serde(default = "unit_range")]
    pub scale: [f64; 2],
}

fn one() -> f64 {
    1.0
}
fn unit_range() -> [f64; 2] {
    [1.0, 1.0]
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Instance {
    pub layer: String,
    pub x: f64,
    pub y: f64,
    pub rotation_deg: f64,
    pub scale: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LayerReport {
    pub name: String,
    pub candidates: usize,
    pub placed: usize,
    pub rejected_mask: usize,
    pub rejected_slope: usize,
    pub rejected_height: usize,
    pub rejected_clearance: usize,
    pub min_count: usize,
    pub ok: bool,
}

/// Bridson's Poisson-disk sampling over [0,w)x[0,h).
pub fn poisson_disk(w: f64, h: f64, r: f64, rng: &mut Rng, k: usize) -> Vec<(f64, f64)> {
    let cell = r / std::f64::consts::SQRT_2;
    let (gw, gh) = (
        (w / cell).ceil() as usize + 1,
        (h / cell).ceil() as usize + 1,
    );
    // Each background cell holds at most one sample; store its coordinates inline (NaN when
    // empty: every comparison with NaN is false, i.e. "no conflict", exactly like a skip).
    let mut grid = vec![[f64::NAN; 2]; gw * gh];
    let mut pts: Vec<(f64, f64)> = Vec::new();
    let mut active: Vec<usize> = Vec::new();
    let first = (rng.range_f64(0.0, w), rng.range_f64(0.0, h));
    grid[(first.1 / cell) as usize * gw + (first.0 / cell) as usize] = [first.0, first.1];
    pts.push(first);
    active.push(0);
    let r2 = r * r;
    while !active.is_empty() {
        let ai = rng.below(active.len());
        let (px, py) = pts[active[ai]];
        let mut found = false;
        for _ in 0..k {
            let ang = rng.range_f64(0.0, std::f64::consts::TAU);
            let rad = rng.range_f64(r, 2.0 * r);
            let (cx, cy) = (px + ang.cos() * rad, py + ang.sin() * rad);
            if cx < 0.0 || cy < 0.0 || cx >= w || cy >= h {
                continue;
            }
            let (gx, gy) = ((cx / cell) as usize, (cy / cell) as usize);
            let (x_lo, x_hi) = (gx.saturating_sub(2), (gx + 3).min(gw));
            let ok = (gy.saturating_sub(2)..(gy + 3).min(gh)).all(|ny| {
                grid[ny * gw + x_lo..ny * gw + x_hi]
                    .iter()
                    .all(|q| (q[0] - cx).powi(2) + (q[1] - cy).powi(2) >= r2 || q[0].is_nan())
            });
            if ok {
                grid[gy * gw + gx] = [cx, cy];
                active.push(pts.len());
                pts.push((cx, cy));
                found = true;
                break;
            }
        }
        if !found {
            active.swap_remove(ai);
        }
    }
    pts
}

/// Bucketed spatial index of placed footprints for cross-layer clearance tests.
struct Occupancy {
    cell: f64,
    gw: usize,
    gh: usize,
    buckets: Vec<Vec<(f64, f64, f64)>>,
    max_r: f64,
}

impl Occupancy {
    fn new(w: f64, h: f64, cell: f64) -> Self {
        let (gw, gh) = (
            (w / cell).ceil() as usize + 1,
            (h / cell).ceil() as usize + 1,
        );
        Occupancy {
            cell,
            gw,
            gh,
            buckets: vec![Vec::new(); gw * gh],
            max_r: 0.0,
        }
    }
    fn blocked(&self, x: f64, y: f64, r: f64) -> bool {
        let reach = ((r + self.max_r) / self.cell).ceil() as usize;
        let (gx, gy) = ((x / self.cell) as usize, (y / self.cell) as usize);
        let (x_lo, x_hi) = (gx.saturating_sub(reach), (gx + reach + 1).min(self.gw));
        for ny in gy.saturating_sub(reach)..(gy + reach + 1).min(self.gh) {
            for bucket in &self.buckets[ny * self.gw + x_lo..ny * self.gw + x_hi.max(x_lo)] {
                for &(qx, qy, qr) in bucket {
                    let d = r + qr;
                    if (qx - x).powi(2) + (qy - y).powi(2) < d * d {
                        return true;
                    }
                }
            }
        }
        false
    }
    fn insert(&mut self, x: f64, y: f64, r: f64) {
        let (gx, gy) = ((x / self.cell) as usize, (y / self.cell) as usize);
        self.buckets[gy.min(self.gh - 1) * self.gw + gx.min(self.gw - 1)].push((x, y, r));
        self.max_r = self.max_r.max(r);
    }
}

/// Sample a grid (image) at world coordinates using nearest pixel.
fn sample(g: &Grid<f64>, x: f64, y: f64, w: f64, h: f64) -> (usize, usize, f64) {
    let px = ((x / w) * g.w as f64).clamp(0.0, (g.w - 1) as f64) as usize;
    let py = ((y / h) * g.h as f64).clamp(0.0, (g.h - 1) as f64) as usize;
    (px, py, *g.get(px, py))
}

pub struct ScatterInputs<'a> {
    pub heightmap: Option<&'a Grid<f64>>,
    /// Vertical world units per normalised height unit, per heightmap pixel spacing.
    pub vertical_scale: f64,
    /// One optional mask per layer (same order as config layers).
    pub masks: Vec<Option<Grid<f64>>>,
}

pub fn scatter(
    cfg: &ScatterConfig,
    inputs: &ScatterInputs,
    seed: u64,
) -> Result<(Vec<Instance>, Vec<LayerReport>), WorldError> {
    if cfg.width <= 0.0 || cfg.height <= 0.0 {
        return Err(WorldError::Invalid("width/height must be positive".into()));
    }
    let min_r = cfg
        .layers
        .iter()
        .map(|l| l.min_distance)
        .fold(f64::MAX, f64::min);
    if cfg.layers.is_empty() || min_r.is_nan() || min_r <= 0.0 {
        return Err(WorldError::Invalid(
            "need layers with min_distance > 0".into(),
        ));
    }
    let mut occ = Occupancy::new(cfg.width, cfg.height, min_r.max(1.0));
    let mut out = Vec::new();
    let mut reports = Vec::new();
    for (li, layer) in cfg.layers.iter().enumerate() {
        let mut rng = Rng::new(seed ^ (li as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let pts = poisson_disk(cfg.width, cfg.height, layer.min_distance, &mut rng, 30);
        let mut rep = LayerReport {
            name: layer.name.clone(),
            candidates: pts.len(),
            placed: 0,
            rejected_mask: 0,
            rejected_slope: 0,
            rejected_height: 0,
            rejected_clearance: 0,
            min_count: layer.min_count,
            ok: true,
        };
        let mask = inputs.masks.get(li).and_then(|m| m.as_ref());
        for (x, y) in pts {
            let keep_roll = rng.f64();
            let rot = rng.range_f64(0.0, 360.0);
            let sc = rng.range_f64(layer.scale[0], layer.scale[1].max(layer.scale[0]));
            let m = mask.map_or(1.0, |g| sample(g, x, y, cfg.width, cfg.height).2);
            if keep_roll >= layer.density * m {
                rep.rejected_mask += 1;
                continue;
            }
            if let Some(hm) = inputs.heightmap {
                let (px, py, hv) = sample(hm, x, y, cfg.width, cfg.height);
                if layer.min_height.is_some_and(|lo| hv < lo)
                    || layer.max_height.is_some_and(|hi| hv > hi)
                {
                    rep.rejected_height += 1;
                    continue;
                }
                if let Some(ms) = layer.max_slope {
                    if slope_deg(hm, px, py, inputs.vertical_scale) > ms {
                        rep.rejected_slope += 1;
                        continue;
                    }
                }
            }
            if occ.blocked(x, y, layer.clearance) {
                rep.rejected_clearance += 1;
                continue;
            }
            occ.insert(x, y, layer.clearance);
            rep.placed += 1;
            out.push(Instance {
                layer: layer.name.clone(),
                x: (x * 1000.0).round() / 1000.0,
                y: (y * 1000.0).round() / 1000.0,
                rotation_deg: (rot * 10.0).round() / 10.0,
                scale: (sc * 1000.0).round() / 1000.0,
            });
        }
        rep.ok = rep.placed >= layer.min_count;
        reports.push(rep);
    }
    Ok((out, reports))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poisson_respects_min_distance() {
        let mut rng = Rng::new(4);
        let pts = poisson_disk(50.0, 40.0, 3.0, &mut rng, 30);
        assert!(pts.len() > 50);
        for (i, a) in pts.iter().enumerate() {
            for b in &pts[i + 1..] {
                assert!(((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt() >= 3.0 - 1e-9);
            }
        }
    }

    fn cfg() -> ScatterConfig {
        toml::from_str(
            r#"
width = 60.0
height = 60.0
[[layer]]
name = "rocks"
min_distance = 8.0
clearance = 2.0
[[layer]]
name = "grass"
min_distance = 2.0
clearance = 0.5
min_count = 10
"#,
        )
        .unwrap()
    }

    #[test]
    fn deterministic_and_clearance() {
        let inputs = ScatterInputs {
            heightmap: None,
            vertical_scale: 1.0,
            masks: vec![],
        };
        let (a, rep) = scatter(&cfg(), &inputs, 7).unwrap();
        let (b, _) = scatter(&cfg(), &inputs, 7).unwrap();
        assert_eq!(a, b);
        assert!(rep.iter().all(|r| r.ok));
        let rocks: Vec<_> = a.iter().filter(|i| i.layer == "rocks").collect();
        for g in a.iter().filter(|i| i.layer == "grass") {
            for r in &rocks {
                let d = ((g.x - r.x).powi(2) + (g.y - r.y).powi(2)).sqrt();
                assert!(d >= 2.5 - 0.01);
            }
        }
    }

    #[test]
    fn zero_mask_rejects_everything() {
        let inputs = ScatterInputs {
            heightmap: None,
            vertical_scale: 1.0,
            masks: vec![None, Some(Grid::new(4, 4, 0.0))],
        };
        let (_, rep) = scatter(&cfg(), &inputs, 1).unwrap();
        assert_eq!(rep[1].placed, 0);
        assert!(!rep[1].ok);
    }
}
