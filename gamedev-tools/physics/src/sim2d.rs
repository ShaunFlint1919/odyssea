//! Deterministic 2D rigid-body simulation: circles (rotating) and axis-aligned
//! boxes (fixed rotation), sequential-impulse contact solver with Coulomb
//! friction and restitution, fixed timestep, and a bit-exact state hash per step
//! for desync detection.

use crate::common::{Fnv64, PhysError, Result, Vec2};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Shape {
    Circle { radius: f64 },
    Box { half: [f64; 2] },
}

fn default_friction() -> f64 {
    0.5
}

#[derive(Debug, Clone, Deserialize)]
pub struct BodyDef {
    #[serde(default)]
    pub name: String,
    pub shape: Shape,
    pub pos: [f64; 2],
    #[serde(default)]
    pub vel: [f64; 2],
    #[serde(default)]
    pub angular_velocity: f64,
    /// 0 = static
    #[serde(default)]
    pub mass: f64,
    #[serde(default)]
    pub restitution: f64,
    #[serde(default = "default_friction")]
    pub friction: f64,
}

fn default_dt() -> f64 {
    1.0 / 60.0
}
fn default_iters() -> usize {
    10
}
fn default_gravity() -> [f64; 2] {
    [0.0, -9.81]
}

#[derive(Debug, Clone, Deserialize)]
pub struct SceneDef {
    #[serde(default = "default_gravity")]
    pub gravity: [f64; 2],
    #[serde(default = "default_dt")]
    pub dt: f64,
    #[serde(default = "default_iters")]
    pub iterations: usize,
    pub bodies: Vec<BodyDef>,
}

#[derive(Debug, Clone)]
pub struct Body {
    pub name: String,
    pub pos: Vec2,
    pub vel: Vec2,
    pub angle: f64,
    pub ang_vel: f64,
    pub inv_mass: f64,
    pub inv_inertia: f64,
    pub restitution: f64,
    pub friction: f64,
    pub radius: f64,
    pub half: Vec2,
    pub is_circle: bool,
}

#[derive(Debug, Clone, Copy, Default)]
struct Contact {
    a: usize,
    b: usize,
    n: Vec2,
    p: Vec2,
    depth: f64,
    ra: Vec2,
    rb: Vec2,
    mass_n: f64,
    mass_t: f64,
    bias: f64,
    acc_n: f64,
    acc_t: f64,
    mu: f64,
}

#[derive(Debug, Clone)]
pub struct World {
    pub bodies: Vec<Body>,
    pub gravity: Vec2,
    pub dt: f64,
    pub iterations: usize,
    contacts: Vec<Contact>,
    pub step_count: u64,
    /// Broadphase scratch: (min.x, max.x, min.y, max.y, body) per body.
    bounds: Vec<(f64, f64, f64, f64, u32)>,
    /// Broadphase scratch: candidate pairs (i < j), sorted before narrowphase.
    candidates: Vec<(u32, u32)>,
}

impl World {
    pub fn from_scene(s: &SceneDef) -> Result<Self> {
        let bad = |m: String| Err(PhysError::Invalid(m));
        if !(s.dt > 0.0 && s.dt <= 0.1) {
            return bad(format!("dt {} must be in (0, 0.1]", s.dt));
        }
        if s.iterations == 0 {
            return bad("iterations must be >= 1".into());
        }
        let mut bodies = Vec::with_capacity(s.bodies.len());
        for (i, b) in s.bodies.iter().enumerate() {
            let name = if b.name.is_empty() {
                format!("#{i}")
            } else {
                b.name.clone()
            };
            if !(b.mass >= 0.0 && b.mass.is_finite()) {
                return bad(format!("{name}: mass must be >= 0"));
            }
            if !(0.0..=1.0).contains(&b.restitution) || b.friction < 0.0 {
                return bad(format!(
                    "{name}: restitution must be in [0,1], friction >= 0"
                ));
            }
            let (is_circle, radius, half, inertia) = match b.shape {
                Shape::Circle { radius } => {
                    if radius <= 0.0 {
                        return bad(format!("{name}: radius must be > 0"));
                    }
                    (true, radius, Vec2::ZERO, 0.5 * b.mass * radius * radius)
                }
                Shape::Box { half } => {
                    if half[0] <= 0.0 || half[1] <= 0.0 {
                        return bad(format!("{name}: box half extents must be > 0"));
                    }
                    (false, 0.0, Vec2::new(half[0], half[1]), 0.0)
                }
            };
            let inv_mass = if b.mass > 0.0 { 1.0 / b.mass } else { 0.0 };
            bodies.push(Body {
                name,
                pos: Vec2::new(b.pos[0], b.pos[1]),
                vel: Vec2::new(b.vel[0], b.vel[1]),
                angle: 0.0,
                ang_vel: if is_circle { b.angular_velocity } else { 0.0 },
                inv_mass,
                inv_inertia: if inertia > 0.0 { 1.0 / inertia } else { 0.0 },
                restitution: b.restitution,
                friction: b.friction,
                radius,
                half,
                is_circle,
            });
        }
        let n = bodies.len();
        Ok(Self {
            bodies,
            gravity: Vec2::new(s.gravity[0], s.gravity[1]),
            dt: s.dt,
            iterations: s.iterations,
            contacts: Vec::with_capacity(n * 4),
            step_count: 0,
            bounds: Vec::with_capacity(n),
            candidates: Vec::with_capacity(n * 4),
        })
    }

    pub fn state_hash(&self) -> u64 {
        let mut h = Fnv64::default();
        h.write_u64(self.step_count);
        for b in &self.bodies {
            for v in [b.pos.x, b.pos.y, b.angle, b.vel.x, b.vel.y, b.ang_vel] {
                h.write_f64(v);
            }
        }
        h.0
    }

    pub fn kinetic_energy(&self) -> f64 {
        self.bodies
            .iter()
            .filter(|b| b.inv_mass > 0.0)
            .map(|b| {
                let mut e = 0.5 * b.vel.dot(b.vel) / b.inv_mass;
                if b.inv_inertia > 0.0 {
                    e += 0.5 * b.ang_vel * b.ang_vel / b.inv_inertia;
                }
                e
            })
            .sum()
    }

    /// Builds the candidate pair list with a sweep on x over slightly
    /// inflated bounds (a strict superset of the pairs the narrowphase can
    /// hit), sorted in the same (i, j) order as the all-pairs loop, so the
    /// contact list and therefore every hash is unchanged. Falls back to all
    /// pairs if any bound is non-finite.
    fn candidate_pairs(&mut self) {
        self.candidates.clear();
        self.bounds.clear();
        let mut finite = true;
        for (i, b) in self.bodies.iter().enumerate() {
            let (ex, ey) = if b.is_circle {
                (b.radius, b.radius)
            } else {
                (b.half.x, b.half.y)
            };
            let mx = 1e-7 * (1.0 + b.pos.x.abs() + ex);
            let my = 1e-7 * (1.0 + b.pos.y.abs() + ey);
            let bb = (
                b.pos.x - ex - mx,
                b.pos.x + ex + mx,
                b.pos.y - ey - my,
                b.pos.y + ey + my,
                i as u32,
            );
            finite &= bb.0.is_finite() && bb.1.is_finite() && bb.2.is_finite() && bb.3.is_finite();
            self.bounds.push(bb);
        }
        let n = self.bodies.len();
        if !finite {
            for i in 0..n {
                for j in i + 1..n {
                    self.candidates.push((i as u32, j as u32));
                }
            }
            return;
        }
        self.bounds.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        for k in 0..n {
            let (_, ax1, ay0, ay1, ia) = self.bounds[k];
            let a_static = self.bodies[ia as usize].inv_mass == 0.0;
            for &(bx0, _, by0, by1, ib) in &self.bounds[k + 1..] {
                if bx0 > ax1 {
                    break;
                }
                if by0 > ay1 || ay0 > by1 {
                    continue;
                }
                if a_static && self.bodies[ib as usize].inv_mass == 0.0 {
                    continue;
                }
                self.candidates.push((ia.min(ib), ia.max(ib)));
            }
        }
        self.candidates.sort_unstable();
    }

    fn collide(&mut self) {
        self.contacts.clear();
        self.candidate_pairs();
        for &(i, j) in &self.candidates {
            let (i, j) = (i as usize, j as usize);
            let (a, b) = (&self.bodies[i], &self.bodies[j]);
            if a.inv_mass == 0.0 && b.inv_mass == 0.0 {
                continue;
            }
            let hit = match (a.is_circle, b.is_circle) {
                (true, true) => circle_circle(a.pos, a.radius, b.pos, b.radius),
                (true, false) => circle_box(a.pos, a.radius, b.pos, b.half),
                (false, true) => {
                    circle_box(b.pos, b.radius, a.pos, a.half).map(|(n, p, d)| (-n, p, d))
                }
                (false, false) => box_box(a.pos, a.half, b.pos, b.half),
            };
            if let Some((nrm, p, depth)) = hit {
                self.contacts.push(Contact {
                    a: i,
                    b: j,
                    n: nrm,
                    p,
                    depth,
                    mu: (a.friction * b.friction).sqrt(),
                    ..Default::default()
                });
            }
        }
    }

    /// Advances one fixed step.
    pub fn step(&mut self) {
        let dt = self.dt;
        for b in self.bodies.iter_mut().filter(|b| b.inv_mass > 0.0) {
            b.vel += self.gravity * dt;
        }
        self.collide();
        // pre-step
        for c in self.contacts.iter_mut() {
            let (a, b) = (&self.bodies[c.a], &self.bodies[c.b]);
            c.ra = c.p - a.pos;
            c.rb = c.p - b.pos;
            let t = c.n.perp();
            let (ra, rb) = (c.ra, c.rb);
            let k = |dir: Vec2| {
                let rna = ra.cross(dir);
                let rnb = rb.cross(dir);
                a.inv_mass + b.inv_mass + a.inv_inertia * rna * rna + b.inv_inertia * rnb * rnb
            };
            c.mass_n = 1.0 / k(c.n);
            c.mass_t = 1.0 / k(t);
            let vrel =
                b.vel + Vec2::cross_sv(b.ang_vel, c.rb) - a.vel - Vec2::cross_sv(a.ang_vel, c.ra);
            let vn = vrel.dot(c.n);
            let e = a.restitution.max(b.restitution);
            c.bias = if vn < -1.0 { -e * vn } else { 0.0 };
        }
        for _ in 0..self.iterations {
            for c in self.contacts.iter_mut() {
                let (a, b) = pair_mut(&mut self.bodies, c.a, c.b);
                let (ra, rb) = (c.ra, c.rb);
                let rel = move |a: &Body, b: &Body| {
                    b.vel + Vec2::cross_sv(b.ang_vel, rb) - a.vel - Vec2::cross_sv(a.ang_vel, ra)
                };
                // normal
                let vn = rel(a, b).dot(c.n);
                let mut dl = c.mass_n * (c.bias - vn);
                let old = c.acc_n;
                c.acc_n = (old + dl).max(0.0);
                dl = c.acc_n - old;
                apply(a, b, c.n * dl, c.ra, c.rb);
                // friction
                let t = c.n.perp();
                let vt = rel(a, b).dot(t);
                let mut dt_l = -c.mass_t * vt;
                let max_f = c.mu * c.acc_n;
                let old_t = c.acc_t;
                c.acc_t = (old_t + dt_l).clamp(-max_f, max_f);
                dt_l = c.acc_t - old_t;
                apply(a, b, t * dt_l, c.ra, c.rb);
            }
        }
        for b in self.bodies.iter_mut().filter(|b| b.inv_mass > 0.0) {
            b.pos += b.vel * dt;
            b.angle += b.ang_vel * dt;
        }
        // positional correction (split, no velocity added)
        const SLOP: f64 = 0.005;
        const BETA: f64 = 0.4;
        for c in &self.contacts {
            let (a, b) = pair_mut(&mut self.bodies, c.a, c.b);
            let w = a.inv_mass + b.inv_mass;
            if w <= 0.0 {
                continue;
            }
            let corr = c.n * ((c.depth - SLOP).max(0.0) * BETA / w);
            a.pos -= corr * a.inv_mass;
            b.pos += corr * b.inv_mass;
        }
        self.step_count += 1;
    }
}

fn pair_mut(v: &mut [Body], i: usize, j: usize) -> (&mut Body, &mut Body) {
    debug_assert!(i < j);
    let (l, r) = v.split_at_mut(j);
    (&mut l[i], &mut r[0])
}

fn apply(a: &mut Body, b: &mut Body, imp: Vec2, ra: Vec2, rb: Vec2) {
    a.vel -= imp * a.inv_mass;
    a.ang_vel -= a.inv_inertia * ra.cross(imp);
    b.vel += imp * b.inv_mass;
    b.ang_vel += b.inv_inertia * rb.cross(imp);
}

/// Returns (normal from first to second, contact point, depth).
pub fn circle_circle(pa: Vec2, ra: f64, pb: Vec2, rb: f64) -> Option<(Vec2, Vec2, f64)> {
    let d = pb - pa;
    let dist = d.len();
    if dist >= ra + rb {
        return None;
    }
    let n = if dist > 1e-12 {
        d / dist
    } else {
        Vec2::new(0.0, 1.0)
    };
    Some((n, pa + n * ra, ra + rb - dist))
}

/// Circle vs axis-aligned box; normal points from circle to box.
pub fn circle_box(c: Vec2, r: f64, bp: Vec2, half: Vec2) -> Option<(Vec2, Vec2, f64)> {
    let local = c - bp;
    let clamped = Vec2::new(
        local.x.clamp(-half.x, half.x),
        local.y.clamp(-half.y, half.y),
    );
    let inside = clamped == local;
    if !inside {
        let d = clamped - local;
        let dist = d.len();
        if dist >= r {
            return None;
        }
        return Some((d / dist, bp + clamped, r - dist));
    }
    let dx = half.x - local.x.abs();
    let dy = half.y - local.y.abs();
    if dx < dy {
        Some((Vec2::new(-local.x.signum(), 0.0), c, dx + r))
    } else {
        Some((Vec2::new(0.0, -local.y.signum()), c, dy + r))
    }
}

/// Axis-aligned box vs box; normal points from a to b.
pub fn box_box(pa: Vec2, ha: Vec2, pb: Vec2, hb: Vec2) -> Option<(Vec2, Vec2, f64)> {
    let d = pb - pa;
    let ox = ha.x + hb.x - d.x.abs();
    let oy = ha.y + hb.y - d.y.abs();
    if ox <= 0.0 || oy <= 0.0 {
        return None;
    }
    let lo = Vec2::new(
        (pa.x - ha.x).max(pb.x - hb.x),
        (pa.y - ha.y).max(pb.y - hb.y),
    );
    let hi = Vec2::new(
        (pa.x + ha.x).min(pb.x + hb.x),
        (pa.y + ha.y).min(pb.y + hb.y),
    );
    let mid = (lo + hi) * 0.5;
    let sgn = |v: f64| if v < 0.0 { -1.0 } else { 1.0 };
    if ox < oy {
        Some((Vec2::new(sgn(d.x), 0.0), mid, ox))
    } else {
        Some((Vec2::new(0.0, sgn(d.y)), mid, oy))
    }
}

/// Runs `steps` steps, calling `on_hash(step, hash)` every `every` steps (and at the last step).
pub fn run<F: FnMut(u64, u64)>(world: &mut World, steps: u64, every: u64, mut on_hash: F) {
    let every = every.max(1);
    for _ in 0..steps {
        world.step();
        if world.step_count.is_multiple_of(every) || world.step_count == steps {
            on_hash(world.step_count, world.state_hash());
        }
    }
}

/// Parses a hash log: lines `<step> <hex hash>`; `#` comments ignored.
pub fn parse_log(text: &str) -> Result<Vec<(u64, u64)>> {
    let mut out = Vec::new();
    for (ln, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut it = line.split_whitespace();
        let parsed = (|| {
            let s: u64 = it.next()?.parse().ok()?;
            let h = u64::from_str_radix(it.next()?, 16).ok()?;
            Some((s, h))
        })();
        match parsed {
            Some(e) => out.push(e),
            None => {
                return Err(PhysError::Parse {
                    context: format!("hash log line {}", ln + 1),
                    message: "expected `<step> <hex-hash>`".into(),
                })
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene() -> SceneDef {
        serde_json::from_str(
            r#"{"bodies":[
              {"name":"ground","shape":{"type":"box","half":[10,0.5]},"pos":[0,-0.5]},
              {"name":"ball","shape":{"type":"circle","radius":0.5},"pos":[0,3],"vel":[1,0],"mass":1,"restitution":0.2},
              {"name":"crate","shape":{"type":"box","half":[0.5,0.5]},"pos":[2,1],"mass":2}
            ]}"#,
        )
        .unwrap()
    }

    #[test]
    fn deterministic_hashes() {
        let mut a = World::from_scene(&scene()).unwrap();
        let mut b = World::from_scene(&scene()).unwrap();
        let (mut ha, mut hb) = (Vec::new(), Vec::new());
        run(&mut a, 300, 10, |s, h| ha.push((s, h)));
        run(&mut b, 300, 10, |s, h| hb.push((s, h)));
        assert_eq!(ha, hb);
        assert_eq!(ha.len(), 30);
    }

    #[test]
    fn bodies_come_to_rest_on_ground() {
        let mut w = World::from_scene(&scene()).unwrap();
        run(&mut w, 600, 1000, |_, _| {});
        let ball = &w.bodies[1];
        assert!((ball.pos.y - 0.5).abs() < 0.05, "ball y = {}", ball.pos.y);
        let crate_ = &w.bodies[2];
        assert!(
            (crate_.pos.y - 0.5).abs() < 0.05,
            "crate y = {}",
            crate_.pos.y
        );
        assert!(w.kinetic_energy() < 0.5);
    }

    #[test]
    fn log_roundtrip_and_invalid_scene() {
        let log = parse_log("# header\n10 00ff\n20 abcdef\n").unwrap();
        assert_eq!(log, vec![(10, 0xff), (20, 0xabcdef)]);
        assert!(parse_log("10 zz\n").is_err());
        let mut s = scene();
        s.bodies[1].shape = Shape::Circle { radius: -1.0 };
        assert!(World::from_scene(&s).is_err());
    }
}
