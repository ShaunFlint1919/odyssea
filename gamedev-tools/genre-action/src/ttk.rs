//! Shooter weapon time-to-kill / DPS calculator.
//!
//! Each weapon has base damage, a piecewise-linear damage falloff curve over
//! range, a headshot multiplier, fire rate, magazine and reload. Targets have
//! health plus armor that absorbs a fraction of each hit until depleted
//! (reduced by armor penetration). TTK is computed by stepping through the
//! discrete shot schedule (including reloads) using the expected damage per
//! shot for a given headshot rate and accuracy.

use crate::common::{GaError, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Weapon {
    pub name: String,
    pub damage: f64,
    pub rpm: f64,
    pub magazine: u32,
    pub reload_s: f64,
    #[serde(default = "one")]
    pub headshot_mult: f64,
    #[serde(default = "one_u")]
    pub pellets: u32,
    /// Fraction of armor absorption ignored (0..1).
    #[serde(default)]
    pub armor_pen: f64,
    /// (range in metres, damage multiplier) points, sorted by range.
    #[serde(default)]
    pub falloff: Vec<(f64, f64)>,
}

fn one() -> f64 {
    1.0
}
fn one_u() -> u32 {
    1
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
pub struct Target {
    pub health: f64,
    #[serde(default)]
    pub armor: f64,
    /// Fraction of each hit absorbed by armor while armor remains (0..1).
    #[serde(default)]
    pub armor_absorb: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Arsenal {
    pub target: Target,
    pub weapons: Vec<Weapon>,
}

impl Arsenal {
    pub fn validate(&self) -> Result<()> {
        if self.weapons.is_empty() {
            return Err(GaError::Invalid("no weapons".into()));
        }
        if self.target.health <= 0.0 || !(0.0..=1.0).contains(&self.target.armor_absorb) {
            return Err(GaError::Invalid(
                "target health must be > 0 and armor_absorb in [0,1]".into(),
            ));
        }
        for w in &self.weapons {
            if w.damage <= 0.0 || w.rpm <= 0.0 || w.magazine == 0 || w.reload_s < 0.0 {
                return Err(GaError::Invalid(format!(
                    "{}: damage, rpm, magazine must be > 0",
                    w.name
                )));
            }
            if w.falloff.windows(2).any(|p| p[1].0 <= p[0].0) {
                return Err(GaError::Invalid(format!(
                    "{}: falloff ranges must increase",
                    w.name
                )));
            }
        }
        Ok(())
    }
}

/// Damage multiplier at a range (clamped at the ends, linear in between).
pub fn falloff_at(curve: &[(f64, f64)], range: f64) -> f64 {
    match curve {
        [] => 1.0,
        [only] => only.1,
        _ => {
            if range <= curve[0].0 {
                return curve[0].1;
            }
            for p in curve.windows(2) {
                let ((r0, m0), (r1, m1)) = (p[0], p[1]);
                if range <= r1 {
                    return m0 + (m1 - m0) * (range - r0) / (r1 - r0);
                }
            }
            curve[curve.len() - 1].1
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Kill {
    pub shots: u32,
    pub ttk_s: f64,
    pub reloads: u32,
}

/// Expected damage of one trigger pull at range.
pub fn shot_damage(w: &Weapon, range: f64, headshot_rate: f64, accuracy: f64) -> f64 {
    let hs = headshot_rate.clamp(0.0, 1.0);
    w.damage
        * falloff_at(&w.falloff, range)
        * (hs * w.headshot_mult + (1.0 - hs))
        * w.pellets as f64
        * accuracy.clamp(0.0, 1.0)
}

/// Step through the shot schedule until the target dies.
pub fn time_to_kill(
    w: &Weapon,
    t: &Target,
    range: f64,
    headshot_rate: f64,
    accuracy: f64,
) -> Option<Kill> {
    let per_shot = shot_damage(w, range, headshot_rate, accuracy);
    if per_shot <= 0.0 {
        return None;
    }
    let interval = 60.0 / w.rpm;
    let absorb = t.armor_absorb * (1.0 - w.armor_pen.clamp(0.0, 1.0));
    let (mut hp, mut armor) = (t.health, t.armor);
    let (mut time, mut in_mag, mut reloads) = (0.0, w.magazine, 0u32);
    for shot in 1..=10_000u32 {
        if in_mag == 0 {
            time += w.reload_s;
            in_mag = w.magazine;
            reloads += 1;
        } else if shot > 1 {
            time += interval;
        }
        in_mag -= 1;
        let soaked = (per_shot * absorb).min(armor);
        armor -= soaked;
        hp -= per_shot - soaked;
        if hp <= 1e-9 {
            return Some(Kill {
                shots: shot,
                ttk_s: time,
                reloads,
            });
        }
    }
    None
}

/// Sustained DPS over a full magazine + reload cycle (ignores armor).
pub fn sustained_dps(w: &Weapon, range: f64, headshot_rate: f64, accuracy: f64) -> f64 {
    let mag_time = w.magazine as f64 * 60.0 / w.rpm;
    shot_damage(w, range, headshot_rate, accuracy) * w.magazine as f64 / (mag_time + w.reload_s)
}

#[derive(Debug, Clone, Serialize)]
pub struct Band {
    pub range: f64,
    pub ttk: Vec<(String, Option<f64>)>,
    pub best: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TtkReport {
    pub bands: Vec<Band>,
    pub wins: Vec<(String, usize)>,
    pub obsolete: Vec<(String, String)>,
    pub dominant: Option<String>,
    pub dps: Vec<(String, f64)>,
}

pub fn analyze(
    a: &Arsenal,
    ranges: &[f64],
    headshot_rate: f64,
    accuracy: f64,
    max_share: f64,
) -> TtkReport {
    let n = a.weapons.len();
    let mut table = vec![vec![f64::INFINITY; ranges.len()]; n];
    let mut bands = Vec::new();
    let mut wins = vec![0usize; n];
    for (bi, &r) in ranges.iter().enumerate() {
        let mut row = Vec::with_capacity(n);
        let mut best: Option<(usize, f64)> = None;
        for (wi, w) in a.weapons.iter().enumerate() {
            let k = time_to_kill(w, &a.target, r, headshot_rate, accuracy).map(|k| k.ttk_s);
            if let Some(t) = k {
                table[wi][bi] = t;
                if best.is_none_or(|(_, bt)| t < bt - 1e-9) {
                    best = Some((wi, t));
                }
            }
            row.push((w.name.clone(), k));
        }
        if let Some((wi, _)) = best {
            wins[wi] += 1;
        }
        bands.push(Band {
            range: r,
            ttk: row,
            best: best.map(|(wi, _)| a.weapons[wi].name.clone()),
        });
    }
    // Pareto check: weapon j is obsolete if some i is at least as fast in every
    // band and strictly faster in one.
    let mut obsolete = Vec::new();
    for j in 0..n {
        for i in 0..n {
            if i == j {
                continue;
            }
            let all_le = (0..ranges.len()).all(|b| table[i][b] <= table[j][b] + 1e-9);
            let some_lt = (0..ranges.len()).any(|b| table[i][b] < table[j][b] - 1e-9);
            if all_le && some_lt {
                obsolete.push((a.weapons[j].name.clone(), a.weapons[i].name.clone()));
                break;
            }
        }
    }
    let dominant = wins
        .iter()
        .enumerate()
        .find(|(_, &w)| ranges.len() > 1 && w as f64 / ranges.len() as f64 > max_share)
        .map(|(i, _)| a.weapons[i].name.clone());
    let mid = ranges.get(ranges.len() / 2).copied().unwrap_or(0.0);
    TtkReport {
        bands,
        wins: a.weapons.iter().map(|w| w.name.clone()).zip(wins).collect(),
        obsolete,
        dominant,
        dps: a
            .weapons
            .iter()
            .map(|w| {
                (
                    w.name.clone(),
                    sustained_dps(w, mid, headshot_rate, accuracy),
                )
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(name: &str, dmg: f64, rpm: f64, curve: Vec<(f64, f64)>) -> Weapon {
        Weapon {
            name: name.into(),
            damage: dmg,
            rpm,
            magazine: 30,
            reload_s: 2.0,
            headshot_mult: 2.0,
            pellets: 1,
            armor_pen: 0.0,
            falloff: curve,
        }
    }

    #[test]
    fn falloff_interpolates() {
        let c = vec![(10.0, 1.0), (30.0, 0.5)];
        assert_eq!(falloff_at(&c, 5.0), 1.0);
        assert!((falloff_at(&c, 20.0) - 0.75).abs() < 1e-9);
        assert_eq!(falloff_at(&c, 99.0), 0.5);
    }

    #[test]
    fn ttk_counts_shots_and_reload() {
        let t = Target {
            health: 100.0,
            armor: 0.0,
            armor_absorb: 0.0,
        };
        let mut g = w("g", 25.0, 600.0, vec![]);
        let k = time_to_kill(&g, &t, 10.0, 0.0, 1.0).unwrap();
        assert_eq!(k.shots, 4);
        assert!((k.ttk_s - 0.3).abs() < 1e-9);
        g.magazine = 2;
        let k = time_to_kill(&g, &t, 10.0, 0.0, 1.0).unwrap();
        assert_eq!(k.reloads, 1);
        assert!((k.ttk_s - (0.1 + 2.0 + 0.1)).abs() < 1e-9);
    }

    #[test]
    fn armor_slows_kill() {
        let g = w("g", 25.0, 600.0, vec![]);
        let bare = Target {
            health: 100.0,
            armor: 0.0,
            armor_absorb: 0.0,
        };
        let armored = Target {
            health: 100.0,
            armor: 50.0,
            armor_absorb: 0.5,
        };
        assert!(
            time_to_kill(&g, &armored, 0.0, 0.0, 1.0).unwrap().shots
                > time_to_kill(&g, &bare, 0.0, 0.0, 1.0).unwrap().shots
        );
    }

    #[test]
    fn detects_obsolete_and_dominant() {
        let a = Arsenal {
            target: Target {
                health: 100.0,
                armor: 0.0,
                armor_absorb: 0.0,
            },
            weapons: vec![
                w("strong", 30.0, 700.0, vec![]),
                w("weak", 20.0, 600.0, vec![]),
            ],
        };
        let r = analyze(&a, &[5.0, 20.0, 50.0], 0.0, 1.0, 0.5);
        assert_eq!(r.obsolete, vec![("weak".to_string(), "strong".to_string())]);
        assert_eq!(r.dominant.as_deref(), Some("strong"));
    }
}
