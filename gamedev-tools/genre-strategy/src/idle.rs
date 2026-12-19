//! Idle / incremental progression analyzer.
//!
//! Generators have exponential costs (`base_cost * growth^owned`), upgrades
//! multiply generator output, and optional ownership bonuses multiply a
//! generator every N copies. A greedy player buys whatever pays itself back
//! soonest (wait time + cost / added income). The event-driven simulation
//! reports time to each milestone of total earnings, flags walls (a gap much
//! longer than the previous one) and blowouts (several milestones collapsing
//! into a tiny gap), and optionally simulates prestige cycles.

use crate::common::{GsError, GsResult};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct IdleConfig {
    pub name: String,
    #[serde(default)]
    pub start_cash: f64,
    /// Passive income before any purchase (e.g. clicking), per second.
    #[serde(default)]
    pub base_income: f64,
    pub milestones: Vec<f64>,
    pub max_time: f64,
    #[serde(default = "d_wall")]
    pub wall_ratio: f64,
    #[serde(default = "d_blow")]
    pub blowout_ratio: f64,
    /// Gaps shorter than this (seconds) are never walls.
    #[serde(default = "d_grace")]
    pub min_wall_gap: f64,
    pub generators: Vec<Generator>,
    #[serde(default)]
    pub upgrades: Vec<Upgrade>,
    #[serde(default)]
    pub prestige: Option<Prestige>,
}
fn d_wall() -> f64 {
    4.0
}
fn d_blow() -> f64 {
    0.05
}
fn d_grace() -> f64 {
    60.0
}

#[derive(Debug, Clone, Deserialize)]
pub struct Generator {
    pub name: String,
    pub base_cost: f64,
    pub growth: f64,
    pub rate: f64,
    #[serde(default)]
    pub bonus_every: u32,
    #[serde(default = "d_one")]
    pub bonus_mult: f64,
}
fn d_one() -> f64 {
    1.0
}

#[derive(Debug, Clone, Deserialize)]
pub struct Upgrade {
    pub name: String,
    pub cost: f64,
    /// Generator name or "all".
    pub target: String,
    pub mult: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Prestige {
    /// Earnings per run needed for the first prestige point.
    pub threshold: f64,
    pub bonus_per_point: f64,
    pub cycles: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct MilestoneHit {
    pub earned: f64,
    pub time: Option<f64>,
    pub gap: Option<f64>,
    pub flag: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PrestigeCycle {
    pub cycle: u32,
    pub multiplier: f64,
    pub seconds: f64,
    pub points_gained: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct IdleReport {
    pub name: String,
    pub milestones: Vec<MilestoneHit>,
    pub purchases: u64,
    pub final_rate: f64,
    pub prestige: Vec<PrestigeCycle>,
    pub failures: Vec<String>,
    pub pass: bool,
}

struct Sim<'a> {
    cfg: &'a IdleConfig,
    owned: Vec<u32>,
    bought: Vec<bool>,
    gmult: Vec<f64>,
    global: f64,
    cash: f64,
    earned: f64,
    time: f64,
    purchases: u64,
}

enum Choice {
    Gen(usize),
    Up(usize),
}

impl<'a> Sim<'a> {
    fn new(cfg: &'a IdleConfig, global: f64) -> Self {
        Sim {
            cfg,
            owned: vec![0; cfg.generators.len()],
            bought: vec![false; cfg.upgrades.len()],
            gmult: vec![1.0; cfg.generators.len()],
            global,
            cash: cfg.start_cash,
            earned: 0.0,
            time: 0.0,
            purchases: 0,
        }
    }

    fn bonus(&self, g: usize, owned: u32) -> f64 {
        let gen = &self.cfg.generators[g];
        match owned.checked_div(gen.bonus_every) {
            Some(steps) => gen.bonus_mult.powi(steps as i32),
            None => 1.0,
        }
    }

    fn gen_rate(&self, g: usize, owned: u32) -> f64 {
        self.cfg.generators[g].rate
            * owned as f64
            * self.gmult[g]
            * self.bonus(g, owned)
            * self.global
    }

    fn rate(&self) -> f64 {
        self.cfg.base_income * self.global
            + (0..self.owned.len())
                .map(|g| self.gen_rate(g, self.owned[g]))
                .sum::<f64>()
    }

    /// Best purchase by payback time; `None` if nothing adds income.
    fn choose(&self, rate: f64) -> Option<(Choice, f64)> {
        let mut best: Option<(Choice, f64, f64)> = None;
        let mut consider = |c: Choice, cost: f64, delta: f64| {
            if delta <= 0.0 {
                return;
            }
            let wait = if self.cash >= cost {
                0.0
            } else if rate > 0.0 {
                (cost - self.cash) / rate
            } else {
                return;
            };
            let score = wait + cost / delta;
            if best.as_ref().map(|b| score < b.2).unwrap_or(true) {
                best = Some((c, cost, score));
            }
        };
        for (g, gen) in self.cfg.generators.iter().enumerate() {
            let n = self.owned[g];
            let cost = gen.base_cost * gen.growth.powi(n as i32);
            consider(
                Choice::Gen(g),
                cost,
                self.gen_rate(g, n + 1) - self.gen_rate(g, n),
            );
        }
        for (u, up) in self.cfg.upgrades.iter().enumerate() {
            if self.bought[u] {
                continue;
            }
            let delta: f64 = (0..self.owned.len())
                .filter(|&g| up.target == "all" || self.cfg.generators[g].name == up.target)
                .map(|g| self.gen_rate(g, self.owned[g]) * (up.mult - 1.0))
                .sum();
            consider(Choice::Up(u), up.cost, delta);
        }
        best.map(|(c, cost, _)| (c, cost))
    }

    /// Advance until `earned >= stop` or time runs out, recording milestones.
    fn run(&mut self, stop: f64, hits: &mut [Option<f64>]) -> GsResult<()> {
        let ms = &self.cfg.milestones;
        while self.earned < stop && self.time < self.cfg.max_time {
            let rate = self.rate();
            let (choice, cost) = match self.choose(rate) {
                Some(x) => x,
                None if rate > 0.0 => (Choice::Up(usize::MAX), f64::INFINITY),
                None => {
                    return Err(GsError::Invalid(
                        "no income and nothing affordable: progression is stuck".into(),
                    ))
                }
            };
            let need = (cost - self.cash).max(0.0);
            let mut dt = if rate > 0.0 { need / rate } else { 0.0 };
            let to_stop = (stop - self.earned) / rate.max(1e-300);
            let stopping = to_stop <= dt;
            let remaining = self.cfg.max_time - self.time;
            let capped = remaining <= dt.min(to_stop);
            dt = dt.min(to_stop).min(remaining);
            for (k, m) in ms.iter().enumerate() {
                if hits[k].is_none() && self.earned + rate * dt >= *m {
                    hits[k] = Some(self.time + ((m - self.earned) / rate.max(1e-300)).max(0.0));
                }
            }
            self.time += dt;
            self.cash += rate * dt;
            self.earned += rate * dt;
            if capped {
                self.time = self.cfg.max_time;
            }
            if stopping {
                self.earned = self.earned.max(stop);
            }
            if stopping || self.time >= self.cfg.max_time || !cost.is_finite() {
                continue;
            }
            self.cash -= cost;
            self.purchases += 1;
            match choice {
                Choice::Gen(g) => self.owned[g] += 1,
                Choice::Up(u) => {
                    self.bought[u] = true;
                    let up = &self.cfg.upgrades[u];
                    for g in 0..self.owned.len() {
                        if up.target == "all" || self.cfg.generators[g].name == up.target {
                            self.gmult[g] *= up.mult;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

pub fn analyze(cfg: &IdleConfig) -> GsResult<IdleReport> {
    if cfg.generators.is_empty() {
        return Err(GsError::Invalid("no generators".into()));
    }
    for u in &cfg.upgrades {
        if u.target != "all" && !cfg.generators.iter().any(|g| g.name == u.target) {
            return Err(GsError::Invalid(format!(
                "upgrade '{}' targets unknown generator '{}'",
                u.name, u.target
            )));
        }
    }
    let mut ms = cfg.milestones.clone();
    ms.sort_by(|a, b| a.total_cmp(b));
    let cfg_sorted = IdleConfig {
        milestones: ms,
        ..cfg.clone()
    };
    let cfg = &cfg_sorted;
    let mut hits = vec![None; cfg.milestones.len()];
    let mut sim = Sim::new(cfg, 1.0);
    let top = cfg.milestones.last().copied().unwrap_or(0.0);
    sim.run(top, &mut hits)?;

    let mut failures = Vec::new();
    let mut milestones = Vec::new();
    let (mut prev_t, mut prev_gap) = (0.0f64, None::<f64>);
    for (m, h) in cfg.milestones.iter().zip(&hits) {
        let mut flag = None;
        let gap = h.map(|t| t - prev_t);
        match (gap, prev_gap) {
            (None, _) => {
                flag = Some("not reached".to_string());
                failures.push(format!(
                    "milestone {m:.3e} not reached within {:.0}s",
                    cfg.max_time
                ));
            }
            (Some(g), Some(p)) if g > cfg.min_wall_gap && p > 0.0 && g > cfg.wall_ratio * p => {
                flag = Some(format!("wall x{:.1}", g / p));
                failures.push(format!(
                    "wall before {m:.3e}: gap {g:.0}s is x{:.1} the previous {p:.0}s",
                    g / p
                ));
            }
            (Some(g), Some(p)) if p > cfg.min_wall_gap && g < cfg.blowout_ratio * p => {
                flag = Some(format!("blowout x{:.3}", g / p));
                failures.push(format!(
                    "blowout at {m:.3e}: gap {g:.1}s vs previous {p:.0}s"
                ));
            }
            _ => {}
        }
        if let Some(t) = h {
            prev_t = *t;
            prev_gap = gap;
        }
        milestones.push(MilestoneHit {
            earned: *m,
            time: *h,
            gap,
            flag,
        });
    }

    let mut prestige = Vec::new();
    if let Some(p) = &cfg.prestige {
        let mut points = 0.0f64;
        for c in 1..=p.cycles {
            let mult = 1.0 + p.bonus_per_point * points;
            // Prestige once the run would at least double total points (min 1).
            let target_pts = points.max(1.0);
            let stop = p.threshold * target_pts * target_pts;
            let mut sim = Sim::new(cfg, mult);
            let mut scratch = vec![None; cfg.milestones.len()];
            sim.run(stop, &mut scratch)?;
            let gained = (sim.earned / p.threshold).sqrt().floor();
            if sim.earned < stop {
                failures.push(format!(
                    "prestige cycle {c} did not reach {stop:.3e} within {:.0}s",
                    cfg.max_time
                ));
                break;
            }
            prestige.push(PrestigeCycle {
                cycle: c,
                multiplier: mult,
                seconds: sim.time,
                points_gained: gained,
            });
            points += gained;
        }
    }

    Ok(IdleReport {
        name: cfg.name.clone(),
        milestones,
        purchases: sim.purchases,
        final_rate: sim.rate(),
        prestige,
        pass: failures.is_empty(),
        failures,
    })
}

fn fmt_time(s: f64) -> String {
    if s < 120.0 {
        format!("{s:.0}s")
    } else if s < 7200.0 {
        format!("{:.1}m", s / 60.0)
    } else {
        format!("{:.1}h", s / 3600.0)
    }
}

pub fn render(r: &IdleReport) -> String {
    let mut s = format!(
        "'{}': {} purchases, final income {:.3e}/s\nmilestones (total earned -> time, gap):\n",
        r.name, r.purchases, r.final_rate
    );
    for m in &r.milestones {
        s += &format!(
            "  {:>10.3e} -> {:>8} gap {:>8} {}\n",
            m.earned,
            m.time.map(fmt_time).unwrap_or_else(|| "never".into()),
            m.gap.map(fmt_time).unwrap_or_else(|| "-".into()),
            m.flag.as_deref().unwrap_or("")
        );
    }
    for p in &r.prestige {
        s += &format!(
            "  prestige {}: x{:.2} income, {} to next reset, +{} points\n",
            p.cycle,
            p.multiplier,
            fmt_time(p.seconds),
            p.points_gained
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

    fn cfg(milestones: Vec<f64>) -> IdleConfig {
        IdleConfig {
            name: "t".into(),
            start_cash: 10.0,
            base_income: 1.0,
            milestones,
            max_time: 1e6,
            wall_ratio: 4.0,
            blowout_ratio: 0.05,
            min_wall_gap: 30.0,
            generators: vec![
                Generator {
                    name: "sprout".into(),
                    base_cost: 10.0,
                    growth: 1.15,
                    rate: 1.0,
                    bonus_every: 25,
                    bonus_mult: 2.0,
                },
                Generator {
                    name: "grove".into(),
                    base_cost: 200.0,
                    growth: 1.15,
                    rate: 15.0,
                    bonus_every: 0,
                    bonus_mult: 1.0,
                },
            ],
            upgrades: vec![Upgrade {
                name: "sun".into(),
                cost: 1000.0,
                target: "all".into(),
                mult: 2.0,
            }],
            prestige: None,
        }
    }

    #[test]
    fn milestones_are_reached_in_order() {
        let r = analyze(&cfg(vec![100.0, 1e3, 1e4, 1e5])).unwrap();
        let times: Vec<f64> = r.milestones.iter().map(|m| m.time.unwrap()).collect();
        assert!(times.windows(2).all(|w| w[1] >= w[0]));
        assert!(r.purchases > 10);
    }

    #[test]
    fn unreachable_milestone_fails() {
        let mut c = cfg(vec![1e3, 1e30]);
        c.max_time = 3600.0;
        let r = analyze(&c).unwrap();
        assert!(!r.pass);
        assert!(r.milestones[1].time.is_none());
    }

    #[test]
    fn prestige_speeds_up_cycles() {
        let mut c = cfg(vec![1e3]);
        c.prestige = Some(Prestige {
            threshold: 1e5,
            bonus_per_point: 0.5,
            cycles: 3,
        });
        let r = analyze(&c).unwrap();
        assert_eq!(r.prestige.len(), 3);
        assert!(r.prestige[1].multiplier > r.prestige[0].multiplier);
    }
}
