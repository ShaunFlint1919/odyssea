//! Playtest position logs → coverage heatmap, unvisited regions, death clusters.
//!
//! Input CSV: `session,t,x,y,event` where event is `pos` or `death`.

use crate::common::{csv_cols, QaError, Result, Rng};
use serde::Serialize;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    pub session: String,
    pub t: f64,
    pub x: f64,
    pub y: f64,
    pub death: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Bounds {
    pub min_x: f64,
    pub min_y: f64,
    pub max_x: f64,
    pub max_y: f64,
}

impl Bounds {
    pub fn parse(s: &str) -> Result<Bounds> {
        let v: Vec<f64> = s
            .split(',')
            .map(|p| {
                p.trim()
                    .parse::<f64>()
                    .map_err(|e| QaError::Parse(format!("bounds '{p}': {e}")))
            })
            .collect::<Result<_>>()?;
        if v.len() != 4 || v[2] <= v[0] || v[3] <= v[1] {
            return Err(QaError::Invalid(
                "bounds must be minx,miny,maxx,maxy with max > min".into(),
            ));
        }
        Ok(Bounds {
            min_x: v[0],
            min_y: v[1],
            max_x: v[2],
            max_y: v[3],
        })
    }
}

pub fn parse_csv(text: &str) -> Result<Vec<Point>> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || (i == 0 && line.starts_with("session")) {
            continue;
        }
        let Some(c) = csv_cols::<5>(line) else {
            return Err(QaError::Parse(format!(
                "line {}: expected 5 columns",
                i + 1
            )));
        };
        let f = |s: &str| {
            s.parse::<f64>()
                .map_err(|e| QaError::Parse(format!("line {}: {e}", i + 1)))
        };
        let death = match c[4] {
            "pos" => false,
            "death" => true,
            other => {
                return Err(QaError::Parse(format!(
                    "line {}: unknown event '{other}'",
                    i + 1
                )))
            }
        };
        out.push(Point {
            session: c[0].to_string(),
            t: f(c[1])?,
            x: f(c[2])?,
            y: f(c[3])?,
            death,
        });
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize)]
pub struct Region {
    pub cells: usize,
    /// Bounding box in world units: [minx, miny, maxx, maxy].
    pub bbox: [f64; 4],
}

#[derive(Debug, Clone, Serialize)]
pub struct DeathCluster {
    pub size: usize,
    pub center: [f64; 2],
    pub radius: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct HeatmapReport {
    pub grid_w: usize,
    pub grid_h: usize,
    pub positions: usize,
    pub deaths: usize,
    pub coverage_pct: f64,
    pub unvisited_regions: Vec<Region>,
    pub death_clusters: Vec<DeathCluster>,
    pub noise_deaths: usize,
    #[serde(skip)]
    pub counts: Vec<u32>,
}

/// DBSCAN over 2-D points using a uniform grid of cell size `eps` for
/// neighbor queries. Returns a cluster id per point (`None` = noise).
pub fn dbscan(pts: &[(f64, f64)], eps: f64, min_pts: usize) -> Vec<Option<usize>> {
    let key = |p: &(f64, f64)| ((p.0 / eps).floor() as i64, (p.1 / eps).floor() as i64);
    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, p) in pts.iter().enumerate() {
        grid.entry(key(p)).or_default().push(i);
    }
    let neighbors = |i: usize| -> Vec<usize> {
        let (gx, gy) = key(&pts[i]);
        let mut v = Vec::new();
        for dx in -1..=1 {
            for dy in -1..=1 {
                if let Some(cell) = grid.get(&(gx + dx, gy + dy)) {
                    for &j in cell {
                        let (ax, ay) = pts[i];
                        let (bx, by) = pts[j];
                        if (ax - bx).powi(2) + (ay - by).powi(2) <= eps * eps {
                            v.push(j);
                        }
                    }
                }
            }
        }
        v
    };
    let mut label: Vec<Option<usize>> = vec![None; pts.len()];
    let mut visited = vec![false; pts.len()];
    let mut next = 0;
    for i in 0..pts.len() {
        if visited[i] {
            continue;
        }
        visited[i] = true;
        let n = neighbors(i);
        if n.len() < min_pts {
            continue;
        }
        let cid = next;
        next += 1;
        label[i] = Some(cid);
        let mut queue = n;
        while let Some(j) = queue.pop() {
            if label[j].is_none() {
                label[j] = Some(cid);
            }
            if !visited[j] {
                visited[j] = true;
                let nj = neighbors(j);
                if nj.len() >= min_pts {
                    queue.extend(nj);
                }
            }
        }
    }
    label
}

pub fn analyze(
    points: &[Point],
    b: Bounds,
    cell: f64,
    eps: f64,
    min_pts: usize,
    min_region: usize,
) -> HeatmapReport {
    let gw = ((b.max_x - b.min_x) / cell).ceil().max(1.0) as usize;
    let gh = ((b.max_y - b.min_y) / cell).ceil().max(1.0) as usize;
    let mut counts = vec![0u32; gw * gh];
    let mut deaths = Vec::new();
    let mut positions = 0;
    for p in points {
        if p.x < b.min_x || p.x > b.max_x || p.y < b.min_y || p.y > b.max_y {
            continue;
        }
        let cx = (((p.x - b.min_x) / cell) as usize).min(gw - 1);
        let cy = (((p.y - b.min_y) / cell) as usize).min(gh - 1);
        if p.death {
            deaths.push((p.x, p.y));
        } else {
            positions += 1;
            counts[cy * gw + cx] += 1;
        }
    }
    let visited = counts.iter().filter(|&&c| c > 0).count();
    let coverage_pct = visited as f64 / counts.len() as f64 * 100.0;

    // connected components of unvisited cells (4-neighborhood)
    let mut seen = vec![false; counts.len()];
    let mut regions = Vec::new();
    for start in 0..counts.len() {
        if counts[start] > 0 || seen[start] {
            continue;
        }
        let mut stack = vec![start];
        seen[start] = true;
        let (mut n, mut x0, mut y0, mut x1, mut y1) = (0, usize::MAX, usize::MAX, 0, 0);
        while let Some(i) = stack.pop() {
            n += 1;
            let (x, y) = (i % gw, i / gw);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
            let mut push = |nx: usize, ny: usize| {
                let j = ny * gw + nx;
                if counts[j] == 0 && !seen[j] {
                    seen[j] = true;
                    stack.push(j);
                }
            };
            if x > 0 {
                push(x - 1, y)
            }
            if x + 1 < gw {
                push(x + 1, y)
            }
            if y > 0 {
                push(x, y - 1)
            }
            if y + 1 < gh {
                push(x, y + 1)
            }
        }
        if n >= min_region {
            regions.push(Region {
                cells: n,
                bbox: [
                    b.min_x + x0 as f64 * cell,
                    b.min_y + y0 as f64 * cell,
                    (b.min_x + (x1 + 1) as f64 * cell).min(b.max_x),
                    (b.min_y + (y1 + 1) as f64 * cell).min(b.max_y),
                ],
            });
        }
    }
    regions.sort_by_key(|r| std::cmp::Reverse(r.cells));

    let labels = dbscan(&deaths, eps, min_pts);
    let mut groups: HashMap<usize, Vec<(f64, f64)>> = HashMap::new();
    let mut noise = 0;
    for (p, l) in deaths.iter().zip(&labels) {
        match l {
            Some(c) => groups.entry(*c).or_default().push(*p),
            None => noise += 1,
        }
    }
    let mut clusters: Vec<DeathCluster> = groups
        .values()
        .map(|g| {
            let cx = g.iter().map(|p| p.0).sum::<f64>() / g.len() as f64;
            let cy = g.iter().map(|p| p.1).sum::<f64>() / g.len() as f64;
            let r = g
                .iter()
                .map(|p| ((p.0 - cx).powi(2) + (p.1 - cy).powi(2)).sqrt())
                .fold(0.0, f64::max);
            DeathCluster {
                size: g.len(),
                center: [cx, cy],
                radius: r,
            }
        })
        .collect();
    clusters.sort_by(|a, b| {
        b.size
            .cmp(&a.size)
            .then(a.center[0].total_cmp(&b.center[0]))
    });
    HeatmapReport {
        grid_w: gw,
        grid_h: gh,
        positions,
        deaths: deaths.len(),
        coverage_pct,
        unvisited_regions: regions,
        death_clusters: clusters,
        noise_deaths: noise,
        counts,
    }
}

fn ramp(t: f64) -> [u8; 3] {
    // black -> blue -> red -> yellow -> white
    let stops = [
        [0.0, 0.0, 0.0],
        [0.1, 0.2, 0.9],
        [0.9, 0.1, 0.1],
        [1.0, 0.9, 0.1],
        [1.0, 1.0, 1.0],
    ];
    let t = t.clamp(0.0, 1.0) * (stops.len() - 1) as f64;
    let i = (t.floor() as usize).min(stops.len() - 2);
    let f = t - i as f64;
    let mut c = [0u8; 3];
    for k in 0..3 {
        c[k] = ((stops[i][k] + (stops[i + 1][k] - stops[i][k]) * f) * 255.0) as u8;
    }
    c
}

/// Render the heatmap (log-scaled) with `scale` pixels per cell; unvisited
/// cells are dark gray, death-cluster centers are marked with green squares.
pub fn render(rep: &HeatmapReport, b: Bounds, cell: f64, scale: u32) -> image::RgbImage {
    let (gw, gh) = (rep.grid_w as u32, rep.grid_h as u32);
    let mut img = image::RgbImage::new(gw * scale, gh * scale);
    let max = rep.counts.iter().copied().max().unwrap_or(1).max(1) as f64;
    for gy in 0..gh {
        for gx in 0..gw {
            let c = rep.counts[(gy * gw + gx) as usize];
            let col = if c == 0 {
                [40, 40, 40]
            } else {
                ramp(0.15 + 0.85 * (c as f64).ln_1p() / max.ln_1p())
            };
            for py in 0..scale {
                for px in 0..scale {
                    // flip y so +y is up
                    img.put_pixel(gx * scale + px, (gh - 1 - gy) * scale + py, image::Rgb(col));
                }
            }
        }
    }
    for dc in &rep.death_clusters {
        let px = ((dc.center[0] - b.min_x) / cell * scale as f64) as i64;
        let py = (gh * scale) as i64 - 1 - ((dc.center[1] - b.min_y) / cell * scale as f64) as i64;
        let r = (scale as i64).max(3);
        for dy in -r..=r {
            for dx in -r..=r {
                let edge = dx.abs() == r || dy.abs() == r;
                let (x, y) = (px + dx, py + dy);
                if edge && x >= 0 && y >= 0 && x < img.width() as i64 && y < img.height() as i64 {
                    img.put_pixel(x as u32, y as u32, image::Rgb([0, 255, 80]));
                }
            }
        }
    }
    img
}

/// Synthesize playtest logs: `sessions` random walks constrained to the
/// region x < `explore_frac` * width, with deaths concentrated at a trap.
pub fn synth(
    seed: u64,
    b: Bounds,
    sessions: usize,
    steps: usize,
    explore_frac: f64,
    trap_deaths: usize,
) -> String {
    let mut rng = Rng::new(seed);
    let mut s = String::from("session,t,x,y,event\n");
    let w = b.max_x - b.min_x;
    let h = b.max_y - b.min_y;
    let lim_x = b.min_x + w * explore_frac;
    for si in 0..sessions {
        let mut x = b.min_x + (lim_x - b.min_x) * rng.next_f64();
        let mut y = b.min_y + h * rng.next_f64();
        for t in 0..steps {
            x = (x + rng.gauss() * w * 0.02).clamp(b.min_x, lim_x);
            y = (y + rng.gauss() * h * 0.02).clamp(b.min_y, b.max_y);
            s.push_str(&format!("s{si},{t},{x:.2},{y:.2},pos\n"));
            if rng.chance(0.002) {
                s.push_str(&format!("s{si},{t},{x:.2},{y:.2},death\n"));
            }
        }
    }
    let (tx, ty) = (b.min_x + w * explore_frac * 0.5, b.min_y + h * 0.5);
    for i in 0..trap_deaths {
        let x = tx + rng.gauss() * w * 0.01;
        let y = ty + rng.gauss() * h * 0.01;
        s.push_str(&format!("trap{i},0,{x:.2},{y:.2},death\n"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dbscan_separates_two_blobs() {
        let mut pts = Vec::new();
        for i in 0..10 {
            pts.push((i as f64 * 0.1, 0.0));
            pts.push((100.0 + i as f64 * 0.1, 50.0));
        }
        pts.push((500.0, 500.0));
        let l = dbscan(&pts, 1.0, 3);
        assert_eq!(l[0], l[2]);
        assert_ne!(l[0], l[1]);
        assert_eq!(l[20], None);
    }

    #[test]
    fn coverage_and_unvisited_region() {
        let b = Bounds::parse("0,0,100,100").unwrap();
        let pts = parse_csv(&synth(3, b, 20, 400, 0.5, 15)).unwrap();
        let r = analyze(&pts, b, 10.0, 3.0, 5, 4);
        assert!(
            r.coverage_pct > 30.0 && r.coverage_pct < 65.0,
            "{}",
            r.coverage_pct
        );
        assert!(!r.unvisited_regions.is_empty());
        assert!(r.unvisited_regions[0].bbox[0] >= 40.0);
        assert!(r.death_clusters[0].size >= 10);
        let img = render(&r, b, 10.0, 4);
        assert_eq!(img.width(), 40);
    }

    #[test]
    fn bad_bounds_rejected() {
        assert!(Bounds::parse("0,0,0,10").is_err());
        assert!(Bounds::parse("a,b").is_err());
    }
}
