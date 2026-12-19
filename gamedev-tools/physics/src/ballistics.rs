//! Projectile launch-angle solver with gravity and quadratic drag (RK4,
//! fixed step): finds the low and high arcs that hit a target, plus apex,
//! time of flight and impact speed. Closed-form solution for drag-free checks.

use serde::Serialize;

#[derive(Debug, Clone, Copy)]
pub struct Params {
    pub speed: f64,
    /// gravity magnitude (m/s^2, acting along -y)
    pub gravity: f64,
    /// quadratic drag coefficient k in a = -k |v| v (1/m)
    pub drag: f64,
    pub dt: f64,
    pub max_time: f64,
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct State {
    pub t: f64,
    pub x: f64,
    pub y: f64,
    pub vx: f64,
    pub vy: f64,
}

fn accel(p: &Params, vx: f64, vy: f64) -> (f64, f64) {
    let s = (vx * vx + vy * vy).sqrt();
    (-p.drag * s * vx, -p.gravity - p.drag * s * vy)
}

fn rk4(p: &Params, s: State, h: f64) -> State {
    let (a1x, a1y) = accel(p, s.vx, s.vy);
    let (v2x, v2y) = (s.vx + 0.5 * h * a1x, s.vy + 0.5 * h * a1y);
    let (a2x, a2y) = accel(p, v2x, v2y);
    let (v3x, v3y) = (s.vx + 0.5 * h * a2x, s.vy + 0.5 * h * a2y);
    let (a3x, a3y) = accel(p, v3x, v3y);
    let (v4x, v4y) = (s.vx + h * a3x, s.vy + h * a3y);
    let (a4x, a4y) = accel(p, v4x, v4y);
    State {
        t: s.t + h,
        x: s.x + h / 6.0 * (s.vx + 2.0 * v2x + 2.0 * v3x + v4x),
        y: s.y + h / 6.0 * (s.vy + 2.0 * v2y + 2.0 * v3y + v4y),
        vx: s.vx + h / 6.0 * (a1x + 2.0 * a2x + 2.0 * a3x + a4x),
        vy: s.vy + h / 6.0 * (a1y + 2.0 * a2y + 2.0 * a3y + a4y),
    }
}

/// Integrates from the origin at `angle` (radians) and calls `visit` on every state.
/// Stops when `stop` returns true or `max_time` elapses.
pub fn integrate<V: FnMut(&State), S: FnMut(&State, &State) -> bool>(
    p: &Params,
    angle: f64,
    mut visit: V,
    mut stop: S,
) {
    let mut s = State {
        t: 0.0,
        x: 0.0,
        y: 0.0,
        vx: p.speed * angle.cos(),
        vy: p.speed * angle.sin(),
    };
    visit(&s);
    while s.t < p.max_time {
        let n = rk4(p, s, p.dt);
        visit(&n);
        if stop(&s, &n) {
            break;
        }
        s = n;
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Hit {
    pub angle_deg: f64,
    pub time_of_flight: f64,
    pub apex_height: f64,
    pub impact_speed: f64,
    /// height error at the target x (should be ~0)
    pub error: f64,
}

/// Height (and time, speed, apex) when the projectile crosses x = `tx`, if it does.
pub fn at_x(p: &Params, angle: f64, tx: f64) -> Option<(f64, f64, f64, f64)> {
    let mut out = None;
    let mut apex = 0.0f64;
    integrate(
        p,
        angle,
        |s| apex = apex.max(s.y),
        |a, b| {
            if b.x >= tx && a.x < tx {
                let f = (tx - a.x) / (b.x - a.x);
                let y = a.y + f * (b.y - a.y);
                let t = a.t + f * (b.t - a.t);
                let vx = a.vx + f * (b.vx - a.vx);
                let vy = a.vy + f * (b.vy - a.vy);
                out = Some((y, t, (vx * vx + vy * vy).sqrt()));
                return true;
            }
            // falling and far below anything reachable, or no horizontal progress
            (b.vy < 0.0 && b.y < -1e4) || (b.vx <= 1e-9 && tx > b.x)
        },
    );
    out.map(|(y, t, v)| (y, t, v, apex))
}

/// Finds all launch angles in (-85, 85) deg that hit (tx, ty), relative to the launcher.
pub fn solve(p: &Params, tx: f64, ty: f64) -> Vec<Hit> {
    const STEPS: usize = 340;
    let lo = (-85.0f64).to_radians();
    let hi = 85.0f64.to_radians();
    let f = |a: f64| at_x(p, a, tx).map(|r| r.0 - ty);
    let mut hits = Vec::new();
    let mut prev: Option<(f64, f64)> = None;
    for i in 0..=STEPS {
        let a = lo + (hi - lo) * i as f64 / STEPS as f64;
        let cur = f(a).map(|v| (a, v));
        if let (Some((a0, v0)), Some((a1, v1))) = (prev, cur) {
            if v0 == 0.0 || v0.signum() != v1.signum() {
                let (mut l, mut r, mut fl) = (a0, a1, v0);
                for _ in 0..60 {
                    let m = 0.5 * (l + r);
                    let Some(fm) = f(m) else { break };
                    if fm.signum() == fl.signum() {
                        l = m;
                        fl = fm;
                    } else {
                        r = m;
                    }
                }
                let a = 0.5 * (l + r);
                if let Some((y, t, v, apex)) = at_x(p, a, tx) {
                    hits.push(Hit {
                        angle_deg: a.to_degrees(),
                        time_of_flight: t,
                        apex_height: apex,
                        impact_speed: v,
                        error: y - ty,
                    });
                }
            }
        }
        prev = cur;
    }
    hits
}

/// Closed-form drag-free solutions (degrees), low arc first.
pub fn analytic(speed: f64, g: f64, x: f64, y: f64) -> Option<(f64, f64)> {
    let v2 = speed * speed;
    let disc = v2 * v2 - g * (g * x * x + 2.0 * y * v2);
    if disc < 0.0 || x <= 0.0 {
        return None;
    }
    let s = disc.sqrt();
    Some((
        ((v2 - s) / (g * x)).atan().to_degrees(),
        ((v2 + s) / (g * x)).atan().to_degrees(),
    ))
}

/// Samples the full trajectory at `angle_deg` until it falls `floor` below the launcher.
pub fn trajectory(p: &Params, angle_deg: f64, end_x: f64, floor: f64) -> Vec<State> {
    let mut v = Vec::new();
    integrate(
        p,
        angle_deg.to_radians(),
        |s| v.push(*s),
        |_, b| b.x > end_x || b.y < floor,
    );
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(drag: f64) -> Params {
        Params {
            speed: 30.0,
            gravity: 9.81,
            drag,
            dt: 1e-3,
            max_time: 30.0,
        }
    }

    #[test]
    fn matches_closed_form_without_drag() {
        let hits = solve(&params(0.0), 50.0, 5.0);
        assert_eq!(hits.len(), 2);
        let (lo, hi) = analytic(30.0, 9.81, 50.0, 5.0).unwrap();
        assert!((hits[0].angle_deg - lo).abs() < 0.01, "{hits:?} vs {lo}");
        assert!((hits[1].angle_deg - hi).abs() < 0.01);
        assert!(hits[1].time_of_flight > hits[0].time_of_flight);
    }

    #[test]
    fn drag_needs_steeper_angle_and_limits_range() {
        let free = solve(&params(0.0), 50.0, 0.0);
        let draggy = solve(&params(0.01), 50.0, 0.0);
        assert!(draggy[0].angle_deg > free[0].angle_deg);
        assert!(solve(&params(0.05), 200.0, 0.0).is_empty());
        assert!(analytic(30.0, 9.81, 200.0, 0.0).is_none());
    }
}
