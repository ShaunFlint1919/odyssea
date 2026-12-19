//! 1D/2D blend spaces: Delaunay triangulation (Bowyer–Watson), barycentric
//! sample weights, hole/coverage detection, sliver/degenerate triangles and
//! baked weight grids.

use crate::common::{AnimError, Report, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Axis {
    pub name: String,
    pub min: f64,
    pub max: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sample {
    pub clip: String,
    pub pos: Vec<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlendSpace {
    #[serde(default)]
    pub name: String,
    pub axes: Vec<Axis>,
    pub samples: Vec<Sample>,
    /// Triangles with a smaller minimum angle are reported as slivers.
    #[serde(default = "default_min_angle")]
    pub min_angle_deg: f64,
}

fn default_min_angle() -> f64 {
    8.0
}

pub type P2 = [f64; 2];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Tri(pub usize, pub usize, pub usize);

fn circumcircle(a: P2, b: P2, c: P2) -> Option<(P2, f64)> {
    let d = 2.0 * (a[0] * (b[1] - c[1]) + b[0] * (c[1] - a[1]) + c[0] * (a[1] - b[1]));
    if d.abs() < 1e-12 {
        return None;
    }
    let (a2, b2, c2) = (
        a[0] * a[0] + a[1] * a[1],
        b[0] * b[0] + b[1] * b[1],
        c[0] * c[0] + c[1] * c[1],
    );
    let ux = (a2 * (b[1] - c[1]) + b2 * (c[1] - a[1]) + c2 * (a[1] - b[1])) / d;
    let uy = (a2 * (c[0] - b[0]) + b2 * (a[0] - c[0]) + c2 * (b[0] - a[0])) / d;
    let r2 = (a[0] - ux).powi(2) + (a[1] - uy).powi(2);
    Some(([ux, uy], r2))
}

fn area2(a: P2, b: P2, c: P2) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// Bowyer–Watson Delaunay triangulation of `pts`.
pub fn delaunay(pts: &[P2]) -> Vec<Tri> {
    let n = pts.len();
    if n < 3 {
        return Vec::new();
    }
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in pts {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let span = (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1e-6) * 20.0;
    let mid = [(lo[0] + hi[0]) * 0.5, (lo[1] + hi[1]) * 0.5];
    let mut all = pts.to_vec();
    all.push([mid[0] - span, mid[1] - span]);
    all.push([mid[0] + span, mid[1] - span]);
    all.push([mid[0], mid[1] + span]);
    let mut tris = vec![Tri(n, n + 1, n + 2)];
    // Circumcircle of each triangle, kept in step with `tris` (same pushes
    // and swap_removes) so it is computed once per triangle, not per point.
    let circle = |t: Tri| circumcircle(all[t.0], all[t.1], all[t.2]);
    let mut circles = vec![circle(tris[0])];
    let mut bad: Vec<usize> = Vec::new();
    let mut edges: Vec<(usize, usize)> = Vec::new();
    for (i, &p) in pts.iter().enumerate() {
        bad.clear();
        edges.clear();
        for (ti, cc) in circles.iter().enumerate() {
            if let Some((c, r2)) = *cc {
                if (p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2) < r2 - 1e-12 {
                    bad.push(ti);
                }
            }
        }
        for &ti in &bad {
            let t = tris[ti];
            for e in [(t.0, t.1), (t.1, t.2), (t.2, t.0)] {
                let key = (e.0.min(e.1), e.0.max(e.1));
                if let Some(pos) = edges.iter().position(|&x| x == key) {
                    edges.swap_remove(pos);
                } else {
                    edges.push(key);
                }
            }
        }
        for &ti in bad.iter().rev() {
            tris.swap_remove(ti);
            circles.swap_remove(ti);
        }
        for &(a, b) in &edges {
            if area2(all[a], all[b], p).abs() > 1e-12 {
                tris.push(Tri(a, b, i));
                circles.push(circle(Tri(a, b, i)));
            }
        }
    }
    tris.retain(|t| t.0 < n && t.1 < n && t.2 < n);
    tris
}

/// Barycentric weights of `p` in triangle (a, b, c).
pub fn barycentric(p: P2, a: P2, b: P2, c: P2) -> Option<[f64; 3]> {
    let d = area2(a, b, c);
    if d.abs() < 1e-12 {
        return None;
    }
    let w0 = area2(p, b, c) / d;
    let w1 = area2(a, p, c) / d;
    Some([w0, w1, 1.0 - w0 - w1])
}

fn closest_on_segment(p: P2, a: P2, b: P2) -> P2 {
    let ab = [b[0] - a[0], b[1] - a[1]];
    let l2 = ab[0] * ab[0] + ab[1] * ab[1];
    let t = if l2 < 1e-18 {
        0.0
    } else {
        (((p[0] - a[0]) * ab[0] + (p[1] - a[1]) * ab[1]) / l2).clamp(0.0, 1.0)
    };
    [a[0] + ab[0] * t, a[1] + ab[1] * t]
}

#[derive(Debug, Clone, Serialize)]
pub struct Weights {
    pub at: Vec<f64>,
    pub covered: bool,
    pub weights: Vec<(String, f64)>,
}

/// Prepared blend space ready for sampling.
pub struct Prepared<'a> {
    pub space: &'a BlendSpace,
    pub tris: Vec<Tri>,
    pts: Vec<P2>,
    order: Vec<usize>,
    locator: Option<Locator>,
}

/// Uniform-grid bucketing of triangles for point location. A cell lists, in
/// ascending order, every triangle whose (generously expanded) bounding box
/// touches it; ill-conditioned triangles, whose barycentric test can accept
/// points farther away, are tried for every query. Scanning the merged
/// candidates in index order returns the same first containing triangle as
/// scanning all of them.
struct Locator {
    lo: P2,
    hi: P2,
    inv: P2,
    g: [usize; 2],
    /// Cell `c` holds `items[start[c]..start[c + 1]]`.
    start: Vec<u32>,
    items: Vec<u32>,
    global: Vec<u32>,
    /// Per triangle (all of them): bounding box `[x0, y0, x1, y1]`.
    boxes: Vec<[f64; 4]>,
    /// Distance slack for comparisons against `boxes`.
    slack: f64,
}

impl Locator {
    fn new(pts: &[P2], tris: &[Tri]) -> Option<Locator> {
        if tris.is_empty() || pts.iter().flatten().any(|v| !v.is_finite()) {
            return None;
        }
        let mag = pts.iter().flatten().fold(0.0f64, |m, v| m.max(v.abs()));
        let mut global = Vec::new();
        let mut boxes: Vec<(u32, P2, P2)> = Vec::with_capacity(tris.len());
        let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for (ti, t) in tris.iter().enumerate() {
            let (a, b, c) = (pts[t.0], pts[t.1], pts[t.2]);
            let d2 = |p: P2, q: P2| (p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2);
            let longest2 = d2(a, b).max(d2(b, c)).max(d2(c, a));
            if area2(a, b, c).abs() < 1e-6 * longest2 {
                global.push(ti as u32);
                continue;
            }
            let pad = 1e-4 * longest2.sqrt() + 1e-8 * (mag + 1.0);
            let bl = [0, 1].map(|k| a[k].min(b[k]).min(c[k]) - pad);
            let bh = [0, 1].map(|k| a[k].max(b[k]).max(c[k]) + pad);
            for k in 0..2 {
                lo[k] = lo[k].min(bl[k]);
                hi[k] = hi[k].max(bh[k]);
            }
            boxes.push((ti as u32, bl, bh));
        }
        let side = ((boxes.len() as f64).sqrt() as usize).clamp(1, 1024);
        let g = [side, side];
        let inv = [0, 1].map(|k| {
            let span = hi[k] - lo[k];
            if span > 0.0 {
                g[k] as f64 / span
            } else {
                0.0
            }
        });
        let tri_boxes = tris
            .iter()
            .map(|t| {
                let (a, b, c) = (pts[t.0], pts[t.1], pts[t.2]);
                [
                    a[0].min(b[0]).min(c[0]),
                    a[1].min(b[1]).min(c[1]),
                    a[0].max(b[0]).max(c[0]),
                    a[1].max(b[1]).max(c[1]),
                ]
            })
            .collect();
        let mut loc = Locator {
            lo,
            hi,
            inv,
            g,
            start: Vec::new(),
            items: Vec::new(),
            global,
            boxes: tri_boxes,
            slack: 1e-9 * (mag + 1.0),
        };
        let cells = g[0] * g[1];
        let mut count = vec![0u32; cells + 1];
        for &(_, bl, bh) in &boxes {
            let ([x0, y0], [x1, y1]) = (loc.cell(bl), loc.cell(bh));
            for y in y0..=y1 {
                for x in x0..=x1 {
                    count[y * g[0] + x + 1] += 1;
                }
            }
        }
        for c in 0..cells {
            count[c + 1] += count[c];
        }
        let mut fill = count.clone();
        loc.items = vec![0; count[cells] as usize];
        for &(ti, bl, bh) in &boxes {
            let ([x0, y0], [x1, y1]) = (loc.cell(bl), loc.cell(bh));
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let c = y * g[0] + x;
                    loc.items[fill[c] as usize] = ti;
                    fill[c] += 1;
                }
            }
        }
        loc.start = count;
        Some(loc)
    }

    /// Cell coordinates of `p`, clamped to the grid (monotone in `p`).
    fn cell(&self, p: P2) -> [usize; 2] {
        [0, 1].map(|k| {
            let f = ((p[k] - self.lo[k]) * self.inv[k]).floor();
            (f.max(0.0) as usize).min(self.g[k] - 1)
        })
    }

    /// Candidate triangles for `p` in ascending order (`None`: scan all).
    fn candidates(&self, p: P2, out: &mut Vec<u32>) -> bool {
        out.clear();
        if !(p[0].is_finite() && p[1].is_finite()) {
            return false;
        }
        let inside = (0..2).all(|k| p[k] >= self.lo[k] && p[k] <= self.hi[k]);
        let cell: &[u32] = if inside {
            let [x, y] = self.cell(p);
            let c = y * self.g[0] + x;
            &self.items[self.start[c] as usize..self.start[c + 1] as usize]
        } else {
            &[]
        };
        // Merge two ascending lists.
        let (mut i, mut j) = (0, 0);
        while i < cell.len() || j < self.global.len() {
            if j == self.global.len() || (i < cell.len() && cell[i] < self.global[j]) {
                out.push(cell[i]);
                i += 1;
            } else {
                out.push(self.global[j]);
                j += 1;
            }
        }
        true
    }
}

impl<'a> Prepared<'a> {
    pub fn new(space: &'a BlendSpace) -> Result<Self> {
        let dims = space.axes.len();
        if !(1..=2).contains(&dims) {
            return Err(AnimError::Invalid("blend space needs 1 or 2 axes".into()));
        }
        for s in &space.samples {
            if s.pos.len() != dims || s.pos.iter().any(|v| !v.is_finite()) {
                return Err(AnimError::Invalid(format!(
                    "sample '{}' needs {dims} finite coords",
                    s.clip
                )));
            }
        }
        let pts: Vec<P2> = space
            .samples
            .iter()
            .map(|s| [s.pos[0], s.pos.get(1).copied().unwrap_or(0.0)])
            .collect();
        let mut order: Vec<usize> = (0..pts.len()).collect();
        order.sort_by(|&a, &b| pts[a][0].total_cmp(&pts[b][0]));
        let tris = if dims == 2 {
            delaunay(&pts)
        } else {
            Vec::new()
        };
        let locator = Locator::new(&pts, &tris);
        Ok(Prepared {
            space,
            tris,
            pts,
            order,
            locator,
        })
    }

    fn named(&self, w: &[(usize, f64)]) -> Vec<(String, f64)> {
        let mut v: Vec<(String, f64)> = w
            .iter()
            .filter(|(_, x)| *x > 1e-9)
            .map(|&(i, x)| (self.space.samples[i].clip.clone(), x))
            .collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1));
        v
    }

    pub fn sample(&self, at: &[f64]) -> Weights {
        if self.space.axes.len() == 1 {
            return self.sample_1d(at[0]);
        }
        let p = [at[0], at.get(1).copied().unwrap_or(0.0)];
        let contains = |t: &Tri| {
            barycentric(p, self.pts[t.0], self.pts[t.1], self.pts[t.2])
                .filter(|w| w.iter().all(|&x| x >= -1e-9))
        };
        let mut cand = Vec::new();
        let found = match &self.locator {
            Some(loc) if loc.candidates(p, &mut cand) => cand.iter().find_map(|&ti| {
                let t = self.tris[ti as usize];
                contains(&t).map(|w| (t, w))
            }),
            _ => self.tris.iter().find_map(|t| contains(t).map(|w| (*t, w))),
        };
        if let Some((t, w)) = found {
            let w = w.map(|x| x.max(0.0));
            return Weights {
                at: at.to_vec(),
                covered: true,
                weights: self.named(&[(t.0, w[0]), (t.1, w[1]), (t.2, w[2])]),
            };
        }
        // Outside the hull: clamp to the closest point on any triangle edge
        // (the first edge, in triangle order, at the smallest distance).
        let mut best: Option<(f64, Tri, P2)> = None;
        let visit = |t: &Tri, best: &mut Option<(f64, Tri, P2)>| {
            for (a, b) in [(t.0, t.1), (t.1, t.2), (t.2, t.0)] {
                let q = closest_on_segment(p, self.pts[a], self.pts[b]);
                let d = (q[0] - p[0]).powi(2) + (q[1] - p[1]).powi(2);
                if best.map(|b| d < b.0).unwrap_or(true) {
                    *best = Some((d, *t, q));
                }
            }
        };
        match &self.locator {
            Some(loc) if p[0].is_finite() && p[1].is_finite() && !self.tris.is_empty() => {
                // Squared distance from p to each triangle's bounding box is
                // a lower bound for its edges. Seed an upper bound from the
                // nearest box, then scan in order, skipping triangles that
                // provably lie farther (with a margin far above rounding).
                let lb: Vec<f64> = loc
                    .boxes
                    .iter()
                    .map(|bx| {
                        let dx = (bx[0] - p[0]).max(p[0] - bx[2]).max(0.0);
                        let dy = (bx[1] - p[1]).max(p[1] - bx[3]).max(0.0);
                        dx * dx + dy * dy
                    })
                    .collect();
                let seed = (0..lb.len())
                    .min_by(|&i, &j| lb[i].total_cmp(&lb[j]))
                    .unwrap_or(0);
                let mut upper = None;
                visit(&self.tris[seed], &mut upper);
                let bound = upper.map(|u| u.0).unwrap_or(f64::INFINITY);
                let reach = bound.sqrt() + 2.0 * loc.slack;
                let limit = reach * reach;
                for (t, &l) in self.tris.iter().zip(&lb) {
                    if !(l > limit) {
                        visit(t, &mut best);
                    }
                }
            }
            _ => {
                for t in &self.tris {
                    visit(t, &mut best);
                }
            }
        }
        let weights = match best {
            Some((_, t, q)) => {
                let w = barycentric(q, self.pts[t.0], self.pts[t.1], self.pts[t.2])
                    .unwrap_or([1.0, 0.0, 0.0])
                    .map(|x| x.max(0.0));
                let s: f64 = w.iter().sum();
                self.named(&[(t.0, w[0] / s), (t.1, w[1] / s), (t.2, w[2] / s)])
            }
            None => Vec::new(),
        };
        Weights {
            at: at.to_vec(),
            covered: false,
            weights,
        }
    }

    fn sample_1d(&self, x: f64) -> Weights {
        let o = &self.order;
        if o.is_empty() {
            return Weights {
                at: vec![x],
                covered: false,
                weights: vec![],
            };
        }
        let (first, last) = (self.pts[o[0]][0], self.pts[o[o.len() - 1]][0]);
        let covered = x >= first - 1e-9 && x <= last + 1e-9;
        let xc = x.clamp(first, last);
        for w in o.windows(2) {
            let (a, b) = (self.pts[w[0]][0], self.pts[w[1]][0]);
            if xc >= a && xc <= b && b > a {
                let t = (xc - a) / (b - a);
                return Weights {
                    at: vec![x],
                    covered,
                    weights: self.named(&[(w[0], 1.0 - t), (w[1], t)]),
                };
            }
        }
        Weights {
            at: vec![x],
            covered,
            weights: self.named(&[(o[0], 1.0)]),
        }
    }

    /// Regular grid over the axes (res points per axis).
    pub fn grid(&self, res: usize) -> Vec<Weights> {
        let res = res.max(2);
        let ax = &self.space.axes;
        let coord = |a: &Axis, i: usize| a.min + (a.max - a.min) * i as f64 / (res - 1) as f64;
        let mut out = Vec::new();
        if ax.len() == 1 {
            for i in 0..res {
                out.push(self.sample(&[coord(&ax[0], i)]));
            }
        } else {
            for j in 0..res {
                for i in 0..res {
                    out.push(self.sample(&[coord(&ax[0], i), coord(&ax[1], j)]));
                }
            }
        }
        out
    }
}

pub fn min_angle_deg(a: P2, b: P2, c: P2) -> f64 {
    let ang = |p: P2, q: P2, r: P2| {
        let u = [q[0] - p[0], q[1] - p[1]];
        let v = [r[0] - p[0], r[1] - p[1]];
        let d = (u[0] * v[0] + u[1] * v[1]) / ((u[0].hypot(u[1]) * v[0].hypot(v[1])).max(1e-18));
        d.clamp(-1.0, 1.0).acos().to_degrees()
    };
    ang(a, b, c).min(ang(b, c, a)).min(ang(c, a, b))
}

pub fn lint(space: &BlendSpace, res: usize) -> Result<(Report, f64)> {
    lint_prepared(space, res).map(|(r, c, _)| (r, c))
}

/// [`lint`], also handing back the prepared space and its `res` weight
/// grid when they were built (so callers need not rebuild them).
#[allow(clippy::type_complexity)]
pub fn lint_prepared(
    space: &BlendSpace,
    res: usize,
) -> Result<(Report, f64, Option<(Prepared<'_>, Vec<Weights>)>)> {
    let mut r = Report::default();
    for (i, a) in space.axes.iter().enumerate() {
        if !(a.max > a.min) {
            r.error("bad-axis", format!("axis {i} '{}' has max <= min", a.name));
        }
    }
    for i in 0..space.samples.len() {
        for j in i + 1..space.samples.len() {
            let (a, b) = (&space.samples[i], &space.samples[j]);
            let d: f64 = a.pos.iter().zip(&b.pos).map(|(x, y)| (x - y).powi(2)).sum();
            if d.sqrt() < 1e-6 {
                r.error(
                    "duplicate-sample",
                    format!("'{}' and '{}' share a position", a.clip, b.clip),
                );
            }
        }
        let s = &space.samples[i];
        for (k, a) in space.axes.iter().enumerate() {
            if let Some(&v) = s.pos.get(k) {
                if v < a.min - 1e-9 || v > a.max + 1e-9 {
                    r.warn(
                        "sample-out-of-bounds",
                        format!("'{}' {}={v} outside [{}, {}]", s.clip, a.name, a.min, a.max),
                    );
                }
            }
        }
    }
    if r.has_code("duplicate-sample") || r.has_code("bad-axis") {
        return Ok((r, 0.0, None));
    }
    let prep = Prepared::new(space)?;
    if space.axes.len() == 2 {
        if prep.tris.is_empty() {
            r.error(
                "degenerate",
                "samples are collinear or fewer than 3: no triangles",
            );
        }
        for t in &prep.tris {
            let (a, b, c) = (prep.pts[t.0], prep.pts[t.1], prep.pts[t.2]);
            let m = min_angle_deg(a, b, c);
            if m < space.min_angle_deg {
                let names = [t.0, t.1, t.2]
                    .map(|i| space.samples[i].clip.as_str())
                    .join("/");
                r.warn("sliver-triangle", format!("{names} min angle {m:.1} deg"));
            }
        }
    } else if space.samples.len() < 2 {
        r.error("degenerate", "1D blend space needs at least 2 samples");
    }
    let grid = prep.grid(res);
    let covered = grid.iter().filter(|w| w.covered).count();
    let coverage = covered as f64 / grid.len().max(1) as f64;
    if covered < grid.len() {
        let first: Vec<String> = grid
            .iter()
            .filter(|w| !w.covered)
            .take(4)
            .map(|w| format!("{:?}", w.at))
            .collect();
        r.error(
            "hole",
            format!(
                "{} of {} grid points are outside the sample hull (e.g. {})",
                grid.len() - covered,
                grid.len(),
                first.join(", ")
            ),
        );
    }
    Ok((r, coverage, Some((prep, grid))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(with_center: bool) -> BlendSpace {
        let mut s = vec![
            Sample {
                clip: "a".into(),
                pos: vec![-1.0, -1.0],
            },
            Sample {
                clip: "b".into(),
                pos: vec![1.0, -1.0],
            },
            Sample {
                clip: "c".into(),
                pos: vec![1.0, 1.0],
            },
            Sample {
                clip: "d".into(),
                pos: vec![-1.0, 1.0],
            },
        ];
        if with_center {
            s.push(Sample {
                clip: "idle".into(),
                pos: vec![0.0, 0.0],
            });
        }
        BlendSpace {
            name: "t".into(),
            axes: vec![
                Axis {
                    name: "x".into(),
                    min: -1.0,
                    max: 1.0,
                },
                Axis {
                    name: "y".into(),
                    min: -1.0,
                    max: 1.0,
                },
            ],
            samples: s,
            min_angle_deg: 8.0,
        }
    }

    #[test]
    fn delaunay_square_with_center_has_four_triangles() {
        let bs = square(true);
        let p = Prepared::new(&bs).unwrap();
        assert_eq!(p.tris.len(), 4);
        let w = p.sample(&[0.0, 0.0]);
        assert!(w.covered);
        assert_eq!(w.weights[0].0, "idle");
        assert!((w.weights[0].1 - 1.0).abs() < 1e-9);
        let (r, cov) = lint(&bs, 9).unwrap();
        assert_eq!(r.errors(), 0, "{}", r.render());
        assert!((cov - 1.0).abs() < 1e-12);
    }

    #[test]
    fn weights_sum_to_one_and_holes_detected() {
        let mut bs = square(false);
        bs.samples.remove(3); // triangle only: half the square is a hole
        let p = Prepared::new(&bs).unwrap();
        for w in p.grid(7) {
            let s: f64 = w.weights.iter().map(|x| x.1).sum();
            assert!((s - 1.0).abs() < 1e-9);
        }
        let (r, cov) = lint(&bs, 7).unwrap();
        assert!(r.has_code("hole") && cov < 1.0);
    }

    /// The original linear-scan sampler, kept as the reference.
    fn sample_reference(p: &Prepared, at: &[f64]) -> Weights {
        let q = [at[0], at[1]];
        for t in &p.tris {
            if let Some(w) = barycentric(q, p.pts[t.0], p.pts[t.1], p.pts[t.2]) {
                if w.iter().all(|&x| x >= -1e-9) {
                    let w = w.map(|x| x.max(0.0));
                    return Weights {
                        at: at.to_vec(),
                        covered: true,
                        weights: p.named(&[(t.0, w[0]), (t.1, w[1]), (t.2, w[2])]),
                    };
                }
            }
        }
        let mut best: Option<(f64, Tri, P2)> = None;
        for t in &p.tris {
            for (a, b) in [(t.0, t.1), (t.1, t.2), (t.2, t.0)] {
                let c = closest_on_segment(q, p.pts[a], p.pts[b]);
                let d = (c[0] - q[0]).powi(2) + (c[1] - q[1]).powi(2);
                if best.map(|b| d < b.0).unwrap_or(true) {
                    best = Some((d, *t, c));
                }
            }
        }
        let weights = match best {
            Some((_, t, c)) => {
                let w = barycentric(c, p.pts[t.0], p.pts[t.1], p.pts[t.2])
                    .unwrap_or([1.0, 0.0, 0.0])
                    .map(|x| x.max(0.0));
                let s: f64 = w.iter().sum();
                p.named(&[(t.0, w[0] / s), (t.1, w[1] / s), (t.2, w[2] / s)])
            }
            None => Vec::new(),
        };
        Weights {
            at: at.to_vec(),
            covered: false,
            weights,
        }
    }

    #[test]
    fn located_sampling_matches_linear_scan() {
        let mut rng = crate::common::Rng::new(23);
        let axis = |n: &str| Axis {
            name: n.into(),
            min: -2.0,
            max: 2.0,
        };
        for case in 0..4 {
            let mut samples: Vec<Sample> = (0..150)
                .map(|i| Sample {
                    clip: format!("s{i}"),
                    pos: if case == 3 {
                        // Lattice points: many shared edges, exact ties.
                        vec![(i % 12) as f64 * 0.25 - 1.5, (i / 12) as f64 * 0.25 - 1.5]
                    } else {
                        vec![
                            rng.range(-1.0, 1.0),
                            rng.range(-1.0, 1.0) * (case + 1) as f64,
                        ]
                    },
                })
                .collect();
            if case == 1 {
                // Near-collinear points produce sliver triangles.
                for k in 0..20 {
                    samples.push(Sample {
                        clip: format!("line{k}"),
                        pos: vec![k as f64 * 0.1 - 1.0, 1.5 + k as f64 * 1e-7],
                    });
                }
            }
            let bs = BlendSpace {
                name: "t".into(),
                axes: vec![axis("x"), axis("y")],
                samples,
                min_angle_deg: 8.0,
            };
            let p = Prepared::new(&bs).unwrap();
            assert!(p.locator.is_some());
            let mut queries: Vec<[f64; 2]> = (0..3000)
                .map(|_| [rng.range(-3.0, 3.0), rng.range(-3.0, 3.0)])
                .collect();
            queries.extend(bs.samples.iter().map(|s| [s.pos[0], s.pos[1]]));
            queries.push([f64::NAN, 0.0]);
            for q in queries {
                let (a, b) = (p.sample(&q), sample_reference(&p, &q));
                assert_eq!(a.covered, b.covered, "{q:?}");
                let bits = |w: &Weights| {
                    w.weights
                        .iter()
                        .map(|(n, x)| (n.clone(), x.to_bits()))
                        .collect::<Vec<_>>()
                };
                assert_eq!(bits(&a), bits(&b), "{q:?}");
            }
        }
    }

    #[test]
    fn one_dimensional_interpolates() {
        let bs = BlendSpace {
            name: "speed".into(),
            axes: vec![Axis {
                name: "speed".into(),
                min: 0.0,
                max: 4.0,
            }],
            samples: vec![
                Sample {
                    clip: "run".into(),
                    pos: vec![4.0],
                },
                Sample {
                    clip: "idle".into(),
                    pos: vec![0.0],
                },
                Sample {
                    clip: "walk".into(),
                    pos: vec![1.5],
                },
            ],
            min_angle_deg: 8.0,
        };
        let p = Prepared::new(&bs).unwrap();
        let w = p.sample(&[2.75]);
        assert_eq!(w.weights.len(), 2);
        assert!((w.weights[0].1 - 0.5).abs() < 1e-9);
    }
}
