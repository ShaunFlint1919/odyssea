//! `lvx-vox-light`: voxel flood-fill lighting with incremental updates on block edits.
//!
//! Two channels per voxel (0..=15):
//! * **Sunlight** enters from a virtual sky above the top layer at 15. Moving straight down
//!   into air keeps 15 (sky columns); every other step costs 1, and transparent non-air
//!   blocks (water, leaves) break the 15 column.
//! * **Block light** starts at emitters (glowstone = 15) and costs 1 per step.
//!
//! Opaque blocks hold no light (emitters hold their own emission). The lit field is the
//! maximum over all propagation paths; full recomputation seeds sources and floods by BFS.
//! Edits use the two-queue removal/re-propagation algorithm: darkness spreads from the
//! edited voxel through every neighbour whose light depended on it (lower level, or a
//! 15→15 sky column below), then the boundary of the darkened region and any re-seeded
//! sources flood back in. Tests and the CLI check the incremental result against a full
//! recompute after every edit.

use std::collections::VecDeque;

use serde::Serialize;

use crate::common::{block, Chunk, Rng};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Channel {
    Sun,
    Block,
}

/// Neighbour directions; index 3 is "down" (-y).
const DIRS: [(i64, i64, i64); 6] = [
    (1, 0, 0),
    (-1, 0, 0),
    (0, 1, 0),
    (0, -1, 0),
    (0, 0, 1),
    (0, 0, -1),
];
const DOWN: usize = 3;

/// Light field for one chunk plus reusable BFS queues.
#[derive(Debug, Clone)]
pub struct Lighting {
    pub sx: usize,
    pub sy: usize,
    pub sz: usize,
    pub sun: Vec<u8>,
    pub blk: Vec<u8>,
    add: VecDeque<usize>,
    rem: VecDeque<(usize, u8)>,
}

impl PartialEq for Lighting {
    fn eq(&self, o: &Self) -> bool {
        self.sun == o.sun && self.blk == o.blk
    }
}

impl Lighting {
    fn coords(&self, i: usize) -> (i64, i64, i64) {
        let x = i % self.sx;
        let z = (i / self.sx) % self.sz;
        let y = i / (self.sx * self.sz);
        (x as i64, y as i64, z as i64)
    }

    fn neighbour(&self, i: usize, d: usize) -> Option<usize> {
        let (x, y, z) = self.coords(i);
        let (dx, dy, dz) = DIRS[d];
        let (nx, ny, nz) = (x + dx, y + dy, z + dz);
        if nx < 0
            || ny < 0
            || nz < 0
            || nx >= self.sx as i64
            || ny >= self.sy as i64
            || nz >= self.sz as i64
        {
            None
        } else {
            Some(nx as usize + self.sx * (nz as usize + self.sz * ny as usize))
        }
    }

    fn source(&self, c: &Chunk, ch: Channel, i: usize) -> u8 {
        let b = c.blocks[i];
        match ch {
            Channel::Block => block::emission(b),
            Channel::Sun => {
                if i / (self.sx * self.sz) == self.sy - 1 && !block::is_opaque(b) {
                    if b == block::AIR {
                        15
                    } else {
                        14
                    }
                } else {
                    0
                }
            }
        }
    }

    #[inline]
    fn candidate(ch: Channel, l: u8, d: usize, nb: u8) -> u8 {
        if ch == Channel::Sun && d == DOWN && l == 15 && nb == block::AIR {
            15
        } else {
            l.saturating_sub(1)
        }
    }

    fn field(&mut self, ch: Channel) -> &mut Vec<u8> {
        match ch {
            Channel::Sun => &mut self.sun,
            Channel::Block => &mut self.blk,
        }
    }

    fn flood(&mut self, c: &Chunk, ch: Channel) {
        while let Some(i) = self.add.pop_front() {
            let l = self.field(ch)[i];
            if l <= 1 {
                continue;
            }
            for d in 0..6 {
                let Some(n) = self.neighbour(i, d) else {
                    continue;
                };
                let nb = c.blocks[n];
                if block::is_opaque(nb) {
                    continue;
                }
                let cand = Self::candidate(ch, l, d, nb);
                if self.field(ch)[n] < cand {
                    self.field(ch)[n] = cand;
                    self.add.push_back(n);
                }
            }
        }
    }

    /// Full recomputation from scratch.
    pub fn compute(c: &Chunk) -> Lighting {
        let n = c.len();
        let mut l = Lighting {
            sx: c.sx,
            sy: c.sy,
            sz: c.sz,
            sun: vec![0; n],
            blk: vec![0; n],
            add: VecDeque::new(),
            rem: VecDeque::new(),
        };
        for ch in [Channel::Sun, Channel::Block] {
            for i in 0..n {
                let s = l.source(c, ch, i);
                if s > 0 {
                    l.field(ch)[i] = s;
                    l.add.push_back(i);
                }
            }
            l.flood(c, ch);
        }
        l
    }

    /// Set a block and update both channels incrementally.
    pub fn edit(&mut self, c: &mut Chunk, x: usize, y: usize, z: usize, b: u8) {
        let p = c.idx(x, y, z);
        c.blocks[p] = b;
        for ch in [Channel::Sun, Channel::Block] {
            let old = self.field(ch)[p];
            self.field(ch)[p] = 0;
            self.rem.push_back((p, old));
            while let Some((q, lvl)) = self.rem.pop_front() {
                let s = self.source(c, ch, q);
                if s > 0 {
                    let f = self.field(ch);
                    if f[q] < s {
                        f[q] = s;
                    }
                    self.add.push_back(q);
                }
                for d in 0..6 {
                    let Some(n) = self.neighbour(q, d) else {
                        continue;
                    };
                    let nl = self.field(ch)[n];
                    if nl == 0 {
                        continue;
                    }
                    let dependent =
                        nl < lvl || (ch == Channel::Sun && d == DOWN && lvl == 15 && nl == 15);
                    if dependent {
                        self.field(ch)[n] = 0;
                        self.rem.push_back((n, nl));
                    } else {
                        self.add.push_back(n);
                    }
                }
            }
            self.flood(c, ch);
        }
    }

    /// Fraction of non-opaque voxels with any light, and the mean combined level.
    pub fn summary(&self, c: &Chunk) -> LightSummary {
        let (mut open, mut lit, mut sum, mut sky) = (0usize, 0usize, 0u64, 0usize);
        for i in 0..c.len() {
            if block::is_opaque(c.blocks[i]) {
                continue;
            }
            open += 1;
            let v = self.sun[i].max(self.blk[i]);
            if v > 0 {
                lit += 1;
            }
            if self.sun[i] == 15 {
                sky += 1;
            }
            sum += v as u64;
        }
        LightSummary {
            open_voxels: open,
            lit_voxels: lit,
            sky_voxels: sky,
            mean_level: if open == 0 {
                0.0
            } else {
                (sum as f64 / open as f64 * 1000.0).round() / 1000.0
            },
            checksum: crate::common::fnv1a(&self.sun)
                ^ crate::common::fnv1a(&self.blk).rotate_left(1),
        }
    }

    /// RGB slice at height `y` (warm = block light, blue-white = sun, black = opaque).
    pub fn slice_rgb(&self, c: &Chunk, y: usize, scale: usize) -> (u32, u32, Vec<u8>) {
        let (w, h) = (c.sx * scale, c.sz * scale);
        let mut rgb = vec![0u8; w * h * 3];
        for pz in 0..h {
            for px in 0..w {
                let i = c.idx(px / scale, y, pz / scale);
                let o = (pz * w + px) * 3;
                if block::is_opaque(c.blocks[i]) && block::emission(c.blocks[i]) == 0 {
                    rgb[o..o + 3].copy_from_slice(&[20, 10, 10]);
                    continue;
                }
                let s = self.sun[i] as u32 * 17;
                let k = self.blk[i] as u32 * 17;
                rgb[o] = s.max(k).min(255) as u8;
                rgb[o + 1] = (s.max(k * 3 / 4)).min(255) as u8;
                rgb[o + 2] = s.max(k / 3).min(255) as u8;
            }
        }
        (w as u32, h as u32, rgb)
    }
}

/// Common interface of the reference and optimized lighting engines.
pub trait LightEngine: Sized {
    fn compute(c: &Chunk) -> Self;
    fn edit(&mut self, c: &mut Chunk, x: usize, y: usize, z: usize, b: u8);
    /// Unpadded light field (for summaries, images and cross-checks).
    fn export(&self) -> Lighting;
    fn same(&self, other: &Self) -> bool;
}

impl LightEngine for Lighting {
    fn compute(c: &Chunk) -> Self {
        Lighting::compute(c)
    }
    fn edit(&mut self, c: &mut Chunk, x: usize, y: usize, z: usize, b: u8) {
        Lighting::edit(self, c, x, y, z, b)
    }
    fn export(&self) -> Lighting {
        self.clone()
    }
    fn same(&self, other: &Self) -> bool {
        self == other
    }
}

/// Optimized engine; produces exactly the same light field as [`Lighting`] (same FIFO
/// operation order, same rules).
///
/// * Padded volume with a one-voxel opaque border: neighbours are `i + offset[d]` with no
///   bounds checks and no coordinate division.
/// * Block ids and opacity kept in padded byte arrays next to the light arrays.
/// * Channel selection is a const generic, so the sky rule compiles away for block light.
/// * FIFO queues are plain `Vec<u32>` with a head cursor, reused across edits.
/// * Full recompute fills sky columns directly and only enqueues sky voxels that can still
///   brighten a neighbour (the fixpoint is the same, the queue is far shorter).
#[derive(Debug, Clone)]
pub struct FastLighting {
    pub sx: usize,
    pub sy: usize,
    pub sz: usize,
    px: usize,
    pz: usize,
    layer: usize,
    blocks: Vec<u8>,
    opaque: Vec<u8>,
    sun: Vec<u8>,
    blk: Vec<u8>,
    off: [isize; 6],
    add: Vec<u32>,
    rem: Vec<(u32, u8)>,
}

#[inline]
fn flood_fast<const SUN: bool>(
    light: &mut [u8],
    blocks: &[u8],
    opaque: &[u8],
    off: &[isize; 6],
    queue: &mut Vec<u32>,
) {
    let mut head = 0;
    while head < queue.len() {
        let i = queue[head] as usize;
        head += 1;
        let l = light[i];
        if l <= 1 {
            continue;
        }
        for (d, &o) in off.iter().enumerate() {
            let n = (i as isize + o) as usize;
            if opaque[n] != 0 {
                continue;
            }
            let cand = if SUN && d == DOWN && l == 15 && blocks[n] == block::AIR {
                15
            } else {
                l - 1
            };
            if light[n] < cand {
                light[n] = cand;
                queue.push(n as u32);
            }
        }
    }
    queue.clear();
}

impl FastLighting {
    #[inline]
    fn pidx(&self, x: usize, y: usize, z: usize) -> usize {
        (x + 1) + self.px * ((z + 1) + self.pz * (y + 1))
    }

    fn empty(c: &Chunk) -> FastLighting {
        let (px, pz) = (c.sx + 2, c.sz + 2);
        let layer = px * pz;
        let n = layer * (c.sy + 2);
        let mut f = FastLighting {
            sx: c.sx,
            sy: c.sy,
            sz: c.sz,
            px,
            pz,
            layer,
            blocks: vec![block::STONE; n],
            opaque: vec![1; n],
            sun: vec![0; n],
            blk: vec![0; n],
            off: [
                1,
                -1,
                layer as isize,
                -(layer as isize),
                px as isize,
                -(px as isize),
            ],
            add: Vec::new(),
            rem: Vec::new(),
        };
        for y in 0..c.sy {
            for z in 0..c.sz {
                let src = c.idx(0, y, z);
                let dst = f.pidx(0, y, z);
                f.blocks[dst..dst + c.sx].copy_from_slice(&c.blocks[src..src + c.sx]);
                for k in 0..c.sx {
                    f.opaque[dst + k] = block::is_opaque(c.blocks[src + k]) as u8;
                }
            }
        }
        f
    }

    #[inline]
    fn source<const SUN: bool>(&self, q: usize) -> u8 {
        if SUN {
            if q / self.layer == self.sy && self.opaque[q] == 0 {
                if self.blocks[q] == block::AIR {
                    15
                } else {
                    14
                }
            } else {
                0
            }
        } else {
            block::emission(self.blocks[q])
        }
    }

    fn relight<const SUN: bool>(&mut self, p: usize) {
        let mut rem = std::mem::take(&mut self.rem);
        let mut add = std::mem::take(&mut self.add);
        let mut light = std::mem::take(if SUN { &mut self.sun } else { &mut self.blk });
        let old = light[p];
        light[p] = 0;
        rem.push((p as u32, old));
        let mut head = 0;
        while head < rem.len() {
            let (q, lvl) = rem[head];
            let q = q as usize;
            head += 1;
            let s = self.source::<SUN>(q);
            if s > 0 {
                if light[q] < s {
                    light[q] = s;
                }
                add.push(q as u32);
            }
            for (d, &o) in self.off.iter().enumerate() {
                let n = (q as isize + o) as usize;
                let nl = light[n];
                if nl == 0 {
                    continue;
                }
                if nl < lvl || (SUN && d == DOWN && lvl == 15 && nl == 15) {
                    light[n] = 0;
                    rem.push((n as u32, nl));
                } else {
                    add.push(n as u32);
                }
            }
        }
        rem.clear();
        flood_fast::<SUN>(&mut light, &self.blocks, &self.opaque, &self.off, &mut add);
        if SUN {
            self.sun = light;
        } else {
            self.blk = light;
        }
        self.rem = rem;
        self.add = add;
    }
}

impl LightEngine for FastLighting {
    fn compute(c: &Chunk) -> Self {
        let mut f = FastLighting::empty(c);
        let mut add = std::mem::take(&mut f.add);
        // Sky: fill each column down through air, then enqueue only voxels that can still
        // brighten a neighbour.
        for z in 0..c.sz {
            for x in 0..c.sx {
                let mut i = f.pidx(x, c.sy - 1, z);
                let s = f.source::<true>(i);
                if s == 0 {
                    continue;
                }
                f.sun[i] = s;
                if s == 15 {
                    loop {
                        let below = i - f.layer;
                        if f.blocks[below] != block::AIR || f.opaque[below] != 0 {
                            break;
                        }
                        f.sun[below] = 15;
                        i = below;
                    }
                }
            }
        }
        for i in 0..f.sun.len() {
            let l = f.sun[i];
            if l > 1
                && f.off.iter().any(|&o| {
                    let n = (i as isize + o) as usize;
                    f.opaque[n] == 0 && f.sun[n] + 1 < l
                })
            {
                add.push(i as u32);
            }
        }
        flood_fast::<true>(&mut f.sun, &f.blocks, &f.opaque, &f.off, &mut add);
        for (i, &b) in f.blocks.iter().enumerate() {
            let e = block::emission(b);
            if e > 0 {
                f.blk[i] = e;
                add.push(i as u32);
            }
        }
        flood_fast::<false>(&mut f.blk, &f.blocks, &f.opaque, &f.off, &mut add);
        f.add = add;
        f
    }

    fn edit(&mut self, c: &mut Chunk, x: usize, y: usize, z: usize, b: u8) {
        c.set(x, y, z, b);
        let p = self.pidx(x, y, z);
        self.blocks[p] = b;
        self.opaque[p] = block::is_opaque(b) as u8;
        self.relight::<true>(p);
        self.relight::<false>(p);
    }

    fn export(&self) -> Lighting {
        let n = self.sx * self.sy * self.sz;
        let mut l = Lighting {
            sx: self.sx,
            sy: self.sy,
            sz: self.sz,
            sun: vec![0; n],
            blk: vec![0; n],
            add: VecDeque::new(),
            rem: VecDeque::new(),
        };
        for y in 0..self.sy {
            for z in 0..self.sz {
                let src = self.pidx(0, y, z);
                let dst = self.sx * (z + self.sz * y);
                l.sun[dst..dst + self.sx].copy_from_slice(&self.sun[src..src + self.sx]);
                l.blk[dst..dst + self.sx].copy_from_slice(&self.blk[src..src + self.sx]);
            }
        }
        l
    }

    fn same(&self, other: &Self) -> bool {
        self.sun == other.sun && self.blk == other.blk
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LightSummary {
    pub open_voxels: usize,
    pub lit_voxels: usize,
    pub sky_voxels: usize,
    pub mean_level: f64,
    pub checksum: u64,
}

/// A seeded random edit: digging (air), building (stone) or placing a light (glowstone),
/// biased toward the upper part of the chunk where light changes are most visible.
pub fn random_edit(r: &mut Rng, c: &Chunk) -> (usize, usize, usize, u8) {
    let x = r.below(c.sx as u64) as usize;
    let z = r.below(c.sz as u64) as usize;
    let y = (c.sy as f64 * (1.0 - r.next_f64() * r.next_f64())) as usize;
    let b = match r.below(10) {
        0..=4 => block::AIR,
        5..=7 => block::STONE,
        8 => block::LEAVES,
        _ => block::GLOW,
    };
    (x, y.min(c.sy - 1), z, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sky_column_and_torch_falloff() {
        let mut c = Chunk::new(5, 6, 5);
        for z in 0..5 {
            for x in 0..5 {
                c.set(x, 0, z, block::STONE);
            }
        }
        c.set(2, 3, 2, block::STONE); // roof over (2,2,2)
        let l = Lighting::compute(&c);
        assert_eq!(l.sun[c.idx(0, 1, 0)], 15);
        assert_eq!(l.sun[c.idx(2, 2, 2)], 14);
        assert_eq!(l.sun[c.idx(2, 0, 2)], 0);
        let mut dark = Chunk::new(7, 3, 7);
        dark.blocks.fill(block::STONE);
        for x in 0..7 {
            dark.set(x, 1, 3, block::AIR);
        }
        dark.set(0, 1, 3, block::GLOW);
        let l = Lighting::compute(&dark);
        assert_eq!(l.blk[dark.idx(1, 1, 3)], 14);
        assert_eq!(l.blk[dark.idx(6, 1, 3)], 9);
        assert_eq!(l.sun[dark.idx(6, 1, 3)], 0);
    }

    #[test]
    fn incremental_matches_recompute() {
        let mut c = crate::vox_gen::generate(
            &crate::vox_gen::GenParams {
                seed: 3,
                size: 12,
                height: 32,
                sea_level: 12,
                ..Default::default()
            },
            0,
            0,
        );
        let mut l = Lighting::compute(&c);
        let mut r = Rng::new(11);
        for _ in 0..300 {
            let (x, y, z, b) = random_edit(&mut r, &c);
            l.edit(&mut c, x, y, z, b);
            assert!(
                l == Lighting::compute(&c),
                "mismatch after editing ({x},{y},{z}) to {b}"
            );
        }
    }

    #[test]
    fn fast_engine_matches_reference_step_by_step() {
        let p = crate::vox_gen::GenParams {
            seed: 8,
            size: 14,
            height: 30,
            sea_level: 12,
            ..Default::default()
        };
        let mut a = crate::vox_gen::generate(&p, 1, 0);
        let mut b = a.clone();
        let mut slow = Lighting::compute(&a);
        let mut fast = <FastLighting as LightEngine>::compute(&b);
        assert!(fast.export() == slow);
        let mut r = Rng::new(5);
        for _ in 0..300 {
            let (x, y, z, k) = random_edit(&mut r, &a);
            slow.edit(&mut a, x, y, z, k);
            fast.edit(&mut b, x, y, z, k);
            assert!(fast.export() == slow);
            assert!(fast.same(&<FastLighting as LightEngine>::compute(&b)));
        }
    }
}
