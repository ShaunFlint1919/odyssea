//! Tower defense wave balancer.
//!
//! Measures how much of a polyline path each build slot covers for each tower
//! type, then plays the waves in order: before each wave a greedy builder
//! spends the available gold on the best damage-per-gold placement, and an
//! analytic model predicts leaks:
//!
//! * per-enemy damage  = Σ dps · covered_length / speed
//! * tower capacity    = dps · busy time, busy = c/v + (n-1)·min(spacing, c/v)
//!
//! If a single enemy cannot be killed in one pass, everything leaks; otherwise
//! leaks come from total HP exceeding total capacity. Waves that leak more than
//! allowed with all gold spent are reported as impossible.

use crate::common::{GsError, GsResult};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct TdConfig {
    pub name: String,
    pub start_gold: f64,
    pub lives: i64,
    #[serde(default)]
    pub allowed_leaks: u32,
    pub path: Vec<[f64; 2]>,
    pub slots: Vec<[f64; 2]>,
    pub towers: Vec<TowerDef>,
    pub waves: Vec<Wave>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TowerDef {
    pub name: String,
    pub cost: f64,
    pub dps: f64,
    pub range: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Wave {
    pub count: u32,
    pub hp: f64,
    pub speed: f64,
    /// Seconds between spawns.
    pub spacing: f64,
    pub reward: f64,
    #[serde(default)]
    pub bonus: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct WaveResult {
    pub wave: usize,
    pub gold_before: f64,
    pub towers_built: Vec<String>,
    pub per_enemy_damage: f64,
    pub enemy_hp: f64,
    pub capacity: f64,
    pub total_hp: f64,
    pub required_dps: f64,
    pub placed_dps: f64,
    pub leaks: u32,
    pub lives_after: i64,
    pub verdict: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TdReport {
    pub name: String,
    pub path_length: f64,
    pub waves: Vec<WaveResult>,
    pub failures: Vec<String>,
    pub pass: bool,
}

pub fn path_length(path: &[[f64; 2]]) -> f64 {
    path.windows(2)
        .map(|w| ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt())
        .sum()
}

/// Length of the path inside a circle, by fine sampling (step 0.02 units).
pub fn coverage(path: &[[f64; 2]], c: [f64; 2], r: f64) -> f64 {
    let step = 0.02;
    let mut covered = 0.0;
    for w in path.windows(2) {
        let (dx, dy) = (w[1][0] - w[0][0], w[1][1] - w[0][1]);
        let len = (dx * dx + dy * dy).sqrt();
        let n = (len / step).ceil().max(1.0) as usize;
        let seg = len / n as f64;
        for k in 0..n {
            let t = (k as f64 + 0.5) / n as f64;
            let (x, y) = (w[0][0] + dx * t, w[0][1] + dy * t);
            if (x - c[0]).powi(2) + (y - c[1]).powi(2) <= r * r {
                covered += seg;
            }
        }
    }
    covered
}

pub fn analyze(cfg: &TdConfig) -> GsResult<TdReport> {
    if cfg.path.len() < 2 {
        return Err(GsError::Invalid("path needs at least 2 points".into()));
    }
    if cfg.towers.is_empty() || cfg.slots.is_empty() {
        return Err(GsError::Invalid(
            "need at least one tower type and slot".into(),
        ));
    }
    if cfg.waves.iter().any(|w| w.speed <= 0.0 || w.count == 0) {
        return Err(GsError::Invalid(
            "every wave needs count > 0 and speed > 0".into(),
        ));
    }
    let len = path_length(&cfg.path);
    // cov[slot][tower]
    let cov: Vec<Vec<f64>> = cfg
        .slots
        .iter()
        .map(|s| {
            cfg.towers
                .iter()
                .map(|t| coverage(&cfg.path, *s, t.range))
                .collect()
        })
        .collect();
    let mut placed: Vec<Option<usize>> = vec![None; cfg.slots.len()];
    let mut gold = cfg.start_gold;
    let mut lives = cfg.lives;
    let mut waves = Vec::new();
    let mut failures = Vec::new();
    for (wi, w) in cfg.waves.iter().enumerate() {
        let gold_before = gold;
        let mut built = Vec::new();
        loop {
            let mut best: Option<(usize, usize, f64)> = None;
            for (s, p) in placed.iter().enumerate() {
                if p.is_some() {
                    continue;
                }
                for (t, td) in cfg.towers.iter().enumerate() {
                    if td.cost > gold || cov[s][t] <= 0.0 {
                        continue;
                    }
                    let value = td.dps * cov[s][t] / td.cost.max(1e-9);
                    if best.map(|b| value > b.2).unwrap_or(true) {
                        best = Some((s, t, value));
                    }
                }
            }
            let Some((s, t, _)) = best else { break };
            placed[s] = Some(t);
            gold -= cfg.towers[t].cost;
            built.push(format!(
                "{}@({},{})",
                cfg.towers[t].name, cfg.slots[s][0], cfg.slots[s][1]
            ));
        }
        let (mut per_enemy, mut capacity, mut placed_dps) = (0.0, 0.0, 0.0);
        for (s, p) in placed.iter().enumerate() {
            if let Some(t) = *p {
                let td = &cfg.towers[t];
                let dwell = cov[s][t] / w.speed;
                per_enemy += td.dps * dwell;
                let busy = dwell + (w.count as f64 - 1.0) * w.spacing.min(dwell);
                capacity += td.dps * busy;
                placed_dps += td.dps;
            }
        }
        let total_hp = w.hp * w.count as f64;
        let leaks = if per_enemy + 1e-9 < w.hp {
            w.count
        } else {
            (((total_hp - capacity) / w.hp).ceil().max(0.0) as u32).min(w.count)
        };
        let window = len / w.speed + (w.count as f64 - 1.0) * w.spacing;
        let required_dps = total_hp / window.max(1e-9);
        lives -= leaks as i64;
        gold += (w.count - leaks) as f64 * w.reward + w.bonus;
        let verdict = if lives <= 0 {
            failures.push(format!(
                "wave {}: lives exhausted ({} leaks)",
                wi + 1,
                leaks
            ));
            "game over"
        } else if leaks > cfg.allowed_leaks {
            failures.push(format!(
                "wave {}: {} leaks > {} allowed even with all gold spent",
                wi + 1,
                leaks,
                cfg.allowed_leaks
            ));
            "impossible"
        } else if per_enemy > 3.0 * w.hp && capacity > 2.0 * total_hp {
            "trivial"
        } else {
            "ok"
        };
        waves.push(WaveResult {
            wave: wi + 1,
            gold_before,
            towers_built: built,
            per_enemy_damage: per_enemy,
            enemy_hp: w.hp,
            capacity,
            total_hp,
            required_dps,
            placed_dps,
            leaks,
            lives_after: lives,
            verdict: verdict.into(),
        });
        if lives <= 0 {
            break;
        }
    }
    Ok(TdReport {
        name: cfg.name.clone(),
        path_length: len,
        waves,
        pass: failures.is_empty(),
        failures,
    })
}

pub fn render(r: &TdReport) -> String {
    let mut s = format!(
        "'{}': path length {:.1}\n wave  gold  per-enemy/hp   capacity/total   req-dps placed-dps leaks lives verdict\n",
        r.name, r.path_length
    );
    for w in &r.waves {
        s += &format!(
            " {:>4} {:>5.0} {:>7.0}/{:<6.0} {:>8.0}/{:<8.0} {:>8.1} {:>10.1} {:>5} {:>5} {}\n",
            w.wave,
            w.gold_before,
            w.per_enemy_damage,
            w.enemy_hp,
            w.capacity,
            w.total_hp,
            w.required_dps,
            w.placed_dps,
            w.leaks,
            w.lives_after,
            w.verdict
        );
        if !w.towers_built.is_empty() {
            s += &format!("        built: {}\n", w.towers_built.join(", "));
        }
    }
    for f in &r.failures {
        s += &format!("FAIL: {f}\n");
    }
    s += if r.pass {
        "RESULT: pass\n"
    } else {
        "RESULT: fail\n"
    };
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_of_straight_path() {
        let path = [[0.0, 0.0], [10.0, 0.0]];
        let c = coverage(&path, [5.0, 0.0], 2.0);
        assert!((c - 4.0).abs() < 0.05, "{c}");
        assert_eq!(coverage(&path, [5.0, 10.0], 2.0), 0.0);
        assert!((path_length(&path) - 10.0).abs() < 1e-12);
    }

    fn cfg(hp: f64) -> TdConfig {
        TdConfig {
            name: "t".into(),
            start_gold: 100.0,
            lives: 10,
            allowed_leaks: 0,
            path: vec![[0.0, 0.0], [20.0, 0.0]],
            slots: vec![[5.0, 1.0], [15.0, 1.0]],
            towers: vec![TowerDef {
                name: "bolt".into(),
                cost: 50.0,
                dps: 10.0,
                range: 3.0,
            }],
            waves: vec![Wave {
                count: 5,
                hp,
                speed: 1.0,
                spacing: 1.0,
                reward: 5.0,
                bonus: 0.0,
            }],
        }
    }

    #[test]
    fn easy_wave_passes_and_tanky_wave_leaks() {
        let ok = analyze(&cfg(30.0)).unwrap();
        assert!(ok.pass, "{:?}", ok.failures);
        assert_eq!(ok.waves[0].leaks, 0);
        let bad = analyze(&cfg(1000.0)).unwrap();
        assert!(!bad.pass);
        assert_eq!(bad.waves[0].leaks, 5);
    }
}
