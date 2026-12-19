//! Three ECS storage layouts behind one trait, for apples-to-apples benchmarks:
//! array-of-structs (AoS), sparse sets, and archetype struct-of-arrays (SoA).
//!
//! Components: Pos([f32;3]) on every entity, optional Vel([f32;3]), optional
//! Health(f32), optional Frozen tag. All layouts perform the exact same float
//! operations per entity, so their results must be bit-identical.

use crate::common::{mix, Rng};

pub const POS: u8 = 1;
pub const VEL: u8 = 2;
pub const HEALTH: u8 = 4;
pub const FROZEN: u8 = 8;
const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, Debug)]
pub struct Spawn {
    pub pos: [f32; 3],
    pub vel: Option<[f32; 3]>,
    pub health: Option<f32>,
    pub frozen: bool,
}

/// Deterministic velocity for entity `e` (used both at spawn and on re-add).
pub fn vel_for(e: u32) -> [f32; 3] {
    let mut r = Rng::new(e as u64 ^ 0xA5A5);
    [r.range(-1.0, 1.0), r.range(-1.0, 1.0), r.range(-1.0, 1.0)]
}

pub fn gen_world(n: usize, seed: u64) -> Vec<Spawn> {
    let mut r = Rng::new(seed);
    (0..n as u32)
        .map(|e| Spawn {
            pos: [
                r.range(-500.0, 500.0),
                r.range(-500.0, 500.0),
                r.range(-500.0, 500.0),
            ],
            vel: if r.chance(0.75) {
                Some(vel_for(e))
            } else {
                None
            },
            health: if r.chance(0.6) {
                Some((r.range(1.0, 100.0) * 4.0).round() / 4.0)
            } else {
                None
            },
            frozen: r.chance(0.2),
        })
        .collect()
}

/// Common interface; generic (static dispatch) so benches inline fully.
pub trait EcsStorage {
    fn name(&self) -> &'static str;
    fn spawn_all(&mut self, s: &[Spawn]);
    /// pos += vel * dt for every entity with Pos+Vel.
    fn integrate(&mut self, dt: f32);
    /// Sum of Health over entities with Pos+Health and without Frozen.
    /// (f64 sums of quarter-step f32 values < 2^24 are exact, hence order-free.)
    fn health_query(&self) -> f64;
    fn remove_vel(&mut self, e: u32);
    fn add_vel(&mut self, e: u32, v: [f32; 3]);
    fn pos_of(&self, e: u32) -> [f32; 3];
    fn has_vel(&self, e: u32) -> bool;
}

/// Order-independent-of-layout checksum: walks entities by id.
pub fn checksum<S: EcsStorage>(s: &S, n: usize) -> u64 {
    let mut h = 0u64;
    for e in 0..n as u32 {
        let p = s.pos_of(e);
        h = mix(h, p[0].to_bits() as u64 | ((p[1].to_bits() as u64) << 32));
        h = mix(h, p[2].to_bits() as u64 | ((s.has_vel(e) as u64) << 40));
    }
    h
}

// ---------------------------------------------------------------- AoS

#[derive(Clone, Copy, Default)]
struct Obj {
    pos: [f32; 3],
    vel: [f32; 3],
    health: f32,
    mask: u8,
}

#[derive(Default)]
pub struct AosWorld {
    objs: Vec<Obj>,
}

impl EcsStorage for AosWorld {
    fn name(&self) -> &'static str {
        "aos"
    }
    fn spawn_all(&mut self, s: &[Spawn]) {
        self.objs = s
            .iter()
            .map(|s| {
                let mut mask = POS;
                if s.vel.is_some() {
                    mask |= VEL;
                }
                if s.health.is_some() {
                    mask |= HEALTH;
                }
                if s.frozen {
                    mask |= FROZEN;
                }
                Obj {
                    pos: s.pos,
                    vel: s.vel.unwrap_or_default(),
                    health: s.health.unwrap_or_default(),
                    mask,
                }
            })
            .collect();
    }
    fn integrate(&mut self, dt: f32) {
        for o in &mut self.objs {
            if o.mask & VEL != 0 {
                o.pos[0] += o.vel[0] * dt;
                o.pos[1] += o.vel[1] * dt;
                o.pos[2] += o.vel[2] * dt;
            }
        }
    }
    fn health_query(&self) -> f64 {
        let mut s = 0.0f64;
        for o in &self.objs {
            if o.mask & (HEALTH | FROZEN) == HEALTH {
                s += o.health as f64;
            }
        }
        s
    }
    fn remove_vel(&mut self, e: u32) {
        self.objs[e as usize].mask &= !VEL;
    }
    fn add_vel(&mut self, e: u32, v: [f32; 3]) {
        let o = &mut self.objs[e as usize];
        o.mask |= VEL;
        o.vel = v;
    }
    fn pos_of(&self, e: u32) -> [f32; 3] {
        self.objs[e as usize].pos
    }
    fn has_vel(&self, e: u32) -> bool {
        self.objs[e as usize].mask & VEL != 0
    }
}

// ---------------------------------------------------------------- sparse set

pub struct SparseSet<T> {
    sparse: Vec<u32>,
    ents: Vec<u32>,
    data: Vec<T>,
}

impl<T: Copy> SparseSet<T> {
    pub fn new(n: usize) -> Self {
        SparseSet {
            sparse: vec![NONE; n],
            ents: Vec::with_capacity(n),
            data: Vec::with_capacity(n),
        }
    }
    #[inline]
    pub fn contains(&self, e: u32) -> bool {
        self.sparse[e as usize] != NONE
    }
    #[inline]
    pub fn get(&self, e: u32) -> Option<&T> {
        match self.sparse[e as usize] {
            NONE => None,
            i => Some(&self.data[i as usize]),
        }
    }
    pub fn insert(&mut self, e: u32, v: T) {
        match self.sparse[e as usize] {
            NONE => {
                self.sparse[e as usize] = self.ents.len() as u32;
                self.ents.push(e);
                self.data.push(v);
            }
            i => self.data[i as usize] = v,
        }
    }
    pub fn remove(&mut self, e: u32) -> Option<T> {
        let i = self.sparse[e as usize];
        if i == NONE {
            return None;
        }
        let last = *self.ents.last().expect("non-empty");
        self.ents.swap_remove(i as usize);
        let v = self.data.swap_remove(i as usize);
        if last != e {
            self.sparse[last as usize] = i;
        }
        self.sparse[e as usize] = NONE;
        Some(v)
    }
    pub fn len(&self) -> usize {
        self.ents.len()
    }
    pub fn is_empty(&self) -> bool {
        self.ents.is_empty()
    }
}

pub struct SparseWorld {
    pos: SparseSet<[f32; 3]>,
    vel: SparseSet<[f32; 3]>,
    health: SparseSet<f32>,
    frozen: SparseSet<()>,
}

impl SparseWorld {
    pub fn new(n: usize) -> Self {
        SparseWorld {
            pos: SparseSet::new(n),
            vel: SparseSet::new(n),
            health: SparseSet::new(n),
            frozen: SparseSet::new(n),
        }
    }
}

impl EcsStorage for SparseWorld {
    fn name(&self) -> &'static str {
        "sparse-set"
    }
    fn spawn_all(&mut self, s: &[Spawn]) {
        *self = SparseWorld::new(s.len());
        for (e, sp) in s.iter().enumerate() {
            let e = e as u32;
            self.pos.insert(e, sp.pos);
            if let Some(v) = sp.vel {
                self.vel.insert(e, v);
            }
            if let Some(h) = sp.health {
                self.health.insert(e, h);
            }
            if sp.frozen {
                self.frozen.insert(e, ());
            }
        }
    }
    fn integrate(&mut self, dt: f32) {
        // Drive iteration from the smaller set (Vel), random-access Pos.
        let pos = &mut self.pos;
        for (&e, v) in self.vel.ents.iter().zip(&self.vel.data) {
            let pi = pos.sparse[e as usize];
            if pi != NONE {
                let p = &mut pos.data[pi as usize];
                p[0] += v[0] * dt;
                p[1] += v[1] * dt;
                p[2] += v[2] * dt;
            }
        }
    }
    fn health_query(&self) -> f64 {
        let mut s = 0.0f64;
        for (&e, &h) in self.health.ents.iter().zip(&self.health.data) {
            if self.pos.contains(e) && !self.frozen.contains(e) {
                s += h as f64;
            }
        }
        s
    }
    fn remove_vel(&mut self, e: u32) {
        self.vel.remove(e);
    }
    fn add_vel(&mut self, e: u32, v: [f32; 3]) {
        self.vel.insert(e, v);
    }
    fn pos_of(&self, e: u32) -> [f32; 3] {
        *self.pos.get(e).expect("every entity has pos")
    }
    fn has_vel(&self, e: u32) -> bool {
        self.vel.contains(e)
    }
}

// ---------------------------------------------------------------- archetype SoA

#[derive(Default)]
struct Archetype {
    mask: u8,
    ents: Vec<u32>,
    p: [Vec<f32>; 3],
    v: [Vec<f32>; 3],
    hp: Vec<f32>,
}

impl Archetype {
    fn push(&mut self, e: u32, pos: [f32; 3], vel: [f32; 3], hp: f32) -> u32 {
        let row = self.ents.len() as u32;
        self.ents.push(e);
        for k in 0..3 {
            self.p[k].push(pos[k]);
            if self.mask & VEL != 0 {
                self.v[k].push(vel[k]);
            }
        }
        if self.mask & HEALTH != 0 {
            self.hp.push(hp);
        }
        row
    }
    /// Swap-removes `row`; returns (pos, vel, hp, entity moved into `row`).
    fn swap_remove(&mut self, row: usize) -> ([f32; 3], [f32; 3], f32, Option<u32>) {
        let mut pos = [0.0; 3];
        let mut vel = [0.0; 3];
        for k in 0..3 {
            pos[k] = self.p[k].swap_remove(row);
            if self.mask & VEL != 0 {
                vel[k] = self.v[k].swap_remove(row);
            }
        }
        let hp = if self.mask & HEALTH != 0 {
            self.hp.swap_remove(row)
        } else {
            0.0
        };
        self.ents.swap_remove(row);
        (pos, vel, hp, self.ents.get(row).copied())
    }
}

pub struct ArchWorld {
    archs: Vec<Archetype>,
    loc: Vec<(u8, u32)>,
}

impl Default for ArchWorld {
    fn default() -> Self {
        ArchWorld {
            archs: (0..16u8)
                .map(|mask| Archetype {
                    mask,
                    ..Default::default()
                })
                .collect(),
            loc: Vec::new(),
        }
    }
}

impl ArchWorld {
    fn move_to(&mut self, e: u32, new_mask: u8, new_vel: [f32; 3]) {
        let (am, row) = self.loc[e as usize];
        if am == new_mask {
            return;
        }
        let (pos, vel, hp, moved) = self.archs[am as usize].swap_remove(row as usize);
        if let Some(m) = moved {
            self.loc[m as usize].1 = row;
        }
        let v = if new_mask & VEL != 0 && am & VEL == 0 {
            new_vel
        } else {
            vel
        };
        let nr = self.archs[new_mask as usize].push(e, pos, v, hp);
        self.loc[e as usize] = (new_mask, nr);
    }
    pub fn archetype_count(&self) -> usize {
        self.archs.iter().filter(|a| !a.ents.is_empty()).count()
    }
}

impl EcsStorage for ArchWorld {
    fn name(&self) -> &'static str {
        "archetype-soa"
    }
    fn spawn_all(&mut self, s: &[Spawn]) {
        *self = ArchWorld::default();
        self.loc = Vec::with_capacity(s.len());
        for (e, sp) in s.iter().enumerate() {
            let mut mask = POS;
            if sp.vel.is_some() {
                mask |= VEL;
            }
            if sp.health.is_some() {
                mask |= HEALTH;
            }
            if sp.frozen {
                mask |= FROZEN;
            }
            let row = self.archs[mask as usize].push(
                e as u32,
                sp.pos,
                sp.vel.unwrap_or_default(),
                sp.health.unwrap_or_default(),
            );
            self.loc.push((mask, row));
        }
    }
    fn integrate(&mut self, dt: f32) {
        for a in &mut self.archs {
            if a.mask & (POS | VEL) != (POS | VEL) {
                continue;
            }
            // Tight column loops: auto-vectorize to packed SIMD.
            for k in 0..3 {
                for (p, v) in a.p[k].iter_mut().zip(&a.v[k]) {
                    *p += *v * dt;
                }
            }
        }
    }
    fn health_query(&self) -> f64 {
        let mut s = 0.0f64;
        for a in &self.archs {
            if a.mask & (POS | HEALTH | FROZEN) == (POS | HEALTH) {
                s += a.hp.iter().map(|&h| h as f64).sum::<f64>();
            }
        }
        s
    }
    fn remove_vel(&mut self, e: u32) {
        let m = self.loc[e as usize].0;
        self.move_to(e, m & !VEL, [0.0; 3]);
    }
    fn add_vel(&mut self, e: u32, v: [f32; 3]) {
        let m = self.loc[e as usize].0;
        if m & VEL != 0 {
            let row = self.loc[e as usize].1 as usize;
            for (k, vk) in v.iter().enumerate() {
                self.archs[m as usize].v[k][row] = *vk;
            }
        } else {
            self.move_to(e, m | VEL, v);
        }
    }
    fn pos_of(&self, e: u32) -> [f32; 3] {
        let (m, r) = self.loc[e as usize];
        let a = &self.archs[m as usize];
        [a.p[0][r as usize], a.p[1][r as usize], a.p[2][r as usize]]
    }
    fn has_vel(&self, e: u32) -> bool {
        self.loc[e as usize].0 & VEL != 0
    }
}

/// Entities that start with Vel, chosen for the add/remove churn workload.
pub fn churn_targets(world: &[Spawn], k: usize, seed: u64) -> Vec<u32> {
    let with_vel: Vec<u32> = (0..world.len() as u32)
        .filter(|&e| world[e as usize].vel.is_some())
        .collect();
    if with_vel.is_empty() {
        return Vec::new();
    }
    let mut r = Rng::new(seed ^ 0xC0FFEE);
    (0..k)
        .map(|_| with_vel[r.below(with_vel.len() as u32) as usize])
        .collect()
}

/// Remove then re-add Vel on each target (2 structural changes per target).
#[inline]
pub fn churn<S: EcsStorage>(s: &mut S, targets: &[u32]) {
    for &e in targets {
        s.remove_vel(e);
    }
    for &e in targets {
        s.add_vel(e, vel_for(e));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_all<S: EcsStorage>(s: &mut S, w: &[Spawn], t: &[u32]) -> (u64, f64) {
        s.spawn_all(w);
        for _ in 0..5 {
            s.integrate(0.016);
        }
        churn(s, t);
        s.integrate(0.016);
        (checksum(s, w.len()), s.health_query())
    }

    #[test]
    fn layouts_agree_bit_for_bit() {
        let w = gen_world(3000, 9);
        let t = churn_targets(&w, 500, 9);
        let a = run_all(&mut AosWorld::default(), &w, &t);
        let b = run_all(&mut SparseWorld::new(0), &w, &t);
        let c = run_all(&mut ArchWorld::default(), &w, &t);
        assert_eq!(a, b);
        assert_eq!(a, c);
    }

    #[test]
    fn integrate_moves_only_entities_with_velocity() {
        let w = vec![
            Spawn {
                pos: [0.0; 3],
                vel: Some([1.0, 2.0, 3.0]),
                health: Some(5.0),
                frozen: false,
            },
            Spawn {
                pos: [1.0; 3],
                vel: None,
                health: Some(7.0),
                frozen: true,
            },
        ];
        let mut s = ArchWorld::default();
        s.spawn_all(&w);
        s.integrate(0.5);
        assert_eq!(s.pos_of(0), [0.5, 1.0, 1.5]);
        assert_eq!(s.pos_of(1), [1.0; 3]);
        assert_eq!(s.health_query(), 5.0);
        s.remove_vel(0);
        s.integrate(0.5);
        assert_eq!(s.pos_of(0), [0.5, 1.0, 1.5]);
        assert!(!s.has_vel(0));
    }

    #[test]
    fn sparse_set_swap_remove_keeps_index() {
        let mut s = SparseSet::new(10);
        for e in 0..5 {
            s.insert(e, e * 10);
        }
        assert_eq!(s.remove(1), Some(10));
        assert_eq!(s.get(4), Some(&40));
        assert_eq!(s.get(1), None);
        assert_eq!(s.len(), 4);
    }
}
