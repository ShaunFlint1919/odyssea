//! `lvx-vox-gen`: seeded voxel terrain generator writing LVXC chunk files.
//!
//! Per column: a 2D fBm height field plus 3D fBm density (overhangs), evaluated only in the
//! band where the density can change sign; layered soil (grass/dirt/sand/stone, bedrock at
//! y = 0); water below sea level; spaghetti caves where two 3D noises are both near zero;
//! depth-gated ore veins (coal/iron/gold) from thresholded 3D noise; glowstone on some cave
//! floors; and trees on a jittered world-space grid so trees crossing chunk borders stay
//! consistent. Chunks are independent, so they are generated in parallel (rayon) and the
//! output is identical for a given seed regardless of thread count.

use rayon::prelude::*;
use serde::Serialize;

use crate::common::{block, fbm3, hash3, noise3, Chunk};

#[derive(Debug, Clone)]
pub struct GenParams {
    pub seed: u64,
    /// Chunk width/depth (x, z).
    pub size: usize,
    /// Chunk height (y).
    pub height: usize,
    pub sea_level: usize,
    pub cave_width: f64,
    pub tree_chance: f64,
    pub glow_chance: f64,
}

impl Default for GenParams {
    fn default() -> Self {
        GenParams {
            seed: 1,
            size: 32,
            height: 64,
            sea_level: 24,
            cave_width: 0.08,
            tree_chance: 0.55,
            glow_chance: 0.02,
        }
    }
}

const DENSITY_SLOPE: f64 = 0.09;
const DENSITY_AMP: f64 = 0.55;
const TREE_CELL: i64 = 7;

/// Surface height from 2D fBm (evaluated on the y = 0 plane of the 3D noise).
fn base_height(p: &GenParams, wx: i64, wz: i64) -> f64 {
    let n = fbm3(p.seed, wx as f64 * 0.012, 0.5, wz as f64 * 0.012, 4);
    let hills = fbm3(p.seed ^ 0xABCD, wx as f64 * 0.04, 1.5, wz as f64 * 0.04, 2);
    p.sea_level as f64 + 4.0 + n * p.height as f64 * 0.35 + hills * 4.0
}

/// Fill one column (`out.len() == p.height`) without trees or glowstone.
pub fn column(p: &GenParams, wx: i64, wz: i64, out: &mut [u8]) {
    let h2 = base_height(p, wx, wz);
    let band = DENSITY_AMP / DENSITY_SLOPE;
    let (fx, fz) = (wx as f64, wz as f64);
    let mut depth = 0usize; // solid blocks seen so far from the top
    for y in (0..p.height).rev() {
        let yf = y as f64;
        let solid = if yf > h2 + band {
            false
        } else if yf < h2 - band {
            true
        } else {
            let d = (h2 - yf) * DENSITY_SLOPE
                + fbm3(
                    p.seed.wrapping_add(17),
                    fx * 0.035,
                    yf * 0.05,
                    fz * 0.035,
                    3,
                ) * DENSITY_AMP;
            d > 0.0
        };
        let b = if y == 0 {
            block::BEDROCK
        } else if !solid {
            if depth == 0 && y < p.sea_level {
                block::WATER
            } else {
                block::AIR
            }
        } else {
            let near_sea = y + 2 >= p.sea_level && y <= p.sea_level + 1;
            let b = match depth {
                0 if near_sea || y < p.sea_level => block::SAND,
                0 => block::GRASS,
                1..=3 if near_sea => block::SAND,
                1..=3 => block::DIRT,
                _ => block::STONE,
            };
            depth += 1;
            b
        };
        out[y] = b;
        if b == block::STONE || b == block::DIRT {
            // Spaghetti caves: both ridged noises close to zero.
            let c1 = noise3(p.seed.wrapping_add(31), fx * 0.045, yf * 0.07, fz * 0.045);
            if c1.abs() < p.cave_width {
                let c2 = noise3(p.seed.wrapping_add(47), fx * 0.045, yf * 0.07, fz * 0.045);
                if c2.abs() < p.cave_width && y > 2 && depth > 4 {
                    out[y] = block::AIR;
                    continue;
                }
            }
            if b == block::STONE {
                let yr = yf / p.height as f64;
                let ore = |s: u64, f: f64| noise3(p.seed.wrapping_add(s), fx * f, yf * f, fz * f);
                if yr < 0.25 && ore(71, 0.16) > 0.62 {
                    out[y] = block::GOLD;
                } else if yr < 0.5 && ore(61, 0.13) > 0.56 {
                    out[y] = block::IRON;
                } else if yr < 0.8 && ore(53, 0.11) > 0.5 {
                    out[y] = block::COAL;
                }
            }
        }
    }
}

/// Top non-air block of a column (`None` if the column is empty or flooded).
fn ground(p: &GenParams, wx: i64, wz: i64, scratch: &mut [u8]) -> Option<(usize, u8)> {
    column(p, wx, wz, scratch);
    let y = (0..p.height).rev().find(|&y| scratch[y] != block::AIR)?;
    Some((y, scratch[y]))
}

fn place_trees(p: &GenParams, c: &mut Chunk, ox: i64, oz: i64, scratch: &mut [u8]) {
    let s = p.size as i64;
    let lo = |v: i64| (v - 3).div_euclid(TREE_CELL);
    let hi = |v: i64| (v + s + 3).div_euclid(TREE_CELL);
    for gz in lo(oz)..=hi(oz) {
        for gx in lo(ox)..=hi(ox) {
            let h = hash3(p.seed ^ 0x7EE5, gx, 0, gz);
            if (h >> 11) as f64 / (1u64 << 53) as f64 >= p.tree_chance {
                continue;
            }
            let tx = gx * TREE_CELL + 1 + (h % (TREE_CELL as u64 - 2)) as i64;
            let tz = gz * TREE_CELL + 1 + ((h >> 8) % (TREE_CELL as u64 - 2)) as i64;
            let Some((gy, top)) = ground(p, tx, tz, scratch) else {
                continue;
            };
            if top != block::GRASS {
                continue;
            }
            let trunk = 4 + ((h >> 16) % 3) as i64;
            let top_y = gy as i64 + trunk;
            if top_y + 2 >= p.height as i64 {
                continue;
            }
            for dy in -2i64..=1 {
                let r = if dy == 1 { 1 } else { 2 };
                for dz in -r..=r {
                    for dx in -r..=r {
                        if dx * dx + dz * dz > r * r + 1 {
                            continue;
                        }
                        let (x, y, z) = (tx + dx - ox, top_y + dy, tz + dz - oz);
                        if c.in_bounds(x, y, z) && c.get(x, y, z) == block::AIR {
                            c.set(x as usize, y as usize, z as usize, block::LEAVES);
                        }
                    }
                }
            }
            for y in gy as i64 + 1..top_y {
                let (x, z) = (tx - ox, tz - oz);
                if c.in_bounds(x, y, z) {
                    c.set(x as usize, y as usize, z as usize, block::LOG);
                }
            }
        }
    }
}

/// Generate chunk `(cx, cz)`.
pub fn generate(p: &GenParams, cx: i64, cz: i64) -> Chunk {
    let (s, hgt) = (p.size, p.height);
    let mut c = Chunk::new(s, hgt, s);
    let mut col = vec![0u8; hgt];
    let (ox, oz) = (cx * s as i64, cz * s as i64);
    for z in 0..s {
        for x in 0..s {
            column(p, ox + x as i64, oz + z as i64, &mut col);
            for (y, &b) in col.iter().enumerate() {
                c.blocks[x + s * (z + s * y)] = b;
            }
        }
    }
    // Glowstone on cave floors: air with stone below, deep enough to be underground.
    for y in 1..hgt.min(p.sea_level) {
        for z in 0..s {
            for x in 0..s {
                let i = c.idx(x, y, z);
                let below = c.idx(x, y - 1, z);
                if c.blocks[i] == block::AIR && c.blocks[below] == block::STONE {
                    let h = hash3(p.seed ^ 0x6106, ox + x as i64, y as i64, oz + z as i64);
                    if ((h >> 11) as f64 / (1u64 << 53) as f64) < p.glow_chance {
                        c.blocks[below] = block::GLOW;
                    }
                }
            }
        }
    }
    place_trees(p, &mut c, ox, oz, &mut col);
    c
}

#[derive(Debug, Serialize)]
pub struct BlockStat {
    pub block: &'static str,
    pub count: usize,
    pub percent: f64,
}

/// Generate an `nx × nz` grid of chunks in parallel (row-major order).
pub fn generate_grid(p: &GenParams, nx: usize, nz: usize) -> Vec<((i64, i64), Chunk)> {
    let coords: Vec<(i64, i64)> = (0..nz as i64)
        .flat_map(|z| (0..nx as i64).map(move |x| (x, z)))
        .collect();
    coords
        .par_iter()
        .map(|&(x, z)| ((x, z), generate(p, x, z)))
        .collect()
}

/// Block histogram over many chunks.
pub fn stats(chunks: &[((i64, i64), Chunk)]) -> Vec<BlockStat> {
    let mut h = [0usize; 256];
    let mut total = 0;
    for (_, c) in chunks {
        for (k, v) in c.histogram().iter().enumerate() {
            h[k] += v;
        }
        total += c.len();
    }
    (0..block::COUNT)
        .map(|b| BlockStat {
            block: block::NAMES[b],
            count: h[b],
            percent: (h[b] as f64 * 10000.0 / total.max(1) as f64).round() / 100.0,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small() -> GenParams {
        GenParams {
            seed: 9,
            size: 16,
            height: 48,
            sea_level: 18,
            ..Default::default()
        }
    }

    #[test]
    fn deterministic_and_layered() {
        let p = small();
        let a = generate(&p, 0, 0);
        let b = generate(&p, 0, 0);
        assert_eq!(a, b);
        let other = generate(
            &GenParams {
                seed: 10,
                ..small()
            },
            0,
            0,
        );
        assert_ne!(a, other);
        for z in 0..16 {
            for x in 0..16 {
                assert_eq!(a.get(x, 0, z), block::BEDROCK);
            }
        }
        let h = a.histogram();
        assert!(h[block::STONE as usize] > 1000);
        assert!(h[block::AIR as usize] > 1000);
    }

    #[test]
    fn parallel_grid_matches_serial_and_trees_cross_borders() {
        let p = GenParams {
            tree_chance: 1.0,
            ..small()
        };
        let grid = generate_grid(&p, 2, 1);
        assert_eq!(grid[1].1, generate(&p, 1, 0));
        let logs: usize = grid
            .iter()
            .map(|(_, c)| c.histogram()[block::LOG as usize])
            .sum();
        let leaves: usize = grid
            .iter()
            .map(|(_, c)| c.histogram()[block::LEAVES as usize])
            .sum();
        assert!(logs > 0 && leaves > logs, "logs {logs} leaves {leaves}");
    }
}
