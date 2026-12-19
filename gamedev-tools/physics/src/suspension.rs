//! Spring/damper tuning: (mass, natural frequency, damping ratio) -> (k, c);
//! step-response simulation with overshoot / rise / settling metrics; and a
//! stability check of the semi-implicit Euler integrator at the game timestep.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Tuning {
    pub stiffness: f64,
    pub damping: f64,
    pub critical_damping: f64,
}

/// k = m (2 pi f)^2, c = 2 zeta sqrt(k m).
pub fn tune(mass: f64, freq_hz: f64, zeta: f64) -> Tuning {
    let w = 2.0 * std::f64::consts::PI * freq_hz;
    let k = mass * w * w;
    let cc = 2.0 * (k * mass).sqrt();
    Tuning {
        stiffness: k,
        damping: zeta * cc,
        critical_damping: cc,
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct StepMetrics {
    pub peak: f64,
    pub overshoot_pct: f64,
    pub peak_time: f64,
    pub rise_time: Option<f64>,
    pub settling_time: Option<f64>,
}

/// Unit step response of m x'' = -k (x - 1) - c x' from rest, integrated with RK4.
pub fn step_response(m: f64, k: f64, c: f64, dt: f64, duration: f64, band: f64) -> StepMetrics {
    let f = |x: f64, v: f64| (-k * (x - 1.0) - c * v) / m;
    let (mut x, mut v, mut t) = (0.0f64, 0.0f64, 0.0f64);
    let (mut peak, mut peak_t) = (0.0f64, 0.0);
    let (mut t10, mut t90) = (None, None);
    let mut last_outside = 0.0;
    let steps = (duration / dt).ceil() as usize;
    for _ in 0..steps {
        let a1 = f(x, v);
        let (x2, v2) = (x + 0.5 * dt * v, v + 0.5 * dt * a1);
        let a2 = f(x2, v2);
        let (x3, v3) = (x + 0.5 * dt * v2, v + 0.5 * dt * a2);
        let a3 = f(x3, v3);
        let (x4, v4) = (x + dt * v3, v + dt * a3);
        let a4 = f(x4, v4);
        x += dt / 6.0 * (v + 2.0 * v2 + 2.0 * v3 + v4);
        v += dt / 6.0 * (a1 + 2.0 * a2 + 2.0 * a3 + a4);
        t += dt;
        if x > peak {
            peak = x;
            peak_t = t;
        }
        if t10.is_none() && x >= 0.1 {
            t10 = Some(t);
        }
        if t90.is_none() && x >= 0.9 {
            t90 = Some(t);
        }
        if (x - 1.0).abs() > band {
            last_outside = t;
        }
    }
    let settled = (x - 1.0).abs() <= band && last_outside < duration - dt;
    StepMetrics {
        peak,
        overshoot_pct: ((peak - 1.0) * 100.0).max(0.0),
        peak_time: peak_t,
        rise_time: t10.zip(t90).map(|(a, b)| b - a),
        settling_time: settled.then_some(last_outside),
    }
}

/// Theoretical percent overshoot of an underdamped second-order system.
pub fn analytic_overshoot(zeta: f64) -> f64 {
    if zeta >= 1.0 {
        0.0
    } else {
        100.0 * (-zeta * std::f64::consts::PI / (1.0 - zeta * zeta).sqrt()).exp()
    }
}

/// Spectral radius of the semi-implicit Euler update matrix for the damped spring
/// at step `dt` (< 1 means the integrator is stable).
pub fn semi_implicit_radius(m: f64, k: f64, c: f64, dt: f64) -> f64 {
    let a = 1.0 - c * dt / m;
    let b = k * dt / m;
    // state (x, v): v' = a v - b x ; x' = x + dt v'
    let m11 = 1.0 - b * dt;
    let m12 = dt * a;
    let m21 = -b;
    let m22 = a;
    let tr = m11 + m22;
    let det = m11 * m22 - m12 * m21;
    let disc = tr * tr / 4.0 - det;
    if disc < 0.0 {
        det.abs().sqrt()
    } else {
        let s = disc.sqrt();
        (tr / 2.0 + s).abs().max((tr / 2.0 - s).abs())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Corner {
    pub name: String,
    /// sprung mass carried by this corner (kg)
    pub mass: f64,
    /// natural frequency (Hz)
    pub frequency: f64,
    pub damping_ratio: f64,
    /// percent
    #[serde(default)]
    pub max_overshoot: Option<f64>,
    /// seconds
    #[serde(default)]
    pub max_settle: Option<f64>,
}

fn sixty() -> f64 {
    1.0 / 60.0
}

#[derive(Debug, Clone, Deserialize)]
pub struct SuspensionFile {
    #[serde(default = "sixty")]
    pub game_dt: f64,
    #[serde(rename = "corner")]
    pub corners: Vec<Corner>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CornerReport {
    pub name: String,
    pub tuning: Tuning,
    pub response: StepMetrics,
    pub analytic_overshoot_pct: f64,
    pub game_dt_radius: f64,
    pub failures: Vec<String>,
}

pub fn evaluate(c: &Corner, game_dt: f64) -> CornerReport {
    let tuning = tune(c.mass, c.frequency, c.damping_ratio);
    let period = 1.0 / c.frequency.max(1e-6);
    let dt = (period / 2000.0).min(1e-3);
    let response = step_response(
        c.mass,
        tuning.stiffness,
        tuning.damping,
        dt,
        period * 20.0,
        0.02,
    );
    let radius = semi_implicit_radius(c.mass, tuning.stiffness, tuning.damping, game_dt);
    let mut failures = Vec::new();
    if let Some(lim) = c.max_overshoot {
        if response.overshoot_pct > lim {
            failures.push(format!("overshoot {:.2}% > {lim}%", response.overshoot_pct));
        }
    }
    if let Some(lim) = c.max_settle {
        match response.settling_time {
            Some(t) if t <= lim => {}
            Some(t) => failures.push(format!("settling time {t:.3}s > {lim}s")),
            None => failures.push("never settles within 2%".into()),
        }
    }
    if radius >= 1.0 {
        failures.push(format!(
            "unstable at game dt {game_dt:.5}s (spectral radius {radius:.3}); raise substeps or soften"
        ));
    }
    CornerReport {
        name: c.name.clone(),
        tuning,
        response,
        analytic_overshoot_pct: analytic_overshoot(c.damping_ratio),
        game_dt_radius: radius,
        failures,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tuning_and_overshoot_match_theory() {
        let t = tune(300.0, 1.5, 0.3);
        assert!((t.stiffness - 300.0 * (3.0 * std::f64::consts::PI).powi(2)).abs() < 1e-6);
        let r = step_response(300.0, t.stiffness, t.damping, 1e-4, 10.0, 0.02);
        assert!(
            (r.overshoot_pct - analytic_overshoot(0.3)).abs() < 0.1,
            "{r:?}"
        );
        assert!(r.settling_time.is_some());
    }

    #[test]
    fn critical_damping_has_no_overshoot_and_stiff_spring_is_unstable() {
        let t = tune(1.0, 2.0, 1.0);
        let r = step_response(1.0, t.stiffness, t.damping, 1e-4, 5.0, 0.02);
        assert!(r.overshoot_pct < 1e-6);
        assert!(semi_implicit_radius(1.0, t.stiffness, t.damping, 1.0 / 60.0) < 1.0);
        let stiff = tune(1.0, 30.0, 0.1);
        assert!(semi_implicit_radius(1.0, stiff.stiffness, stiff.damping, 1.0 / 60.0) > 1.0);
    }
}
