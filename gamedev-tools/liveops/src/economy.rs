//! Agent-based virtual-economy simulator. Sources, sinks and converters are
//! declared in TOML; seeded player archetypes play sessions over N days. The
//! report flags inflation, dead or hoarded currencies and slow time-to-afford.

use crate::common::{percentile, Error, Result, Rng};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Per {
    #[default]
    Session,
    Day,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Currency {
    pub name: String,
    #[serde(default)]
    pub premium: bool,
    #[serde(default)]
    pub starting: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Flow {
    pub name: String,
    pub currency: String,
    pub amount: f64,
    #[serde(default = "one")]
    pub chance: f64,
    #[serde(default)]
    pub per: Per,
    /// Compound growth of `amount` per day (content/level scaling).
    #[serde(default)]
    pub growth: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Converter {
    pub name: String,
    pub from: String,
    pub from_amount: f64,
    pub to: String,
    pub to_amount: f64,
    #[serde(default = "one")]
    pub chance: f64,
    #[serde(default)]
    pub per: Per,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Purchase {
    pub currency: String,
    pub amount: f64,
    pub chance_per_day: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Archetype {
    pub name: String,
    pub sessions_per_day: f64,
    #[serde(default = "one")]
    pub earn_mult: f64,
    #[serde(default = "one")]
    pub spend_mult: f64,
    #[serde(default)]
    pub purchase: Option<Purchase>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Item {
    pub name: String,
    pub currency: String,
    pub cost: f64,
    pub max_days: u32,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Thresholds {
    #[serde(default = "default_infl")]
    pub max_daily_inflation: f64,
    #[serde(default = "default_sink")]
    pub min_sink_ratio: f64,
}

fn one() -> f64 {
    1.0
}
fn default_infl() -> f64 {
    0.03
}
fn default_sink() -> f64 {
    0.2
}

#[derive(Debug, Clone, Deserialize)]
pub struct EconomyConfig {
    pub days: u32,
    pub players_per_archetype: usize,
    pub currencies: Vec<Currency>,
    #[serde(default)]
    pub sources: Vec<Flow>,
    #[serde(default)]
    pub sinks: Vec<Flow>,
    #[serde(default)]
    pub converters: Vec<Converter>,
    pub archetypes: Vec<Archetype>,
    #[serde(default)]
    pub items: Vec<Item>,
    pub thresholds: Thresholds,
}

#[derive(Debug, Clone, Serialize)]
pub struct CurrencyReport {
    pub name: String,
    pub total_inflow: f64,
    pub total_outflow: f64,
    pub sink_ratio: f64,
    pub final_mean_stock: f64,
    /// Compound daily growth of mean stock over the last 7 days.
    pub late_daily_growth: f64,
    /// Mean stock per player at each day end.
    pub mean_stock_by_day: Vec<f64>,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct AffordReport {
    pub item: String,
    pub archetype: String,
    /// Median day (1-based) at which a player's balance first covers the cost.
    pub p50_day: Option<u32>,
    pub p90_day: Option<u32>,
    pub share_never: f64,
    pub max_days: u32,
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct EconomyReport {
    pub currencies: Vec<CurrencyReport>,
    pub affordability: Vec<AffordReport>,
    pub failures: Vec<String>,
}

impl EconomyConfig {
    pub fn validate(&self) -> Result<()> {
        let known = |c: &str| self.currencies.iter().any(|x| x.name == c);
        let mut refs: Vec<(&str, &str)> = Vec::new();
        refs.extend(
            self.sources
                .iter()
                .map(|f| (f.name.as_str(), f.currency.as_str())),
        );
        refs.extend(
            self.sinks
                .iter()
                .map(|f| (f.name.as_str(), f.currency.as_str())),
        );
        for c in &self.converters {
            refs.push((&c.name, &c.from));
            refs.push((&c.name, &c.to));
        }
        refs.extend(
            self.items
                .iter()
                .map(|i| (i.name.as_str(), i.currency.as_str())),
        );
        for a in &self.archetypes {
            if let Some(p) = &a.purchase {
                refs.push((&a.name, &p.currency));
            }
        }
        for (who, cur) in refs {
            if !known(cur) {
                return Err(Error::Invalid(format!(
                    "'{who}' references unknown currency '{cur}'"
                )));
            }
        }
        if self.archetypes.is_empty() || self.days == 0 || self.players_per_archetype == 0 {
            return Err(Error::Invalid(
                "need archetypes, days > 0 and players_per_archetype > 0".into(),
            ));
        }
        if self.days < 8 {
            return Err(Error::Invalid(
                "simulate at least 8 days to measure late growth".into(),
            ));
        }
        Ok(())
    }
}

#[allow(clippy::needless_range_loop)] // player/day indices address several parallel arrays
pub fn simulate(cfg: &EconomyConfig, seed: u64) -> Result<EconomyReport> {
    cfg.validate()?;
    let idx: BTreeMap<&str, usize> = cfg
        .currencies
        .iter()
        .enumerate()
        .map(|(i, c)| (c.name.as_str(), i))
        .collect();
    let nc = cfg.currencies.len();
    let days = cfg.days as usize;
    let total_players = (cfg.players_per_archetype * cfg.archetypes.len()) as f64;
    let mut stock_by_day = vec![vec![0.0; days]; nc];
    let mut inflow = vec![0.0; nc];
    let mut outflow = vec![0.0; nc];
    let mut affordability = Vec::new();
    let mut rng = Rng::new(seed);

    // Resolve every flow once: currency indices, plus a per-day table of the growth factor
    // `(1 + growth)^day` (computed with the same `powi` call the loop used to make), split by
    // tick kind while preserving declaration order (= the order RNG draws happen in).
    let tick_slot = |p: Per| usize::from(p == Per::Day);
    let growth_table =
        |g: f64| -> Vec<f64> { (0..days).map(|d| (1.0 + g).powi(d as i32)).collect() };
    let mut sources: [Vec<(usize, &Flow, Vec<f64>)>; 2] = [Vec::new(), Vec::new()];
    for f in &cfg.sources {
        sources[tick_slot(f.per)].push((idx[f.currency.as_str()], f, growth_table(f.growth)));
    }
    let mut sinks: [Vec<(usize, &Flow, Vec<f64>)>; 2] = [Vec::new(), Vec::new()];
    for f in &cfg.sinks {
        sinks[tick_slot(f.per)].push((idx[f.currency.as_str()], f, growth_table(f.growth)));
    }
    let mut converters: [Vec<(usize, usize, &Converter)>; 2] = [Vec::new(), Vec::new()];
    for cv in &cfg.converters {
        converters[tick_slot(cv.per)].push((idx[cv.from.as_str()], idx[cv.to.as_str()], cv));
    }
    let item_cur: Vec<usize> = cfg.items.iter().map(|i| idx[i.currency.as_str()]).collect();
    let starting: Vec<f64> = cfg.currencies.iter().map(|c| c.starting).collect();
    let mut bal = starting.clone();

    for arch in &cfg.archetypes {
        // first_afford[item][player]
        let mut first_afford: Vec<Vec<Option<u32>>> =
            vec![vec![None; cfg.players_per_archetype]; cfg.items.len()];
        let purchase = arch
            .purchase
            .as_ref()
            .map(|p| (idx[p.currency.as_str()], p));
        let sink_chance: [Vec<f64>; 2] = std::array::from_fn(|t| {
            sinks[t]
                .iter()
                .map(|(_, k, _)| (k.chance * arch.spend_mult).min(1.0))
                .collect()
        });
        for player in 0..cfg.players_per_archetype {
            bal.copy_from_slice(&starting);
            for day in 0..days {
                let sessions = rng.poisson(arch.sessions_per_day);
                let mut tick = |t: usize, rng: &mut Rng, bal: &mut [f64]| {
                    for (c, s, pow) in &sources[t] {
                        if rng.chance(s.chance) {
                            let amt = s.amount * arch.earn_mult * pow[day];
                            bal[*c] += amt;
                            inflow[*c] += amt;
                        }
                    }
                    for ((c, k, pow), &chance) in sinks[t].iter().zip(&sink_chance[t]) {
                        let c = *c;
                        let amt = k.amount * pow[day];
                        if bal[c] >= amt && rng.chance(chance) {
                            bal[c] -= amt;
                            outflow[c] += amt;
                        }
                    }
                    for &(f, to, cv) in &converters[t] {
                        if bal[f] >= cv.from_amount && rng.chance(cv.chance) {
                            bal[f] -= cv.from_amount;
                            outflow[f] += cv.from_amount;
                            bal[to] += cv.to_amount;
                            inflow[to] += cv.to_amount;
                        }
                    }
                };
                for _ in 0..sessions {
                    tick(0, &mut rng, &mut bal);
                }
                if sessions > 0 {
                    tick(1, &mut rng, &mut bal);
                }
                if let Some((c, p)) = purchase {
                    if rng.chance(p.chance_per_day) {
                        bal[c] += p.amount;
                        inflow[c] += p.amount;
                    }
                }
                for (c, b) in bal.iter().enumerate() {
                    stock_by_day[c][day] += b / total_players;
                }
                for (i, item) in cfg.items.iter().enumerate() {
                    if first_afford[i][player].is_none() && bal[item_cur[i]] >= item.cost {
                        first_afford[i][player] = Some(day as u32 + 1);
                    }
                }
            }
        }
        for (i, item) in cfg.items.iter().enumerate() {
            let hits: Vec<f64> = first_afford[i]
                .iter()
                .flatten()
                .map(|d| *d as f64)
                .collect();
            let never = 1.0 - hits.len() as f64 / cfg.players_per_archetype as f64;
            // Players that never afford count as "beyond the horizon" for percentiles.
            let mut all: Vec<f64> = hits.clone();
            all.resize(cfg.players_per_archetype, f64::INFINITY);
            let pct = |q: f64| {
                let v = percentile(&all, q);
                v.is_finite().then_some(v.ceil() as u32)
            };
            let p50 = pct(0.5);
            affordability.push(AffordReport {
                item: item.name.clone(),
                archetype: arch.name.clone(),
                p50_day: p50,
                p90_day: pct(0.9),
                share_never: never,
                max_days: item.max_days,
                ok: p50.is_some_and(|d| d <= item.max_days),
            });
        }
    }

    let mut failures = Vec::new();
    let currencies: Vec<CurrencyReport> = cfg
        .currencies
        .iter()
        .enumerate()
        .map(|(c, cur)| {
            let s = &stock_by_day[c];
            let (a, b) = (s[days - 8], s[days - 1]);
            let growth = if a > 1e-9 { (b / a).powf(1.0 / 7.0) - 1.0 } else if b > 1e-9 { f64::INFINITY } else { 0.0 };
            let sink_ratio = if inflow[c] > 0.0 { outflow[c] / inflow[c] } else { 0.0 };
            let has_source = cfg.sources.iter().any(|f| f.currency == cur.name)
                || cfg.converters.iter().any(|v| v.to == cur.name)
                || cfg.archetypes.iter().any(|a| a.purchase.as_ref().is_some_and(|p| p.currency == cur.name));
            let has_sink = cfg.sinks.iter().any(|f| f.currency == cur.name) || cfg.converters.iter().any(|v| v.from == cur.name);
            let mut problems = Vec::new();
            if inflow[c] == 0.0 && outflow[c] == 0.0 {
                problems.push(format!("dead: currency never flows (source declared: {has_source}, sink declared: {has_sink})"));
            } else {
                if !has_sink || sink_ratio < cfg.thresholds.min_sink_ratio {
                    problems.push(format!("hoarded: sink ratio {sink_ratio:.3} < {} (sink declared: {has_sink})", cfg.thresholds.min_sink_ratio));
                }
                if growth > cfg.thresholds.max_daily_inflation {
                    problems.push(format!("inflating: late stock growth {:.2}%/day > {:.2}%/day", growth * 100.0, cfg.thresholds.max_daily_inflation * 100.0));
                }
            }
            let status = if problems.is_empty() { "ok".to_string() } else { problems.join("; ") };
            if status != "ok" {
                failures.push(format!("currency '{}': {status}", cur.name));
            }
            CurrencyReport {
                name: cur.name.clone(),
                total_inflow: inflow[c],
                total_outflow: outflow[c],
                sink_ratio,
                final_mean_stock: s[days - 1],
                late_daily_growth: growth,
                mean_stock_by_day: s.clone(),
                status,
            }
        })
        .collect();
    for a in affordability.iter().filter(|a| !a.ok) {
        failures.push(format!(
            "item '{}' for '{}': median time-to-afford {} > {} days",
            a.item,
            a.archetype,
            a.p50_day.map_or("never".to_string(), |d| d.to_string()),
            a.max_days
        ));
    }
    Ok(EconomyReport {
        currencies,
        affordability,
        failures,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"
days = 30
players_per_archetype = 50
[[currencies]]
name = "gold"
[[sources]]
name = "quest"
currency = "gold"
amount = 100.0
[[sinks]]
name = "upgrade"
currency = "gold"
amount = 150.0
chance = 0.6
[[archetypes]]
name = "regular"
sessions_per_day = 2.0
[[items]]
name = "sword"
currency = "gold"
cost = 300.0
max_days = 10
[thresholds]
max_daily_inflation = 0.03
min_sink_ratio = 0.2
"#;

    #[test]
    fn balanced_economy_passes_and_is_deterministic() {
        let cfg: EconomyConfig = toml::from_str(BASE).unwrap();
        let a = simulate(&cfg, 9).unwrap();
        assert!(a.failures.is_empty(), "{:?}", a.failures);
        let b = simulate(&cfg, 9).unwrap();
        assert_eq!(
            a.currencies[0].final_mean_stock,
            b.currencies[0].final_mean_stock
        );
    }

    #[test]
    fn exponential_source_inflates_and_dead_currency_found() {
        let text = BASE.replace("amount = 100.0", "amount = 100.0\ngrowth = 0.15")
            + "[[currencies]]\nname = \"tokens\"\n";
        let cfg: EconomyConfig = toml::from_str(&text).unwrap();
        let r = simulate(&cfg, 9).unwrap();
        assert!(
            r.failures
                .iter()
                .any(|f| f.contains("inflating") || f.contains("hoarded")),
            "{:?}",
            r.failures
        );
        assert!(r.failures.iter().any(|f| f.contains("'tokens': dead")));
    }

    #[test]
    fn unknown_currency_rejected() {
        let cfg: EconomyConfig =
            toml::from_str(&BASE.replace("currency = \"gold\"\ncost", "currency = \"gems\"\ncost"))
                .unwrap();
        assert!(simulate(&cfg, 1).is_err());
    }
}
