//! Roguelike run simulator.
//!
//! Simulates seeded runs through floors of rooms (combat, treasure, rest,
//! end-of-floor boss) with scaling enemies and a weighted item pool, then
//! reports win rate, death-floor histogram and per-item win-rate lift so
//! overpowered (or useless) items stand out.

use crate::common::{GsError, GsResult, Rng};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct RunConfig {
    pub name: String,
    pub floors: u32,
    pub rooms_per_floor: u32,
    pub combat_chance: f64,
    pub item_chance: f64,
    /// Heal on rest rooms, fraction of max HP.
    pub rest_heal: f64,
    /// Heal between floors, fraction of max HP.
    pub floor_heal: f64,
    /// Final room of each floor is a boss with stats multiplied by this.
    pub boss_mult: f64,
    pub min_win_rate: f64,
    pub max_win_rate: f64,
    /// Fail if an item's win-rate lift over the median item exceeds this.
    pub max_item_lift: f64,
    pub player: Fighter,
    pub enemy: EnemyScaling,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Fighter {
    pub hp: f64,
    pub atk: f64,
    #[serde(default)]
    pub def: f64,
    #[serde(default)]
    pub crit: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EnemyScaling {
    pub hp: f64,
    pub atk: f64,
    #[serde(default)]
    pub def: f64,
    pub hp_growth: f64,
    pub atk_growth: f64,
    #[serde(default)]
    pub def_per_floor: f64,
    /// Damage roll is atk * (1 ± variance).
    #[serde(default = "d_var")]
    pub variance: f64,
}
fn d_var() -> f64 {
    0.2
}

#[derive(Debug, Clone, Deserialize)]
pub struct Item {
    pub name: String,
    #[serde(default = "d_w")]
    pub weight: f64,
    #[serde(default)]
    pub atk: f64,
    #[serde(default)]
    pub def: f64,
    #[serde(default)]
    pub max_hp: f64,
    #[serde(default)]
    pub heal: f64,
    #[serde(default)]
    pub crit: f64,
    #[serde(default)]
    pub lifesteal: f64,
}
fn d_w() -> f64 {
    1.0
}

#[derive(Debug, Clone, Copy, Default)]
pub struct RunResult {
    pub won: bool,
    /// 1-based floor of death (0 if won).
    pub death_floor: u32,
    pub items: u64,
}

#[derive(Debug, Clone, Copy)]
struct Hero {
    hp: f64,
    max_hp: f64,
    atk: f64,
    def: f64,
    crit: f64,
    lifesteal: f64,
}

fn hit(rng: &mut Rng, atk: f64, def: f64, var: f64, crit: f64) -> f64 {
    let roll = atk * (1.0 + var * (2.0 * rng.f64() - 1.0));
    let mut d = (roll - def).max(1.0);
    if rng.chance(crit) {
        d *= 2.0;
    }
    d.round()
}

/// Simulate one run. Allocation-free.
pub fn simulate_run(cfg: &RunConfig, weights: &[f64], rng: &mut Rng) -> RunResult {
    let p = cfg.player;
    let mut h = Hero {
        hp: p.hp,
        max_hp: p.hp,
        atk: p.atk,
        def: p.def,
        crit: p.crit,
        lifesteal: 0.0,
    };
    let mut items = 0u64;
    let e = &cfg.enemy;
    for floor in 1..=cfg.floors {
        let f = (floor - 1) as f64;
        let (ehp0, eatk0, edef0) = (
            e.hp * e.hp_growth.powf(f),
            e.atk * e.atk_growth.powf(f),
            e.def + e.def_per_floor * f,
        );
        for room in 0..cfg.rooms_per_floor {
            let boss = room + 1 == cfg.rooms_per_floor;
            let r = rng.f64();
            if boss || r < cfg.combat_chance {
                let m = if boss { cfg.boss_mult } else { 1.0 };
                let (mut ehp, eatk) = (ehp0 * m, eatk0 * m);
                let mut turns = 0;
                while ehp > 0.0 && h.hp > 0.0 && turns < 500 {
                    let d = hit(rng, h.atk, edef0, e.variance, h.crit);
                    ehp -= d;
                    h.hp = (h.hp + d * h.lifesteal).min(h.max_hp);
                    if ehp > 0.0 {
                        h.hp -= hit(rng, eatk, h.def, e.variance, 0.0);
                    }
                    turns += 1;
                }
                if h.hp <= 0.0 || ehp > 0.0 {
                    return RunResult {
                        won: false,
                        death_floor: floor,
                        items,
                    };
                }
            } else if r < cfg.combat_chance + cfg.item_chance {
                if let Some(i) = rng.weighted(weights) {
                    let it = &cfg.items[i];
                    items |= 1 << i;
                    h.atk += it.atk;
                    h.def += it.def;
                    h.max_hp += it.max_hp;
                    h.hp = (h.hp + it.max_hp + it.heal).min(h.max_hp);
                    h.crit = (h.crit + it.crit).min(1.0);
                    h.lifesteal += it.lifesteal;
                }
            } else {
                h.hp = (h.hp + h.max_hp * cfg.rest_heal).min(h.max_hp);
            }
        }
        h.hp = (h.hp + h.max_hp * cfg.floor_heal).min(h.max_hp);
    }
    RunResult {
        won: true,
        death_floor: 0,
        items,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ItemStat {
    pub name: String,
    pub pick_rate: f64,
    pub win_with: f64,
    pub win_without: f64,
    pub lift: f64,
    /// Lift minus the median lift of all items. Every item looks good in raw
    /// lift because long runs find more items (survivorship bias), so the
    /// median is the baseline.
    pub excess_lift: f64,
    pub overpowered: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunReport {
    pub name: String,
    pub runs: u32,
    pub win_rate: f64,
    pub min_win_rate: f64,
    pub max_win_rate: f64,
    /// deaths per floor, index 0 = floor 1.
    pub death_floors: Vec<u32>,
    pub items: Vec<ItemStat>,
    pub failures: Vec<String>,
    pub pass: bool,
}

pub fn analyze(cfg: &RunConfig, runs: u32, seed: u64) -> GsResult<RunReport> {
    if cfg.items.len() > 64 {
        return Err(GsError::Invalid("at most 64 items are supported".into()));
    }
    if cfg.floors == 0 || cfg.rooms_per_floor == 0 {
        return Err(GsError::Invalid(
            "floors and rooms_per_floor must be > 0".into(),
        ));
    }
    let weights: Vec<f64> = cfg.items.iter().map(|i| i.weight).collect();
    let runs = runs.max(1);
    let results: Vec<RunResult> = (0..runs as u64)
        .into_par_iter()
        .map(|i| simulate_run(cfg, &weights, &mut Rng::stream(seed, i)))
        .collect();
    let wins = results.iter().filter(|r| r.won).count();
    let win_rate = wins as f64 / runs as f64;
    let mut death_floors = vec![0u32; cfg.floors as usize];
    for r in results.iter().filter(|r| !r.won) {
        death_floors[(r.death_floor - 1) as usize] += 1;
    }
    let mut failures = Vec::new();
    if win_rate < cfg.min_win_rate || win_rate > cfg.max_win_rate {
        failures.push(format!(
            "win rate {:.3} outside [{:.2}, {:.2}]",
            win_rate, cfg.min_win_rate, cfg.max_win_rate
        ));
    }
    let mut items = Vec::new();
    for (i, it) in cfg.items.iter().enumerate() {
        let bit = 1u64 << i;
        let (mut nw, mut ww, mut no, mut wo) = (0u32, 0u32, 0u32, 0u32);
        for r in &results {
            if r.items & bit != 0 {
                nw += 1;
                ww += r.won as u32;
            } else {
                no += 1;
                wo += r.won as u32;
            }
        }
        let win_with = if nw > 0 { ww as f64 / nw as f64 } else { 0.0 };
        let win_without = if no > 0 { wo as f64 / no as f64 } else { 0.0 };
        let enough = nw >= 30 && no >= 30;
        items.push(ItemStat {
            name: it.name.clone(),
            pick_rate: nw as f64 / runs as f64,
            win_with,
            win_without,
            lift: win_with - win_without,
            excess_lift: 0.0,
            overpowered: enough,
        });
    }
    let median_lift = crate::common::percentile(
        &items
            .iter()
            .filter(|i| i.overpowered)
            .map(|i| i.lift)
            .collect::<Vec<_>>(),
        50.0,
    );
    for it in &mut items {
        it.excess_lift = it.lift - median_lift;
        it.overpowered = it.overpowered && it.excess_lift > cfg.max_item_lift;
        if it.overpowered {
            failures.push(format!(
                "item '{}' lifts win rate by {:+.3} over the median item (> {:.3})",
                it.name, it.excess_lift, cfg.max_item_lift
            ));
        }
    }
    items.sort_by(|a, b| b.lift.total_cmp(&a.lift));
    Ok(RunReport {
        name: cfg.name.clone(),
        runs,
        win_rate,
        min_win_rate: cfg.min_win_rate,
        max_win_rate: cfg.max_win_rate,
        death_floors,
        items,
        pass: failures.is_empty(),
        failures,
    })
}

pub fn render(r: &RunReport) -> String {
    let mut s = format!(
        "'{}': {} runs, win rate {:.3} (target {:.2}-{:.2})\ndeaths by floor:\n",
        r.name, r.runs, r.win_rate, r.min_win_rate, r.max_win_rate
    );
    let max = r.death_floors.iter().copied().max().unwrap_or(1).max(1);
    for (i, d) in r.death_floors.iter().enumerate() {
        s += &format!(
            "  F{:<2} {:<30} {}\n",
            i + 1,
            "#".repeat((*d as usize * 30) / max as usize),
            d
        );
    }
    s += "items (pick rate, win with / without, lift, excess over median):\n";
    for it in &r.items {
        s += &format!(
            "  {:<18} {:>5.2} {:>5.2}/{:<5.2} {:+.3} {:+.3}{}\n",
            it.name,
            it.pick_rate,
            it.win_with,
            it.win_without,
            it.lift,
            it.excess_lift,
            if it.overpowered { "  OVERPOWERED" } else { "" }
        );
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

    fn plain(name: &str) -> Item {
        Item {
            name: name.into(),
            weight: 1.0,
            atk: 0.5,
            def: 0.0,
            max_hp: 0.0,
            heal: 0.0,
            crit: 0.0,
            lifesteal: 0.0,
        }
    }

    fn cfg(op_atk: f64) -> RunConfig {
        RunConfig {
            name: "t".into(),
            floors: 5,
            rooms_per_floor: 4,
            combat_chance: 0.5,
            item_chance: 0.3,
            rest_heal: 0.2,
            floor_heal: 0.3,
            boss_mult: 1.8,
            min_win_rate: 0.0,
            max_win_rate: 1.0,
            max_item_lift: 0.3,
            player: Fighter {
                hp: 50.0,
                atk: 7.0,
                def: 1.0,
                crit: 0.05,
            },
            enemy: EnemyScaling {
                hp: 18.0,
                atk: 5.0,
                def: 0.0,
                hp_growth: 1.2,
                atk_growth: 1.15,
                def_per_floor: 0.3,
                variance: 0.2,
            },
            items: vec![
                plain("plain-a"),
                plain("plain-b"),
                plain("plain-c"),
                Item {
                    name: "huge".into(),
                    weight: 1.0,
                    atk: op_atk,
                    def: 0.0,
                    max_hp: 0.0,
                    heal: 0.0,
                    crit: 0.0,
                    lifesteal: 0.0,
                },
            ],
        }
    }

    #[test]
    fn deterministic_with_seed() {
        let c = cfg(1.0);
        let a = analyze(&c, 400, 5).unwrap();
        let b = analyze(&c, 400, 5).unwrap();
        assert_eq!(a.win_rate, b.win_rate);
        assert_eq!(a.death_floors, b.death_floors);
    }

    #[test]
    fn flags_overpowered_item() {
        let r = analyze(&cfg(40.0), 2000, 1).unwrap();
        let huge = r.items.iter().find(|i| i.name == "huge").unwrap();
        assert!(huge.excess_lift > 0.3, "excess lift {}", huge.excess_lift);
        assert!(huge.overpowered);
        assert!(!r.pass);
        let a = r.items.iter().find(|i| i.name == "plain-a").unwrap();
        assert!(!a.overpowered);
    }
}
