//! `gfx-uv-check`: validates mesh UVs (typically lightmap UVs): missing UVs,
//! out-of-range coordinates, degenerate / flipped UV triangles, texel
//! overlaps via texel-centre rasterisation, and texel
//! density variance across the mesh.

use crate::common::{cross, length, sub, Mesh};
use serde::Serialize;

#[derive(Debug, Clone)]
pub struct UvOptions {
    pub resolution: u32,
    pub range_tolerance: f64,
    pub max_overlap_texels: usize,
    pub max_density_cv: f64,
    pub require_unit_range: bool,
}

#[derive(Debug, Serialize, Default)]
pub struct Density {
    pub mean_texels_per_unit: f64,
    pub min: f64,
    pub max: f64,
    /// Area-weighted coefficient of variation (std-dev / mean).
    pub cv: f64,
}

#[derive(Debug, Serialize, Default)]
pub struct UvReport {
    pub triangles: usize,
    pub missing_uv: usize,
    pub out_of_range: usize,
    pub degenerate: usize,
    /// Triangles whose UV winding disagrees with the majority (mirrored).
    pub flipped: usize,
    pub overlap_texels: usize,
    pub covered_texels: usize,
    pub utilisation: f64,
    pub overlapping_pairs: Vec<(usize, usize)>,
    pub density: Density,
    pub problems: Vec<String>,
    pub ok: bool,
}

fn edge(a: [f64; 2], b: [f64; 2], p: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}

/// Sub-texel precision of the fixed-point rasteriser (bits).
const SUB: i64 = 8;

/// Integer edge function (exact for snapped coordinates).
fn edge_i(a: [i64; 2], b: [i64; 2], p: [i64; 2]) -> i64 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}

/// Antisymmetric tie-break ("top-left" rule): of the two opposite
/// orientations of a shared edge exactly one owns samples lying on it.
fn owns_edge(a: [i64; 2], b: [i64; 2]) -> bool {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    dy > 0 || (dy == 0 && dx < 0)
}

/// Rasterise UV triangles at texel centres with snapped fixed-point
/// coordinates and a top-left fill rule, so triangles sharing an edge never
/// both claim a texel. `owner` holds the first triangle covering each texel
/// (u32::MAX = empty); `count` the coverage.
fn rasterise(
    uv: &[[[f64; 2]; 3]],
    res: u32,
    owner: &mut [u32],
    count: &mut [u16],
    pairs: &mut Vec<(usize, usize)>,
) {
    let one = 1i64 << SUB;
    let snap = |v: f64| (v * res as f64 * one as f64).round() as i64;
    for (ti, t) in uv.iter().enumerate() {
        let mut v = t.map(|p| [snap(p[0]), snap(p[1])]);
        let area = edge_i(v[0], v[1], v[2]);
        if area == 0 {
            continue;
        }
        // Orient counter-clockwise so the inside test is sign-independent.
        if area < 0 {
            v.swap(1, 2);
        }
        let minx = v.iter().map(|p| p[0]).min().unwrap_or(0);
        let maxx = v.iter().map(|p| p[0]).max().unwrap_or(0);
        let miny = v.iter().map(|p| p[1]).min().unwrap_or(0);
        let maxy = v.iter().map(|p| p[1]).max().unwrap_or(0);
        // Texel x covers centre (x * one + one/2).
        let first = |m: i64| ((m - one / 2).div_euclid(one) + 1).max(0) as u32;
        let last = |m: i64| (m - one / 2).div_euclid(one).min(res as i64 - 1);
        let (x0, x1, y0, y1) = (first(minx - 1), last(maxx), first(miny - 1), last(maxy));
        if x1 < 0 || y1 < 0 {
            continue;
        }
        let tie = [
            owns_edge(v[0], v[1]),
            owns_edge(v[1], v[2]),
            owns_edge(v[2], v[0]),
        ];
        for y in y0..=y1 as u32 {
            for x in x0..=x1 as u32 {
                let p = [x as i64 * one + one / 2, y as i64 * one + one / 2];
                let w = [
                    edge_i(v[0], v[1], p),
                    edge_i(v[1], v[2], p),
                    edge_i(v[2], v[0], p),
                ];
                let inside = (0..3).all(|k| w[k] > 0 || (w[k] == 0 && tie[k]));
                if inside {
                    let i = (y * res + x) as usize;
                    count[i] = count[i].saturating_add(1);
                    if owner[i] == u32::MAX {
                        owner[i] = ti as u32;
                    } else if pairs.len() < 32 {
                        let pr = (owner[i] as usize, ti);
                        if !pairs.contains(&pr) {
                            pairs.push(pr);
                        }
                    }
                }
            }
        }
    }
}

pub fn check(mesh: &Mesh, opt: &UvOptions) -> UvReport {
    let mut rep = UvReport {
        triangles: mesh.tris.len(),
        ..Default::default()
    };
    let res = opt.resolution.max(1);
    let mut uv_tris: Vec<[[f64; 2]; 3]> = Vec::with_capacity(mesh.tris.len());
    let mut uv_index_of: Vec<usize> = Vec::with_capacity(mesh.tris.len());
    // (density, world area) per triangle for weighted statistics.
    let mut dens: Vec<(f64, f64)> = Vec::with_capacity(mesh.tris.len());
    let mut negative = 0usize;
    let lo = -opt.range_tolerance;
    let hi = 1.0 + opt.range_tolerance;
    for (ti, t) in mesh.tris.iter().enumerate() {
        let (Some(a), Some(b), Some(c)) = (t[0].vt, t[1].vt, t[2].vt) else {
            rep.missing_uv += 1;
            continue;
        };
        let uv = [a, b, c].map(|k| mesh.uvs[k as usize]);
        if uv
            .iter()
            .any(|p| p[0] < lo || p[0] > hi || p[1] < lo || p[1] > hi)
        {
            rep.out_of_range += 1;
        }
        let a2 = edge(uv[0], uv[1], uv[2]);
        if a2.abs() < 1e-12 {
            rep.degenerate += 1;
            continue;
        }
        if a2 < 0.0 {
            negative += 1;
        }
        let p = t.map(|c| mesh.positions[c.v as usize]);
        let world = 0.5 * length(cross(sub(p[1], p[0]), sub(p[2], p[0])));
        if world > 1e-14 {
            let texels = 0.5 * a2.abs() * (res as f64 * res as f64);
            dens.push(((texels / world).sqrt(), world));
        }
        uv_tris.push(uv);
        uv_index_of.push(ti);
    }
    // Mirrored charts: triangles whose UV winding disagrees with the majority.
    rep.flipped = negative.min(uv_tris.len() - negative);
    let n = res as usize * res as usize;
    let mut owner = vec![u32::MAX; n];
    let mut count = vec![0u16; n];
    let mut pairs = Vec::new();
    rasterise(&uv_tris, res, &mut owner, &mut count, &mut pairs);
    rep.covered_texels = count.iter().filter(|&&c| c > 0).count();
    rep.overlap_texels = count.iter().filter(|&&c| c > 1).count();
    rep.utilisation = rep.covered_texels as f64 / n as f64;
    rep.overlapping_pairs = pairs
        .into_iter()
        .map(|(a, b)| (uv_index_of[a], uv_index_of[b]))
        .collect();

    let wsum: f64 = dens.iter().map(|d| d.1).sum();
    if wsum > 0.0 {
        let mean = dens.iter().map(|d| d.0 * d.1).sum::<f64>() / wsum;
        let var = dens.iter().map(|d| (d.0 - mean).powi(2) * d.1).sum::<f64>() / wsum;
        rep.density = Density {
            mean_texels_per_unit: mean,
            min: dens.iter().map(|d| d.0).fold(f64::MAX, f64::min),
            max: dens.iter().map(|d| d.0).fold(0.0, f64::max),
            cv: if mean > 0.0 { var.sqrt() / mean } else { 0.0 },
        };
    }

    if rep.missing_uv > 0 {
        rep.problems
            .push(format!("{} triangles have no UVs", rep.missing_uv));
    }
    if opt.require_unit_range && rep.out_of_range > 0 {
        rep.problems.push(format!(
            "{} triangles have UVs outside [0,1]",
            rep.out_of_range
        ));
    }
    if rep.degenerate > 0 {
        rep.problems
            .push(format!("{} triangles have zero UV area", rep.degenerate));
    }
    if rep.overlap_texels > opt.max_overlap_texels {
        rep.problems.push(format!(
            "{} texels covered by more than one triangle at {res}x{res} (max {})",
            rep.overlap_texels, opt.max_overlap_texels
        ));
    }
    if rep.density.cv > opt.max_density_cv {
        rep.problems.push(format!(
            "texel density varies too much: cv {:.3} > {:.3} (min {:.1}, max {:.1} texels/unit)",
            rep.density.cv, opt.max_density_cv, rep.density.min, rep.density.max
        ));
    }
    rep.ok = rep.problems.is_empty();
    rep
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::parse_obj;

    fn opts() -> UvOptions {
        UvOptions {
            resolution: 64,
            range_tolerance: 1e-6,
            max_overlap_texels: 0,
            max_density_cv: 0.25,
            require_unit_range: true,
        }
    }

    const QUADS: &str = "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nv 2 0 0\nv 2 1 0\n\
vt 0 0\nvt 0.5 0\nvt 0.5 1\nvt 0 1\nvt 1 0\nvt 1 1\n";

    #[test]
    fn clean_layout_passes() {
        let m = parse_obj(
            &format!("{QUADS}f 1/1 2/2 3/3 4/4\nf 2/2 5/5 6/6 3/3\n"),
            "t",
        )
        .unwrap();
        let r = check(&m, &opts());
        assert!(r.ok, "{:?}", r.problems);
        assert_eq!(r.overlap_texels, 0);
        assert!(r.utilisation > 0.95);
        assert!(r.density.cv < 1e-9);
    }

    #[test]
    fn shared_diagonal_is_covered_exactly_once() {
        let m = parse_obj("v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nf 1/1 2/2 3/3\nf 1/1 3/3 4/4\n", "t").unwrap();
        for res in [4, 7, 16] {
            let r = check(
                &m,
                &UvOptions {
                    resolution: res,
                    ..opts()
                },
            );
            assert_eq!(r.overlap_texels, 0, "res {res}");
            assert_eq!(r.covered_texels, (res * res) as usize, "res {res}");
        }
    }

    #[test]
    fn overlap_range_and_density_detected() {
        // Second quad reuses the first quad's UVs => full overlap.
        let m = parse_obj(
            &format!("{QUADS}vt 1.5 0\nf 1/1 2/2 3/3 4/4\nf 2/1 5/2 6/3 3/4\nf 1/1 2/7 3/3\n"),
            "t",
        )
        .unwrap();
        let r = check(&m, &opts());
        assert!(!r.ok);
        assert!(r.overlap_texels > 100);
        assert!(!r.overlapping_pairs.is_empty());
        assert_eq!(r.out_of_range, 1);
        assert!(r.density.cv > 0.0);
    }
}
