//! Price-localization tier mapper: base prices -> per-currency price points
//! with purchasing-power adjustment, charm / step / ladder rounding, strict
//! monotonic tiers, and a maximum-deviation check against the exchange rate.

use crate::common::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// n + charm_ending (e.g. 4.99, 9.99)
    Charm,
    /// k * step - charm_offset (e.g. 99, 199, 499 INR)
    Step,
    /// nearest point of an allowed price ladder (store price tiers)
    Ladder,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CurrencyRule {
    pub rate: f64,
    #[serde(default = "one")]
    pub ppp: f64,
    pub mode: Mode,
    #[serde(default = "two")]
    pub decimals: u32,
    #[serde(default = "ending")]
    pub charm_ending: f64,
    #[serde(default)]
    pub step: f64,
    #[serde(default)]
    pub charm_offset: f64,
    #[serde(default)]
    pub ladder: Vec<f64>,
    #[serde(default)]
    pub max_deviation: Option<f64>,
}

fn one() -> f64 {
    1.0
}
fn two() -> u32 {
    2
}
fn ending() -> f64 {
    0.99
}

#[derive(Debug, Clone, Deserialize)]
pub struct PricingConfig {
    pub base_currency: String,
    pub base_prices: Vec<f64>,
    pub max_deviation: f64,
    pub currencies: BTreeMap<String, CurrencyRule>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PricePoint {
    pub currency: String,
    pub base: f64,
    pub target: f64,
    pub price: f64,
    pub deviation: f64,
    pub bumped: bool,
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PricingReport {
    pub points: Vec<PricePoint>,
    pub failures: Vec<String>,
}

fn round_to(x: f64, decimals: u32) -> f64 {
    let f = 10f64.powi(decimals as i32);
    (x * f).round() / f
}

/// Candidate price points around `target`, ascending.
fn candidates(rule: &CurrencyRule, target: f64) -> Result<Vec<f64>> {
    let mut c: Vec<f64> = match rule.mode {
        Mode::Charm => {
            let n = target.floor();
            (-1..=2)
                .map(|k| n + k as f64 + rule.charm_ending - 1.0)
                .collect()
        }
        Mode::Step => {
            if rule.step <= 0.0 {
                return Err(Error::Invalid("step mode needs step > 0".into()));
            }
            let k = (target / rule.step).round();
            (-1..=2)
                .map(|d| (k + d as f64) * rule.step - rule.charm_offset)
                .collect()
        }
        Mode::Ladder => {
            if rule.ladder.is_empty() {
                return Err(Error::Invalid(
                    "ladder mode needs a non-empty ladder".into(),
                ));
            }
            rule.ladder.clone()
        }
    };
    c.retain(|p| *p > 0.0);
    c.iter_mut().for_each(|p| *p = round_to(*p, rule.decimals));
    c.sort_by(|a, b| a.total_cmp(b));
    c.dedup();
    Ok(c)
}

/// Pick the nearest candidate strictly above `floor`; for charm/step, extend upward if needed.
fn pick(rule: &CurrencyRule, target: f64, floor: f64) -> Result<Option<(f64, bool)>> {
    let cands = candidates(rule, target)?;
    let nearest = cands.iter().copied().min_by(|a, b| {
        (a - target)
            .abs()
            .total_cmp(&(b - target).abs())
            .then(a.total_cmp(b))
    });
    let Some(nearest) = nearest else {
        return Ok(None);
    };
    if nearest > floor {
        return Ok(Some((nearest, false)));
    }
    // monotonic bump: smallest valid point above the previous tier
    let unit = match rule.mode {
        Mode::Charm => 1.0,
        Mode::Step => rule.step,
        Mode::Ladder => {
            return Ok(rule
                .ladder
                .iter()
                .copied()
                .filter(|p| *p > floor)
                .reduce(f64::min)
                .map(|p| (p, true)));
        }
    };
    let mut p = nearest;
    while p <= floor {
        p = round_to(p + unit, rule.decimals);
    }
    Ok(Some((p, true)))
}

pub fn map_prices(cfg: &PricingConfig) -> Result<PricingReport> {
    if cfg.base_prices.is_empty() || cfg.base_prices.windows(2).any(|w| w[1] <= w[0]) {
        return Err(Error::Invalid(
            "base_prices must be non-empty and strictly increasing".into(),
        ));
    }
    let mut points = Vec::new();
    let mut failures = Vec::new();
    for (code, rule) in &cfg.currencies {
        if rule.rate <= 0.0 || rule.ppp <= 0.0 {
            return Err(Error::Invalid(format!("{code}: rate and ppp must be > 0")));
        }
        let max_dev = rule.max_deviation.unwrap_or(cfg.max_deviation);
        let mut prev = 0.0;
        for base in &cfg.base_prices {
            let target = base * rule.rate * rule.ppp;
            match pick(rule, target, prev)? {
                None => failures.push(format!(
                    "{code}: no price point available above {prev} for base {base}"
                )),
                Some((price, bumped)) => {
                    let deviation = price / target - 1.0;
                    let ok = deviation.abs() <= max_dev;
                    if !ok {
                        failures.push(format!(
                            "{code}: base {base} {} -> {price} deviates {:+.1}% from target {target:.2} (max {:.0}%)",
                            cfg.base_currency,
                            deviation * 100.0,
                            max_dev * 100.0
                        ));
                    }
                    points.push(PricePoint {
                        currency: code.clone(),
                        base: *base,
                        target,
                        price,
                        deviation,
                        bumped,
                        ok,
                    });
                    prev = price;
                }
            }
        }
    }
    Ok(PricingReport { points, failures })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(extra: &str) -> PricingConfig {
        toml::from_str(&format!(
            r#"
base_currency = "USD"
base_prices = [0.99, 4.99, 9.99]
max_deviation = 0.15
[currencies.EUR]
rate = 0.92
mode = "charm"
[currencies.INR]
rate = 83.0
ppp = 0.4
mode = "step"
step = 10
charm_offset = 1
decimals = 0
{extra}
"#
        ))
        .unwrap()
    }

    #[test]
    fn charm_and_step_rounding() {
        let r = map_prices(&cfg("")).unwrap();
        assert!(r.failures.is_empty(), "{:?}", r.failures);
        let eur: Vec<f64> = r
            .points
            .iter()
            .filter(|p| p.currency == "EUR")
            .map(|p| p.price)
            .collect();
        assert_eq!(eur, vec![0.99, 4.99, 8.99]);
        let inr: Vec<f64> = r
            .points
            .iter()
            .filter(|p| p.currency == "INR")
            .map(|p| p.price)
            .collect();
        assert_eq!(inr, vec![29.0, 169.0, 329.0]);
    }

    #[test]
    fn ladder_monotonic_and_deviation_failure() {
        let r = map_prices(&cfg("[currencies.JPY]\nrate = 150.0\nmode = \"ladder\"\ndecimals = 0\nladder = [160, 170, 2000]\n")).unwrap();
        let jpy: Vec<&PricePoint> = r.points.iter().filter(|p| p.currency == "JPY").collect();
        assert_eq!(
            jpy.iter().map(|p| p.price).collect::<Vec<_>>(),
            vec![160.0, 170.0, 2000.0]
        );
        assert!(jpy[1].bumped || jpy[1].price == 170.0);
        assert_eq!(r.failures.len(), 2, "{:?}", r.failures); // 170 vs 748.5 and 2000 vs 1498.5
    }
}
