//! Deterministic CPU particle simulation.
//!
//! Storage is structure-of-arrays with a fixed-capacity pool per emitter;
//! dead particles are swap-removed, so the step loop never allocates. Curves
//! are pre-baked into LUTs so per-particle evaluation is branch-free.

use crate::curve::{color_curve, float_curve, Lut};
use crate::effect::{Blend, EffectDef, EmitterDef, Shape, ViewDef};
use crate::error::Result;
use crate::img::Canvas;
use crate::math::Vec3;
use crate::noise::{curl3, hash};
use crate::rng::Rng;
use rayon::prelude::*;
use serde::Serialize;

const LUT_SIZE: usize = 128;
/// Pool size above which the noise pass runs in parallel.
const PAR_THRESHOLD: usize = 2048;
const PAR_CHUNK: usize = 512;

/// SoA particle pool with fixed capacity.
#[derive(Default)]
pub struct Pool {
    px: Vec<f32>,
    py: Vec<f32>,
    pz: Vec<f32>,
    vx: Vec<f32>,
    vy: Vec<f32>,
    vz: Vec<f32>,
    age: Vec<f32>,
    inv_life: Vec<f32>,
    size: Vec<f32>,
    len: usize,
}

impl Pool {
    fn with_capacity(cap: usize) -> Self {
        let z = || vec![0.0f32; cap];
        Self {
            px: z(),
            py: z(),
            pz: z(),
            vx: z(),
            vy: z(),
            vz: z(),
            age: z(),
            inv_life: z(),
            size: z(),
            len: 0,
        }
    }

    #[inline]
    fn kill(&mut self, i: usize) {
        let last = self.len - 1;
        for a in [
            &mut self.px,
            &mut self.py,
            &mut self.pz,
            &mut self.vx,
            &mut self.vy,
            &mut self.vz,
            &mut self.age,
            &mut self.inv_life,
            &mut self.size,
        ] {
            a[i] = a[last];
        }
        self.len = last;
    }
}

struct EmitterState {
    rate: f32,
    start: f32,
    stop: f32,
    bursts: Vec<(f32, u32)>,
    burst_idx: usize,
    acc: f32,
    cap: usize,
    shape: Shape,
    origin: Vec3,
    basis: [Vec3; 3],
    cos_angle: f32,
    lifetime: [f32; 2],
    speed: [f32; 2],
    size: [f32; 2],
    gravity: Vec3,
    drag: f32,
    noise: Option<(f32, f32, f32)>,
    noise_seed: u32,
    color: Lut<4>,
    size_lut: Lut<1>,
    additive: bool,
    rng: Rng,
    pool: Pool,
    peak: usize,
    dropped: u64,
}

fn basis_from(dir: Vec3) -> [Vec3; 3] {
    let d = if dir.length() < 1e-6 {
        Vec3::UP
    } else {
        dir.normalize()
    };
    let helper = if d.y.abs() < 0.99 {
        Vec3::UP
    } else {
        Vec3::new(1.0, 0.0, 0.0)
    };
    let t1 = helper.cross(d).normalize();
    let t2 = d.cross(t1);
    [d, t1, t2]
}

impl EmitterState {
    fn new(def: &EmitterDef, seed: u64, index: usize) -> Result<Self> {
        let mut bursts: Vec<(f32, u32)> = def.bursts.iter().map(|b| (b.time, b.count)).collect();
        bursts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let angle = match def.shape {
            Shape::Cone { angle_deg, .. } => angle_deg.clamp(0.0, 180.0).to_radians(),
            _ => 0.0,
        };
        let cap = def.max_particles as usize;
        Ok(Self {
            rate: def.rate,
            start: def.start,
            stop: def.stop.unwrap_or(f32::INFINITY),
            bursts,
            burst_idx: 0,
            acc: 0.0,
            cap,
            shape: def.shape,
            origin: Vec3::from_arr(def.position),
            basis: basis_from(Vec3::from_arr(def.direction)),
            cos_angle: angle.cos(),
            lifetime: def.lifetime,
            speed: def.speed,
            size: def.size,
            gravity: Vec3::from_arr(def.gravity),
            drag: def.drag,
            noise: def.noise.map(|n| (n.strength, n.frequency, n.scroll)),
            noise_seed: hash(index as i32, 0, 0, seed as u32),
            color: color_curve(&def.color_over_life, def.color_interp, [1.0; 4])?.bake(LUT_SIZE),
            size_lut: float_curve(&def.size_over_life, def.size_interp, 1.0)?.bake(LUT_SIZE),
            additive: def.blend == Blend::Additive,
            rng: Rng::new(seed ^ (index as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
            pool: Pool::with_capacity(cap),
            peak: 0,
            dropped: 0,
        })
    }

    #[inline]
    fn spawn_one(&mut self) {
        let r = &mut self.rng;
        let [d, t1, t2] = self.basis;
        let (offset, dir) = match self.shape {
            Shape::Point => (Vec3::ZERO, Vec3::from_arr(r.unit_sphere())),
            Shape::Sphere { radius } => {
                let u = Vec3::from_arr(r.unit_sphere());
                (u * (radius * r.f32().cbrt()), u)
            }
            Shape::Box { half } => {
                let o = Vec3::new(
                    r.range(-half[0], half[0]),
                    r.range(-half[1], half[1]),
                    r.range(-half[2], half[2]),
                );
                (o, d)
            }
            Shape::Cone { radius, .. } => {
                let rr = radius * r.f32().sqrt();
                let a = r.range(0.0, std::f32::consts::TAU);
                let off = t1 * (rr * a.cos()) + t2 * (rr * a.sin());
                // Uniform direction within the spherical cap.
                let z = r.range(self.cos_angle, 1.0);
                let s = (1.0 - z * z).max(0.0).sqrt();
                let b = r.range(0.0, std::f32::consts::TAU);
                (off, d * z + t1 * (s * b.cos()) + t2 * (s * b.sin()))
            }
        };
        let p = self.origin + offset;
        let v = dir * r.range(self.speed[0], self.speed[1]);
        let life = r.range(self.lifetime[0], self.lifetime[1]);
        let size = r.range(self.size[0], self.size[1]);
        let pool = &mut self.pool;
        let i = pool.len;
        pool.px[i] = p.x;
        pool.py[i] = p.y;
        pool.pz[i] = p.z;
        pool.vx[i] = v.x;
        pool.vy[i] = v.y;
        pool.vz[i] = v.z;
        pool.age[i] = 0.0;
        pool.inv_life[i] = 1.0 / life;
        pool.size[i] = size;
        pool.len += 1;
    }

    /// Advance by `dt`, returning `(spawned, dropped)`.
    fn step(&mut self, t: f32, dt: f32) -> (u32, u32) {
        let mut want: u32 = 0;
        if t >= self.start && t < self.stop {
            self.acc += self.rate * dt;
            let k = self.acc as u32;
            self.acc -= k as f32;
            want += k;
        }
        while self.burst_idx < self.bursts.len() && self.bursts[self.burst_idx].0 < t + dt {
            want += self.bursts[self.burst_idx].1;
            self.burst_idx += 1;
        }
        let room = (self.cap - self.pool.len) as u32;
        let spawned = want.min(room);
        for _ in 0..spawned {
            self.spawn_one();
        }
        let dropped = want - spawned;
        self.dropped += dropped as u64;

        let n = self.pool.len;
        let damp = (-self.drag * dt).exp();
        let g = self.gravity * dt;
        let p = &mut self.pool;
        let (vx, vy, vz) = (&mut p.vx[..n], &mut p.vy[..n], &mut p.vz[..n]);
        if let Some((strength, freq, scroll)) = self.noise {
            let k = strength * dt;
            let seed = self.noise_seed;
            let (px, py, pz) = (&p.px[..n], &p.py[..n], &p.pz[..n]);
            // Curl noise dominates the step cost; it is a pure function of
            // position, so large pools fan out over rayon deterministically.
            let apply = |base: usize, cx: &mut [f32], cy: &mut [f32], cz: &mut [f32]| {
                for j in 0..cx.len() {
                    let i = base + j;
                    let c = curl3(
                        [px[i] * freq, py[i] * freq - scroll * t, pz[i] * freq],
                        seed,
                    );
                    cx[j] += c[0] * k;
                    cy[j] += c[1] * k;
                    cz[j] += c[2] * k;
                }
            };
            if n >= PAR_THRESHOLD {
                vx.par_chunks_mut(PAR_CHUNK)
                    .zip(vy.par_chunks_mut(PAR_CHUNK))
                    .zip(vz.par_chunks_mut(PAR_CHUNK))
                    .enumerate()
                    .for_each(|(ci, ((cx, cy), cz))| apply(ci * PAR_CHUNK, cx, cy, cz));
            } else {
                apply(0, vx, vy, vz);
            }
        }
        for i in 0..n {
            vx[i] = (vx[i] + g.x) * damp;
            vy[i] = (vy[i] + g.y) * damp;
            vz[i] = (vz[i] + g.z) * damp;
        }
        let (px, py, pz, age) = (
            &mut p.px[..n],
            &mut p.py[..n],
            &mut p.pz[..n],
            &mut p.age[..n],
        );
        for i in 0..n {
            px[i] += vx[i] * dt;
            py[i] += vy[i] * dt;
            pz[i] += vz[i] * dt;
            age[i] += dt;
        }
        let mut i = 0;
        while i < p.len {
            if p.age[i] * p.inv_life[i] >= 1.0 {
                p.kill(i);
            } else {
                i += 1;
            }
        }
        self.peak = self.peak.max(p.len);
        (spawned, dropped)
    }
}

/// Per-frame statistics.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct FrameStat {
    pub frame: u32,
    pub time: f32,
    pub alive: u32,
    pub spawned: u32,
    pub dropped: u32,
    /// Sum of particle screen areas divided by screen area.
    pub overdraw: f32,
}

/// Per-emitter summary.
#[derive(Clone, Debug, Serialize)]
pub struct EmitterSummary {
    pub name: String,
    pub capacity: usize,
    pub peak_alive: usize,
    pub dropped: u64,
}

/// Whole-run summary.
#[derive(Clone, Debug, Serialize)]
pub struct SimSummary {
    pub effect: String,
    pub seed: u64,
    pub fps: f32,
    pub frames: u32,
    pub peak_alive: u32,
    pub peak_frame: u32,
    pub mean_alive: f32,
    pub peak_overdraw: f32,
    pub mean_overdraw: f32,
    pub total_spawned: u64,
    pub total_dropped: u64,
    pub emitters: Vec<EmitterSummary>,
}

/// A running simulation of one effect.
pub struct Simulation {
    names: Vec<String>,
    emitters: Vec<EmitterState>,
    view: ViewDef,
    time: f32,
}

impl Simulation {
    /// Build all emitter pools up front.
    pub fn new(def: &EffectDef, seed: u64) -> Result<Self> {
        let emitters = def
            .emitters
            .iter()
            .enumerate()
            .map(|(i, e)| EmitterState::new(e, seed, i))
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            names: def.emitters.iter().map(|e| e.name.clone()).collect(),
            emitters,
            view: def.view.clone(),
            time: 0.0,
        })
    }

    /// Advance all emitters by a fixed `dt`; returns `(spawned, dropped)`.
    pub fn step(&mut self, dt: f32) -> (u32, u32) {
        let t = self.time;
        let mut s = (0, 0);
        for e in &mut self.emitters {
            let (a, b) = e.step(t, dt);
            s.0 += a;
            s.1 += b;
        }
        self.time += dt;
        s
    }

    /// Live particle count.
    pub fn alive(&self) -> u32 {
        self.emitters.iter().map(|e| e.pool.len as u32).sum()
    }

    /// Estimated overdraw: total splat area over screen area.
    pub fn overdraw(&self) -> f32 {
        let ppu = self.view.px_per_unit();
        let screen = (self.view.resolution[0] * self.view.resolution[1]) as f32;
        let mut area = 0.0f32;
        for e in &self.emitters {
            let p = &e.pool;
            for i in 0..p.len {
                let r = 0.5 * p.size[i] * e.size_lut.sample(p.age[i] * p.inv_life[i])[0] * ppu;
                area += r * r;
            }
        }
        area * std::f32::consts::PI / screen
    }

    /// Visit every live particle as a screen-space splat:
    /// `(x_px, y_px, radius_px, rgba, additive)`.
    #[inline]
    pub fn visit_splats<F: FnMut(f32, f32, f32, [f32; 4], bool)>(&self, mut f: F) {
        let ppu = self.view.px_per_unit();
        let [w, h] = self.view.resolution;
        let (hw, hh) = (w as f32 * 0.5, h as f32 * 0.5);
        let [cx, cy] = self.view.center;
        for e in &self.emitters {
            let p = &e.pool;
            for i in 0..p.len {
                let u = p.age[i] * p.inv_life[i];
                let r = 0.5 * p.size[i] * e.size_lut.sample(u)[0] * ppu;
                let sx = (p.px[i] - cx) * ppu + hw;
                let sy = hh - (p.py[i] - cy) * ppu;
                f(sx, sy, r, e.color.sample(u), e.additive);
            }
        }
    }

    /// Splat every live particle into `canvas` (cleared first).
    pub fn render(&self, canvas: &mut Canvas) {
        canvas.clear();
        self.visit_splats(|x, y, r, c, add| canvas.splat(x, y, r, c, add));
    }
}

/// Run a whole effect at fixed `fps` for `duration` seconds, calling
/// `on_frame` after each step (e.g. to render).
pub fn run<F>(
    def: &EffectDef,
    seed: u64,
    fps: f32,
    duration: f32,
    mut on_frame: F,
) -> Result<(SimSummary, Vec<FrameStat>)>
where
    F: FnMut(&Simulation, &FrameStat) -> Result<()>,
{
    let mut sim = Simulation::new(def, seed)?;
    let dt = 1.0 / fps;
    let frames = (duration * fps).round().max(1.0) as u32;
    let mut stats = Vec::with_capacity(frames as usize);
    let (mut peak, mut peak_frame, mut peak_od) = (0u32, 0u32, 0.0f32);
    let (mut sum_alive, mut sum_od, mut spawned_total, mut dropped_total) =
        (0f64, 0f64, 0u64, 0u64);
    for f in 0..frames {
        let (spawned, dropped) = sim.step(dt);
        let st = FrameStat {
            frame: f,
            time: (f + 1) as f32 * dt,
            alive: sim.alive(),
            spawned,
            dropped,
            overdraw: sim.overdraw(),
        };
        if st.alive > peak {
            peak = st.alive;
            peak_frame = f;
        }
        peak_od = peak_od.max(st.overdraw);
        sum_alive += st.alive as f64;
        sum_od += st.overdraw as f64;
        spawned_total += spawned as u64;
        dropped_total += dropped as u64;
        on_frame(&sim, &st)?;
        stats.push(st);
    }
    let summary = SimSummary {
        effect: def.name.clone(),
        seed,
        fps,
        frames,
        peak_alive: peak,
        peak_frame,
        mean_alive: (sum_alive / frames as f64) as f32,
        peak_overdraw: peak_od,
        mean_overdraw: (sum_od / frames as f64) as f32,
        total_spawned: spawned_total,
        total_dropped: dropped_total,
        emitters: sim
            .emitters
            .iter()
            .zip(&sim.names)
            .map(|(e, n)| EmitterSummary {
                name: n.clone(),
                capacity: e.cap,
                peak_alive: e.peak,
                dropped: e.dropped,
            })
            .collect(),
    };
    Ok((summary, stats))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn effect(extra: &str) -> EffectDef {
        let src = format!(
            "name = \"t\"\n[[emitter]]\nname = \"e\"\nlifetime = [1.0, 1.0]\nspeed = [0.0, 0.0]\nsize = [0.2, 0.2]\n{extra}"
        );
        let d: EffectDef = toml::from_str(&src).unwrap();
        d.validate().unwrap();
        d
    }

    #[test]
    fn steady_state_matches_rate_times_lifetime() {
        let d = effect("max_particles = 1000\nrate = 120.0\n");
        let (s, stats) = run(&d, 1, 60.0, 3.0, |_, _| Ok(())).unwrap();
        let last = stats.last().unwrap().alive;
        assert!((115..=121).contains(&last), "alive {last}");
        assert_eq!(s.total_dropped, 0);
    }

    #[test]
    fn capacity_drops_and_determinism() {
        let mut d = effect("max_particles = 50\nbursts = [{ time = 0.0, count = 80 }]\nnoise = { strength = 3.0, frequency = 1.0 }\n");
        d.emitters[0].speed = [1.0, 3.0];
        let (a, sa) = run(&d, 9, 60.0, 0.5, |_, _| Ok(())).unwrap();
        let (_, sb) = run(&d, 9, 60.0, 0.5, |_, _| Ok(())).unwrap();
        assert_eq!(a.total_dropped, 30);
        assert_eq!(a.peak_alive, 50);
        let oa: Vec<f32> = sa.iter().map(|s| s.overdraw).collect();
        let ob: Vec<f32> = sb.iter().map(|s| s.overdraw).collect();
        assert_eq!(oa, ob);
    }

    #[test]
    fn gravity_integrates() {
        let mut d = effect("max_particles = 1\nbursts = [{ time = 0.0, count = 1 }]\ngravity = [0.0, -10.0, 0.0]\n");
        d.emitters[0].lifetime = [2.0, 2.0];
        let mut sim = Simulation::new(&d, 0).unwrap();
        for _ in 0..60 {
            sim.step(1.0 / 60.0);
        }
        let y = sim.emitters[0].pool.py[0];
        assert!((y + 5.0).abs() < 0.15, "y = {y}");
    }
}
