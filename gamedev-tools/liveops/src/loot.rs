//! Loot-table and gacha transparency validator.
//!
//! * Flattens nested weighted tables into exact per-item probabilities
//!   (unknown tables, cycles and non-positive weights are rejected).
//! * Compares computed odds with the *published* odds (consumer disclosure).
//! * Models pity (soft + hard) and a featured 50/50 with loss guarantee as a
//!   Markov chain and computes the exact distribution of pulls needed to obtain
//!   an item, cross-checked by a seeded Monte Carlo simulation.

use crate::common::{Error, Result, Rng};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, Deserialize)]
pub struct Entry {
    #[serde(default)]
    pub item: Option<String>,
    #[serde(default)]
    pub table: Option<String>,
    #[serde(default)]
    pub rarity: Option<String>,
    pub weight: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Table {
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Disclosed {
    #[serde(default = "default_tol")]
    pub tolerance_abs: f64,
    #[serde(default)]
    pub rates: BTreeMap<String, f64>,
    #[serde(default)]
    pub rarity_rates: BTreeMap<String, f64>,
    /// Every item with non-zero odds must have a published rate.
    #[serde(default)]
    pub require_full_disclosure: bool,
    #[serde(default)]
    pub hard_pity: Option<u32>,
    /// Published effective rate of the pity rarity including pity (1 / expected pulls).
    #[serde(default)]
    pub consolidated_rate: Option<f64>,
}

fn default_tol() -> f64 {
    0.0005
}

#[derive(Debug, Clone, Deserialize)]
pub struct Pity {
    pub rarity: String,
    pub hard: u32,
    #[serde(default)]
    pub soft_start: Option<u32>,
    #[serde(default)]
    pub soft_increment: f64,
    #[serde(default)]
    pub featured: Option<String>,
    #[serde(default = "half")]
    pub featured_rate: f64,
    #[serde(default)]
    pub guarantee_after_loss: bool,
}

fn half() -> f64 {
    0.5
}

#[derive(Debug, Clone, Deserialize)]
pub struct LootConfig {
    pub root: String,
    pub tables: BTreeMap<String, Table>,
    #[serde(default)]
    pub disclosed: Option<Disclosed>,
    #[serde(default)]
    pub pity: Option<Pity>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ItemOdds {
    pub item: String,
    pub rarity: String,
    pub probability: f64,
}

/// Flatten nested tables into per-item probabilities (sorted by probability desc).
pub fn flatten(cfg: &LootConfig) -> Result<Vec<ItemOdds>> {
    let mut acc: BTreeMap<String, (String, f64)> = BTreeMap::new();
    let mut stack = HashSet::new();
    walk(cfg, &cfg.root, 1.0, None, &mut stack, &mut acc)?;
    let mut out: Vec<ItemOdds> = acc
        .into_iter()
        .map(|(item, (rarity, probability))| ItemOdds {
            item,
            rarity,
            probability,
        })
        .collect();
    out.sort_by(|a, b| {
        b.probability
            .total_cmp(&a.probability)
            .then(a.item.cmp(&b.item))
    });
    Ok(out)
}

fn walk(
    cfg: &LootConfig,
    name: &str,
    p: f64,
    inherited: Option<&str>,
    stack: &mut HashSet<String>,
    acc: &mut BTreeMap<String, (String, f64)>,
) -> Result<()> {
    let table = cfg
        .tables
        .get(name)
        .ok_or_else(|| Error::Invalid(format!("unknown table '{name}'")))?;
    if !stack.insert(name.to_string()) {
        return Err(Error::Invalid(format!("table cycle through '{name}'")));
    }
    let total: f64 = table.entries.iter().map(|e| e.weight).sum();
    if table.entries.is_empty() || total <= 0.0 {
        return Err(Error::Invalid(format!(
            "table '{name}' has no positive weight"
        )));
    }
    for e in &table.entries {
        if e.weight <= 0.0 || !e.weight.is_finite() {
            return Err(Error::Invalid(format!(
                "table '{name}': non-positive weight {}",
                e.weight
            )));
        }
        let q = p * e.weight / total;
        let rarity = e.rarity.as_deref().or(inherited);
        match (&e.item, &e.table) {
            (Some(item), None) => {
                let slot = acc
                    .entry(item.clone())
                    .or_insert((rarity.unwrap_or("none").to_string(), 0.0));
                slot.1 += q;
            }
            (None, Some(sub)) => walk(cfg, sub, q, rarity, stack, acc)?,
            _ => {
                return Err(Error::Invalid(format!(
                    "table '{name}': entry needs exactly one of item/table"
                )))
            }
        }
    }
    stack.remove(name);
    Ok(())
}

/// Pity model resolved against flattened odds.
#[derive(Debug, Clone)]
struct Model {
    base: f64,
    hard: u32,
    soft_start: Option<u32>,
    soft_inc: f64,
    featured_rate: Option<f64>,
    guarantee: bool,
    /// P(target | rarity hit, not guaranteed, featured not chosen) etc. pre-split:
    target_if_featured: bool,
    target_share_nonfeatured: f64,
    target_share_hit_nofeature: f64,
    target_rate_on_miss: f64,
}

impl Model {
    /// Probability of a pity-rarity hit at pull `k` (1-based since last hit).
    fn p_hit(&self, k: u32) -> f64 {
        if k >= self.hard {
            return 1.0;
        }
        let soft = self.soft_start.map_or(0.0, |s| {
            if k >= s {
                (k - s + 1) as f64 * self.soft_inc
            } else {
                0.0
            }
        });
        (self.base + soft).min(1.0)
    }

    /// Outcome split on a hit: (P target, P featured-not-target, P other).
    fn hit_split(&self, guaranteed: bool) -> (f64, f64, f64) {
        match self.featured_rate {
            None => (
                self.target_share_hit_nofeature,
                0.0,
                1.0 - self.target_share_hit_nofeature,
            ),
            Some(r) => {
                let pf = if guaranteed { 1.0 } else { r };
                let (t_f, t_o) = if self.target_if_featured {
                    (pf, 0.0)
                } else {
                    (0.0, (1.0 - pf) * self.target_share_nonfeatured)
                };
                (
                    t_f + t_o,
                    if self.target_if_featured { 0.0 } else { pf },
                    1.0 - pf - t_o,
                )
            }
        }
    }
}

fn build_model(odds: &[ItemOdds], pity: &Pity, target: &str) -> Result<Model> {
    let in_r: Vec<&ItemOdds> = odds.iter().filter(|o| o.rarity == pity.rarity).collect();
    let base: f64 = in_r.iter().map(|o| o.probability).sum();
    if base <= 0.0 {
        return Err(Error::Invalid(format!(
            "pity rarity '{}' has no items",
            pity.rarity
        )));
    }
    if pity.hard == 0 {
        return Err(Error::Invalid("hard pity must be >= 1".into()));
    }
    let t = odds
        .iter()
        .find(|o| o.item == target)
        .ok_or_else(|| Error::Invalid(format!("unknown item '{target}'")))?;
    let t_in_r = t.rarity == pity.rarity;
    if let Some(f) = &pity.featured {
        if !in_r.iter().any(|o| &o.item == f) {
            return Err(Error::Invalid(format!(
                "featured item '{f}' is not of rarity '{}'",
                pity.rarity
            )));
        }
    }
    let nonfeat: f64 = in_r
        .iter()
        .filter(|o| Some(&o.item) != pity.featured.as_ref())
        .map(|o| o.probability)
        .sum();
    Ok(Model {
        base,
        hard: pity.hard,
        soft_start: pity.soft_start,
        soft_inc: pity.soft_increment,
        featured_rate: pity.featured.as_ref().map(|_| pity.featured_rate),
        guarantee: pity.guarantee_after_loss,
        target_if_featured: pity.featured.as_deref() == Some(target),
        target_share_nonfeatured: if t_in_r
            && nonfeat > 0.0
            && pity.featured.as_deref() != Some(target)
        {
            t.probability / nonfeat
        } else {
            0.0
        },
        target_share_hit_nofeature: if t_in_r { t.probability / base } else { 0.0 },
        target_rate_on_miss: if t_in_r {
            0.0
        } else {
            t.probability / (1.0 - base)
        },
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct PullStats {
    pub target: String,
    pub expected_pulls: f64,
    pub p50: u32,
    pub p90: u32,
    pub p99: u32,
    /// Guaranteed worst case, if one exists.
    pub worst_case: Option<u32>,
    pub monte_carlo_mean: f64,
    pub monte_carlo_trials: usize,
    /// Expected pulls per pity-rarity hit, and its reciprocal (consolidated rate).
    pub pulls_per_rarity_hit: f64,
    pub consolidated_rate: f64,
}

/// Exact distribution via forward DP over states (pulls since hit, guaranteed flag).
fn exact(m: &Model) -> Result<(f64, Vec<f64>)> {
    // A pity-less chain does not depend on the counter: one state per flag suffices.
    let h = if m.hard == u32::MAX && m.soft_start.is_none() {
        1
    } else {
        m.hard as usize
    };
    // dist[g][k-1] = P(state counter=k-1 pulls done since hit, guaranteed=g, not yet done)
    let mut dist = vec![vec![0.0; h]; 2];
    dist[0][0] = 1.0;
    let mut survival = 1.0;
    let mut expected = 0.0;
    let mut cdf = Vec::new();
    for _n in 0..200_000 {
        expected += survival;
        let mut next = vec![vec![0.0; h]; 2];
        let mut done = 0.0;
        for g in 0..2 {
            for c in 0..h {
                let mass = dist[g][c];
                if mass == 0.0 {
                    continue;
                }
                let ph = m.p_hit(c as u32 + 1);
                let (pt, pfeat, pother) = m.hit_split(g == 1);
                done += mass * ph * pt;
                // featured (non-target) hit clears the guarantee; other hit may set it
                next[0][0] += mass * ph * pfeat;
                let g_after_other = usize::from(m.guarantee && m.featured_rate.is_some());
                next[g_after_other][0] += mass * ph * pother;
                let miss = mass * (1.0 - ph);
                done += miss * m.target_rate_on_miss;
                next[g][(c + 1).min(h - 1)] += miss * (1.0 - m.target_rate_on_miss);
            }
        }
        survival -= done;
        cdf.push(1.0 - survival);
        dist = next;
        if survival < 1e-12 {
            return Ok((expected, cdf));
        }
    }
    Err(Error::Invalid(
        "target item is practically unobtainable (no convergence in 200k pulls)".into(),
    ))
}

fn simulate(m: &Model, trials: usize, rng: &mut Rng) -> f64 {
    // p_hit(c) for c in 1..=hard (constant 1.0 beyond), and both hit splits, precomputed.
    let table_len = if m.hard == u32::MAX {
        0
    } else {
        m.hard as usize + 1
    };
    let ph: Vec<f64> = (0..table_len).map(|c| m.p_hit(c as u32)).collect();
    let p_hit = |c: u32| ph.get(c as usize).copied().unwrap_or_else(|| m.p_hit(c));
    let split = [m.hit_split(false), m.hit_split(true)];
    let g_after_other = m.guarantee && m.featured_rate.is_some();
    // Running sum in trial order: identical to summing the collected counts in `mean`.
    let mut sum = -0.0f64;
    for _ in 0..trials {
        let (mut c, mut g, mut n) = (1u32, false, 0u64);
        loop {
            n += 1;
            if rng.chance(p_hit(c)) {
                let (pt, pf, _) = split[usize::from(g)];
                let u = rng.f64();
                if u < pt {
                    break;
                } else if u < pt + pf {
                    g = false;
                } else {
                    g = g_after_other;
                }
                c = 1;
            } else {
                if rng.chance(m.target_rate_on_miss) {
                    break;
                }
                c += 1;
            }
            if n > 10_000_000 {
                break;
            }
        }
        sum += n as f64;
    }
    if trials == 0 {
        return f64::NAN;
    }
    sum / trials as f64
}

fn quantile(cdf: &[f64], q: f64) -> u32 {
    cdf.iter()
        .position(|c| *c >= q - 1e-12)
        .map_or(cdf.len() as u32, |i| i as u32 + 1)
}

pub fn pull_stats(
    cfg: &LootConfig,
    odds: &[ItemOdds],
    target: &str,
    trials: usize,
    seed: u64,
) -> Result<PullStats> {
    let fallback;
    let pity = match &cfg.pity {
        Some(p) => p,
        None => {
            // No pity: model as a pity-less chain on the target's own rarity.
            let t = odds
                .iter()
                .find(|o| o.item == target)
                .ok_or_else(|| Error::Invalid(format!("unknown item '{target}'")))?;
            fallback = Pity {
                rarity: t.rarity.clone(),
                hard: u32::MAX,
                soft_start: None,
                soft_increment: 0.0,
                featured: None,
                featured_rate: 0.5,
                guarantee_after_loss: false,
            };
            &fallback
        }
    };
    let m = build_model(odds, pity, target)?;
    // pulls per rarity hit = expected pulls to hit the pity rarity at all
    let hit_model = Model {
        target_if_featured: false,
        target_share_nonfeatured: 1.0,
        target_share_hit_nofeature: 1.0,
        target_rate_on_miss: 0.0,
        featured_rate: None,
        ..m.clone()
    };
    if m.hard > 100_000 && !(m.hard == u32::MAX && m.soft_start.is_none()) {
        return Err(Error::Invalid(
            "hard pity above 100000 pulls is not supported".into(),
        ));
    }
    let (per_hit, _) = exact(&hit_model)?;
    let (expected, cdf) = exact(&m)?;
    let mut rng = Rng::new(seed);
    let mc = simulate(&m, trials, &mut rng);
    let worst_case = (m.hard != u32::MAX && m.target_rate_on_miss == 0.0)
        .then(|| {
            if m.target_if_featured && m.guarantee {
                Some(2 * m.hard)
            } else if m.featured_rate.is_none() && m.target_share_hit_nofeature >= 1.0 - 1e-12 {
                Some(m.hard)
            } else {
                None
            }
        })
        .flatten();
    Ok(PullStats {
        target: target.to_string(),
        expected_pulls: expected,
        p50: quantile(&cdf, 0.5),
        p90: quantile(&cdf, 0.9),
        p99: quantile(&cdf, 0.99),
        worst_case,
        monte_carlo_mean: mc,
        monte_carlo_trials: trials,
        pulls_per_rarity_hit: per_hit,
        consolidated_rate: 1.0 / per_hit,
    })
}

/// Transparency checks: published odds vs computed, pity disclosure, MC cross-check.
pub fn check(cfg: &LootConfig, odds: &[ItemOdds], stats: Option<&PullStats>) -> Vec<String> {
    let mut f = Vec::new();
    if let Some(d) = &cfg.disclosed {
        for (item, published) in &d.rates {
            let actual = odds
                .iter()
                .find(|o| &o.item == item)
                .map_or(0.0, |o| o.probability);
            if (actual - published).abs() > d.tolerance_abs {
                f.push(format!(
                    "item '{item}': published {published:.5} but computed {actual:.5}"
                ));
            }
        }
        let mut by_rarity: BTreeMap<&str, f64> = BTreeMap::new();
        for o in odds {
            *by_rarity.entry(&o.rarity).or_default() += o.probability;
        }
        for (r, published) in &d.rarity_rates {
            let actual = by_rarity.get(r.as_str()).copied().unwrap_or(0.0);
            if (actual - published).abs() > d.tolerance_abs {
                f.push(format!(
                    "rarity '{r}': published {published:.5} but computed {actual:.5}"
                ));
            }
        }
        if d.require_full_disclosure {
            for o in odds.iter().filter(|o| !d.rates.contains_key(&o.item)) {
                f.push(format!(
                    "item '{}' (p={:.5}) has no published rate",
                    o.item, o.probability
                ));
            }
        }
        match (d.hard_pity, &cfg.pity) {
            (Some(pub_h), Some(p)) if pub_h != p.hard => f.push(format!(
                "published hard pity {pub_h} != configured {}",
                p.hard
            )),
            (Some(pub_h), None) => f.push(format!(
                "hard pity {pub_h} is published but no pity is configured"
            )),
            (None, Some(p)) => f.push(format!(
                "pity (hard {}) is configured but not disclosed",
                p.hard
            )),
            _ => {}
        }
        if let (Some(c), Some(s)) = (d.consolidated_rate, stats) {
            if (s.consolidated_rate - c).abs() / c > 0.05 {
                f.push(format!(
                    "published consolidated rate {c:.5} vs computed {:.5} (>5% off)",
                    s.consolidated_rate
                ));
            }
        }
    }
    if let Some(s) = stats {
        let rel = (s.monte_carlo_mean - s.expected_pulls).abs() / s.expected_pulls;
        if s.monte_carlo_trials >= 1000 && rel > 0.05 {
            f.push(format!(
                "Monte Carlo mean {:.2} disagrees with exact {:.2}",
                s.monte_carlo_mean, s.expected_pulls
            ));
        }
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(extra: &str) -> LootConfig {
        let text = format!(
            r#"
root = "banner"
[tables.banner]
entries = [
  {{ item = "hero", rarity = "ssr", weight = 3 }},
  {{ item = "other_ssr", rarity = "ssr", weight = 3 }},
  {{ table = "commons", rarity = "r", weight = 994 }},
]
[tables.commons]
entries = [{{ item = "sword", weight = 1 }}, {{ item = "shield", weight = 1 }}]
{extra}
"#
        );
        toml::from_str(&text).unwrap()
    }

    #[test]
    fn flatten_nested() {
        let c = cfg("");
        let odds = flatten(&c).unwrap();
        let sword = odds.iter().find(|o| o.item == "sword").unwrap();
        assert!((sword.probability - 0.497).abs() < 1e-12);
        assert_eq!(sword.rarity, "r");
        assert!((odds.iter().map(|o| o.probability).sum::<f64>() - 1.0).abs() < 1e-12);
    }

    #[test]
    fn cycle_detected() {
        let mut c = cfg("");
        c.tables.get_mut("commons").unwrap().entries.push(Entry {
            item: None,
            table: Some("banner".into()),
            rarity: None,
            weight: 1.0,
        });
        assert!(flatten(&c).is_err());
    }

    #[test]
    fn hard_pity_only_matches_closed_form() {
        // geometric truncated at hard pity: E = sum_{k=0}^{h-1} (1-p)^k
        let c = cfg("[pity]\nrarity = \"ssr\"\nhard = 50\n");
        let odds = flatten(&c).unwrap();
        let s = pull_stats(&c, &odds, "hero", 4000, 5).unwrap();
        let p: f64 = 0.006;
        let e_hit: f64 = (0..50).map(|k| (1.0 - p).powi(k)).sum();
        assert!((s.pulls_per_rarity_hit - e_hit).abs() < 1e-6);
        // without featured, hero is half of SSR hits => E = 2 * e_hit
        assert!((s.expected_pulls - 2.0 * e_hit).abs() < 1e-6);
        assert!((s.monte_carlo_mean - s.expected_pulls).abs() / s.expected_pulls < 0.05);
    }

    #[test]
    fn featured_guarantee_worst_case_and_disclosure() {
        let c = cfg(
            "[pity]\nrarity = \"ssr\"\nhard = 90\nsoft_start = 74\nsoft_increment = 0.06\nfeatured = \"hero\"\nguarantee_after_loss = true\n\
             [disclosed]\nrarity_rates = { ssr = 0.012 }\nhard_pity = 90\n",
        );
        let odds = flatten(&c).unwrap();
        let s = pull_stats(&c, &odds, "hero", 3000, 5).unwrap();
        assert_eq!(s.worst_case, Some(180));
        assert!((s.expected_pulls - 1.5 * s.pulls_per_rarity_hit).abs() < 1e-6);
        let fails = check(&c, &odds, Some(&s));
        assert_eq!(fails.len(), 1, "{fails:?}"); // ssr published 1.2% but is 0.6%
    }
}
