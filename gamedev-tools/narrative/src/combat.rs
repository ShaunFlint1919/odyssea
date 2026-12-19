//! RPG combat calculator: expected damage per round, effective HP, turns-to-kill
//! matrices and a seeded Monte-Carlo party-vs-enemies encounter simulation.

use crate::common::{Diag, Locator, Rng};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, Deserialize)]
pub struct Formula {
    /// Physical mitigation = k / (k + armor).
    #[serde(default = "d_k")]
    pub armor_k: f64,
    /// Damage roll is atk * (1 ± variance).
    #[serde(default = "d_var")]
    pub variance: f64,
    /// Minimum hit chance after evasion.
    #[serde(default = "d_minhit")]
    pub min_hit: f64,
}
fn d_k() -> f64 {
    100.0
}
fn d_var() -> f64 {
    0.1
}
fn d_minhit() -> f64 {
    0.05
}
impl Default for Formula {
    fn default() -> Self {
        Formula {
            armor_k: d_k(),
            variance: d_var(),
            min_hit: d_minhit(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Unit {
    pub id: String,
    pub hp: f64,
    pub atk: f64,
    #[serde(default)]
    pub armor: f64,
    #[serde(default = "d_speed")]
    pub speed: f64,
    #[serde(default = "d_type")]
    pub damage_type: String,
    #[serde(default)]
    pub resist: BTreeMap<String, f64>,
    #[serde(default = "d_crit")]
    pub crit_chance: f64,
    #[serde(default = "d_mult")]
    pub crit_mult: f64,
    #[serde(default = "d_acc")]
    pub accuracy: f64,
    #[serde(default)]
    pub evasion: f64,
    /// If > 0 the unit heals the most wounded ally below 50% HP instead of attacking.
    #[serde(default)]
    pub heal: f64,
}
fn d_speed() -> f64 {
    10.0
}
fn d_type() -> String {
    "physical".into()
}
fn d_crit() -> f64 {
    0.05
}
fn d_mult() -> f64 {
    1.5
}
fn d_acc() -> f64 {
    0.95
}

#[derive(Debug, Clone, Deserialize)]
pub struct Encounter {
    pub name: String,
    pub party: Vec<String>,
    pub enemies: Vec<String>,
    #[serde(default = "d_trials")]
    pub trials: u32,
    #[serde(default = "d_seed")]
    pub seed: u64,
    #[serde(default = "d_rounds")]
    pub max_rounds: u32,
    /// Acceptable party win-rate band, e.g. [0.6, 0.9].
    pub target_winrate: Option<[f64; 2]>,
}
fn d_trials() -> u32 {
    1000
}
fn d_seed() -> u64 {
    1
}
fn d_rounds() -> u32 {
    50
}

#[derive(Debug, Clone, Deserialize)]
pub struct CombatFile {
    #[serde(default)]
    pub formula: Formula,
    #[serde(default, rename = "unit")]
    pub units: Vec<Unit>,
    #[serde(default, rename = "encounter")]
    pub encounters: Vec<Encounter>,
}

pub fn mitigation(f: &Formula, att: &Unit, def: &Unit) -> f64 {
    let phys = if att.damage_type == "physical" {
        f.armor_k / (f.armor_k + def.armor.max(0.0))
    } else {
        1.0
    };
    let res = def.resist.get(&att.damage_type).copied().unwrap_or(0.0);
    phys * (1.0 - res).clamp(0.0, 2.0)
}

pub fn hit_chance(f: &Formula, att: &Unit, def: &Unit) -> f64 {
    (att.accuracy - def.evasion).clamp(f.min_hit, 1.0)
}

/// Expected damage dealt by one attack of `att` on `def`.
pub fn expected_damage(f: &Formula, att: &Unit, def: &Unit) -> f64 {
    att.atk
        * mitigation(f, att, def)
        * hit_chance(f, att, def)
        * (1.0 + att.crit_chance * (att.crit_mult - 1.0))
}

/// Effective HP of `def` against `att`'s damage type and accuracy.
pub fn effective_hp(f: &Formula, att: &Unit, def: &Unit) -> f64 {
    let m = mitigation(f, att, def) * hit_chance(f, att, def);
    if m <= 0.0 {
        f64::INFINITY
    } else {
        def.hp / m
    }
}

pub fn turns_to_kill(f: &Formula, att: &Unit, def: &Unit) -> Option<u32> {
    let e = expected_damage(f, att, def);
    (e > 0.0).then(|| (def.hp / e).ceil() as u32)
}

#[derive(Debug, Clone, Serialize)]
pub struct Matchup {
    pub attacker: String,
    pub defender: String,
    pub dmg_per_round: f64,
    pub ehp: f64,
    pub turns_to_kill: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EncounterResult {
    pub name: String,
    pub trials: u32,
    pub wins: u32,
    pub losses: u32,
    pub draws: u32,
    pub win_rate: f64,
    pub avg_rounds: f64,
    pub avg_survivors_on_win: f64,
    pub death_rate: BTreeMap<String, f64>,
    pub matchups: Vec<Matchup>,
}

enum Fight {
    Win(u32, usize),
    Loss(u32),
    Draw,
}

/// One encounter prepared for many trials: fighters in party-then-enemy
/// order, the turn order, and the (attacker, defender) mitigation and hit
/// chances, which depend only on the units. Each value is computed by the
/// same functions as before, so every trial is bit-identical; only the
/// per-trial allocations and string-keyed lookups are gone.
struct Arena<'a> {
    units: Vec<&'a Unit>,
    party: Vec<bool>,
    order: Vec<usize>,
    /// `[attacker * n + defender]`
    mit: Vec<f64>,
    hit: Vec<f64>,
    hp: Vec<f64>,
    foes: Vec<usize>,
}

impl<'a> Arena<'a> {
    fn new(f: &Formula, party: &[&'a Unit], enemies: &[&'a Unit]) -> Self {
        let units: Vec<&Unit> = party.iter().chain(enemies).copied().collect();
        let n = units.len();
        let party_flags: Vec<bool> = (0..n).map(|i| i < party.len()).collect();
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|&a, &b| {
            units[b]
                .speed
                .total_cmp(&units[a].speed)
                .then_with(|| units[a].id.cmp(&units[b].id))
                .then(a.cmp(&b))
        });
        let mut mit = Vec::with_capacity(n * n);
        let mut hit = Vec::with_capacity(n * n);
        for a in &units {
            for d in &units {
                mit.push(mitigation(f, a, d));
                hit.push(hit_chance(f, a, d));
            }
        }
        Arena {
            units,
            party: party_flags,
            order,
            mit,
            hit,
            hp: Vec::with_capacity(n),
            foes: Vec::with_capacity(n),
        }
    }

    fn fight(&mut self, f: &Formula, max_rounds: u32, rng: &mut Rng, deaths: &mut [u32]) -> Fight {
        let n = self.units.len();
        let units = &self.units;
        let party = &self.party;
        let hp = &mut self.hp;
        let foes = &mut self.foes;
        hp.clear();
        hp.extend(units.iter().map(|u| u.hp));
        for round in 1..=max_rounds {
            for &a in &self.order {
                if hp[a] <= 0.0 {
                    continue;
                }
                let side = party[a];
                let actor = units[a];
                if actor.heal > 0.0 {
                    let wounded = (0..n)
                        .filter(|&i| party[i] == side && hp[i] > 0.0 && hp[i] < 0.5 * units[i].hp)
                        .min_by(|&x, &y| (hp[x] / units[x].hp).total_cmp(&(hp[y] / units[y].hp)));
                    if let Some(w) = wounded {
                        hp[w] = (hp[w] + actor.heal).min(units[w].hp);
                        continue;
                    }
                }
                foes.clear();
                foes.extend((0..n).filter(|&i| party[i] != side && hp[i] > 0.0));
                if foes.is_empty() {
                    break;
                }
                // Party focuses the weakest enemy; enemies pick a random party member.
                let t = if side {
                    *foes
                        .iter()
                        .min_by(|&&x, &&y| hp[x].total_cmp(&hp[y]))
                        .unwrap_or(&foes[0])
                } else {
                    foes[rng.below(foes.len())]
                };
                if rng.next_f64() >= self.hit[a * n + t] {
                    continue;
                }
                let roll = 1.0 + f.variance * (2.0 * rng.next_f64() - 1.0);
                let crit = if rng.next_f64() < actor.crit_chance {
                    actor.crit_mult
                } else {
                    1.0
                };
                hp[t] -= actor.atk * self.mit[a * n + t] * roll * crit;
            }
            let party_alive = (0..n).filter(|&i| party[i] && hp[i] > 0.0).count();
            let enemies_alive = (0..n).filter(|&i| !party[i] && hp[i] > 0.0).count();
            if party_alive == 0 || enemies_alive == 0 {
                for i in (0..n).filter(|&i| party[i]) {
                    if hp[i] <= 0.0 {
                        deaths[i] += 1;
                    }
                }
                return if enemies_alive == 0 {
                    Fight::Win(round, party_alive)
                } else {
                    Fight::Loss(round)
                };
            }
        }
        Fight::Draw
    }
}

/// Validate the file and simulate every encounter.
pub fn run(cf: &CombatFile, file: &str, text: &str) -> (Vec<EncounterResult>, Vec<Diag>) {
    let mut d = Vec::new();
    let loc = Locator::new(text);
    let units: HashMap<&str, &Unit> = cf.units.iter().map(|u| (u.id.as_str(), u)).collect();
    for u in &cf.units {
        let line = loc.find("id", &u.id);
        if u.hp <= 0.0 || u.atk < 0.0 || u.speed <= 0.0 {
            d.push(
                Diag::error(
                    "B001",
                    format!("unit '{}' needs hp > 0, atk >= 0, speed > 0", u.id),
                )
                .at(file, line),
            );
        }
        if !(0.0..=1.0).contains(&u.crit_chance) || u.crit_mult < 1.0 {
            d.push(
                Diag::error(
                    "B002",
                    format!(
                        "unit '{}' crit_chance must be 0..1 and crit_mult >= 1",
                        u.id
                    ),
                )
                .at(file, line),
            );
        }
    }
    let mut results = Vec::new();
    for e in &cf.encounters {
        let line = loc.find("name", &e.name);
        let resolve = |ids: &[String], d: &mut Vec<Diag>| -> Vec<&Unit> {
            ids.iter()
                .filter_map(|id| {
                    let u = units.get(id.as_str()).copied();
                    if u.is_none() {
                        d.push(
                            Diag::error(
                                "B003",
                                format!("encounter '{}' references unknown unit '{id}'", e.name),
                            )
                            .at(file, line),
                        );
                    }
                    u
                })
                .collect()
        };
        let party = resolve(&e.party, &mut d);
        let enemies = resolve(&e.enemies, &mut d);
        if party.is_empty() || enemies.is_empty() || e.trials == 0 {
            d.push(
                Diag::error(
                    "B004",
                    format!("encounter '{}' needs both sides and trials > 0", e.name),
                )
                .at(file, line),
            );
            continue;
        }
        let mut matchups = Vec::new();
        for (a, b) in party
            .iter()
            .flat_map(|p| enemies.iter().map(move |x| (*p, *x)))
            .chain(
                enemies
                    .iter()
                    .flat_map(|x| party.iter().map(move |p| (*x, *p))),
            )
        {
            if matchups
                .iter()
                .any(|m: &Matchup| m.attacker == a.id && m.defender == b.id)
            {
                continue;
            }
            matchups.push(Matchup {
                attacker: a.id.clone(),
                defender: b.id.clone(),
                dmg_per_round: expected_damage(&cf.formula, a, b),
                ehp: effective_hp(&cf.formula, a, b),
                turns_to_kill: turns_to_kill(&cf.formula, a, b),
            });
        }
        let mut rng = Rng::new(e.seed);
        let (mut wins, mut losses, mut draws, mut rounds, mut survivors) = (0, 0, 0, 0u64, 0u64);
        let mut deaths = vec![0u32; party.len() + enemies.len()];
        let mut arena = Arena::new(&cf.formula, &party, &enemies);
        for _ in 0..e.trials {
            match arena.fight(&cf.formula, e.max_rounds, &mut rng, &mut deaths) {
                Fight::Win(r, s) => {
                    wins += 1;
                    rounds += r as u64;
                    survivors += s as u64;
                }
                Fight::Loss(r) => {
                    losses += 1;
                    rounds += r as u64;
                }
                Fight::Draw => {
                    draws += 1;
                    rounds += e.max_rounds as u64;
                }
            }
        }
        let t = e.trials as f64;
        let win_rate = wins as f64 / t;
        let mut death_rate = BTreeMap::new();
        for (i, u) in party.iter().enumerate() {
            *death_rate.entry(u.id.clone()).or_insert(0.0) += deaths[i] as f64 / t;
        }
        if let Some([lo, hi]) = e.target_winrate {
            if win_rate < lo || win_rate > hi {
                d.push(
                    Diag::error(
                        "B005",
                        format!(
                            "encounter '{}' win rate {:.1}% outside target {:.0}%..{:.0}%",
                            e.name,
                            win_rate * 100.0,
                            lo * 100.0,
                            hi * 100.0
                        ),
                    )
                    .at(file, line),
                );
            }
        }
        results.push(EncounterResult {
            name: e.name.clone(),
            trials: e.trials,
            wins,
            losses,
            draws,
            win_rate,
            avg_rounds: rounds as f64 / t,
            avg_survivors_on_win: if wins > 0 {
                survivors as f64 / wins as f64
            } else {
                0.0
            },
            death_rate,
            matchups,
        });
    }
    (results, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(id: &str, hp: f64, atk: f64, armor: f64) -> Unit {
        toml::from_str(&format!("id = \"{id}\"\nhp = {hp:.1}\natk = {atk:.1}\narmor = {armor:.1}\naccuracy = 1.0\ncrit_chance = 0.0\n")).unwrap()
    }

    #[test]
    fn formulas() {
        let f = Formula::default();
        let a = unit("a", 100.0, 50.0, 0.0);
        let b = unit("b", 200.0, 10.0, 100.0);
        assert!((mitigation(&f, &a, &b) - 0.5).abs() < 1e-9);
        assert!((expected_damage(&f, &a, &b) - 25.0).abs() < 1e-9);
        assert_eq!(turns_to_kill(&f, &a, &b), Some(8));
        assert!((effective_hp(&f, &a, &b) - 400.0).abs() < 1e-9);
        let mut mage = unit("m", 50.0, 40.0, 0.0);
        mage.damage_type = "frost".into();
        let mut b2 = b.clone();
        b2.resist.insert("frost".into(), 0.25);
        assert!((expected_damage(&f, &mage, &b2) - 30.0).abs() < 1e-9);
    }

    #[test]
    fn simulation_is_seeded_and_lopsided_fights_resolve() {
        let cf = CombatFile {
            formula: Formula::default(),
            units: vec![unit("hero", 500.0, 80.0, 50.0), unit("rat", 30.0, 5.0, 0.0)],
            encounters: vec![Encounter {
                name: "rats".into(),
                party: vec!["hero".into()],
                enemies: vec!["rat".into(), "rat".into()],
                trials: 200,
                seed: 9,
                max_rounds: 20,
                target_winrate: Some([0.95, 1.0]),
            }],
        };
        let (r1, d) = run(&cf, "c.toml", "");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(r1[0].wins, 200);
        let (r2, _) = run(&cf, "c.toml", "");
        assert_eq!(r1[0].avg_rounds, r2[0].avg_rounds);
        let mut bad = cf.clone();
        bad.encounters[0].enemies.push("dragon".into());
        let (_, d) = run(&bad, "c.toml", "");
        assert_eq!(d[0].code, "B003");
    }
}
