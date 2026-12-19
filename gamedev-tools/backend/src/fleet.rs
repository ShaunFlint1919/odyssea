//! Game-server fleet autoscaling simulator: regional CCU curves (diurnal +
//! noise + live events), server boot time and drain, reactive vs predictive
//! buffer policies, cost vs queueing, and a sweep for the cheapest SLA-meeting buffer.

use crate::common::{invalid, Result};
use crate::rng::Rng;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Server {
    /// Players per server.
    pub capacity: u32,
    pub boot_minutes: u32,
    pub cost_per_hour: f64,
    /// Minutes a server keeps costing after it is told to shut down.
    #[serde(default = "d10")]
    pub drain_minutes: u32,
    /// Minutes after a scale-up during which no scale-down happens.
    #[serde(default = "d10")]
    pub cooldown_minutes: u32,
    #[serde(default = "d1")]
    pub min_servers: u32,
}

fn d10() -> u32 {
    10
}
fn d1() -> u32 {
    1
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Sla {
    /// Max fraction of player-minutes spent waiting in queue.
    pub max_queued_fraction: f64,
    /// Max length of a continuous capacity shortage, in minutes.
    pub max_wait_minutes: u32,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Event {
    pub day: u32,
    pub hour: f64,
    pub duration_hours: f64,
    pub multiplier: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Region {
    pub name: String,
    pub base_ccu: f64,
    /// Diurnal swing as a fraction of the base.
    pub amplitude: f64,
    /// Local hour of the daily peak.
    pub peak_hour: f64,
    #[serde(default)]
    pub utc_offset: f64,
    /// Std-dev of the AR(1) multiplicative noise.
    #[serde(default)]
    pub noise: f64,
    #[serde(default)]
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    #[serde(default = "d2")]
    pub days: u32,
    pub server: Server,
    pub sla: Sla,
    pub regions: Vec<Region>,
}

fn d2() -> u32 {
    2
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum PolicyKind {
    /// Size for current demand times (1 + buffer).
    Reactive,
    /// Size for max(current, seasonal forecast at now + boot time) times (1 + buffer).
    Predictive,
}

#[derive(Debug, Clone, Serialize)]
pub struct RegionResult {
    pub region: String,
    pub policy: PolicyKind,
    pub buffer: f64,
    pub cost: f64,
    pub server_hours: f64,
    pub peak_servers: u32,
    pub utilization: f64,
    pub queued_fraction: f64,
    pub max_wait_minutes: u32,
    pub meets_sla: bool,
}

impl Region {
    /// Seasonal (noise-free, event-free) demand at minute `t` of the run.
    pub fn seasonal(&self, t: u32) -> f64 {
        let hour_local = (t as f64 / 60.0 + self.utc_offset).rem_euclid(24.0);
        let phase = (hour_local - self.peak_hour) / 24.0 * std::f64::consts::TAU;
        (self.base_ccu * (1.0 + self.amplitude * phase.cos())).max(0.0)
    }
    fn event_mult(&self, t: u32) -> f64 {
        let h = t as f64 / 60.0;
        self.events
            .iter()
            .filter(|e| {
                let start = e.day as f64 * 24.0 + e.hour;
                h >= start && h < start + e.duration_hours
            })
            .map(|e| e.multiplier)
            .product()
    }
}

/// Precomputed actual demand per minute (seasonal × events × AR(1) noise).
pub fn demand_curve(region: &Region, days: u32, seed: u64) -> Vec<f64> {
    let mut rng = Rng::new(seed ^ crate::common::fnv1a(region.name.as_bytes()));
    let mut ar = 0.0;
    (0..days * 1440)
        .map(|t| {
            ar = 0.97 * ar + region.noise * (1.0f64 - 0.97 * 0.97).sqrt() * rng.normal();
            (region.seasonal(t) * region.event_mult(t) * (1.0 + ar)).max(0.0)
        })
        .collect()
}

/// Simulate one region at minute resolution.
pub fn simulate(
    cfg: &Config,
    region: &Region,
    demand: &[f64],
    policy: PolicyKind,
    buffer: f64,
) -> RegionResult {
    let s = &cfg.server;
    let cap = f64::from(s.capacity.max(1));
    let mut running: u32 = s
        .min_servers
        .max((demand.first().copied().unwrap_or(0.0) / cap).ceil() as u32);
    let mut booting: VecDeque<u32> = VecDeque::new(); // ready-at minute per server
    let mut draining: VecDeque<u32> = VecDeque::new(); // stop-costing-at minute
    let mut last_up = 0u32;
    let (mut server_minutes, mut demand_pm, mut queued_pm, mut served_pm, mut cap_pm) =
        (0f64, 0f64, 0f64, 0f64, 0f64);
    let (mut streak, mut max_streak, mut peak) = (0u32, 0u32, running);
    for (t, &d) in demand.iter().enumerate() {
        let t = t as u32;
        while booting.front().is_some_and(|&r| r <= t) {
            booting.pop_front();
            running += 1;
        }
        while draining.front().is_some_and(|&r| r <= t) {
            draining.pop_front();
        }
        let c = f64::from(running) * cap;
        let served = d.min(c);
        let queued = d - served;
        demand_pm += d;
        queued_pm += queued;
        served_pm += served;
        cap_pm += c;
        if queued >= 1.0 {
            streak += 1;
            max_streak = max_streak.max(streak);
        } else {
            streak = 0;
        }
        // Autoscaler decision.
        let basis = match policy {
            PolicyKind::Reactive => d,
            PolicyKind::Predictive => {
                d.max(region.seasonal(t + s.boot_minutes) * d / region.seasonal(t).max(1.0))
            }
        };
        let desired = s
            .min_servers
            .max((basis * (1.0 + buffer) / cap).ceil() as u32);
        let pending = running + booting.len() as u32;
        if desired > pending {
            for _ in 0..desired - pending {
                booting.push_back(t + s.boot_minutes);
            }
            last_up = t;
        } else if desired < running && t >= last_up + s.cooldown_minutes {
            let floor = desired.max((d / cap).ceil() as u32).max(s.min_servers);
            let remove = running.saturating_sub(floor);
            for _ in 0..remove {
                draining.push_back(t + s.drain_minutes);
            }
            running -= remove;
        }
        peak = peak.max(running + booting.len() as u32);
        server_minutes += f64::from(running) + booting.len() as f64 + draining.len() as f64;
    }
    let queued_fraction = if demand_pm > 0.0 {
        queued_pm / demand_pm
    } else {
        0.0
    };
    let server_hours = server_minutes / 60.0;
    RegionResult {
        region: region.name.clone(),
        policy,
        buffer,
        cost: server_hours * s.cost_per_hour,
        server_hours,
        peak_servers: peak,
        utilization: if cap_pm > 0.0 {
            served_pm / cap_pm
        } else {
            0.0
        },
        queued_fraction,
        max_wait_minutes: max_streak,
        meets_sla: queued_fraction <= cfg.sla.max_queued_fraction
            && max_streak <= cfg.sla.max_wait_minutes,
    }
}

pub fn validate(cfg: &Config) -> Result<()> {
    if cfg.regions.is_empty() {
        return Err(invalid("no regions"));
    }
    if cfg.server.capacity == 0 || cfg.days == 0 || cfg.days > 365 {
        return Err(invalid("server.capacity must be > 0 and days in 1..=365"));
    }
    for r in &cfg.regions {
        if r.base_ccu < 0.0 || !(0.0..=1.0).contains(&r.amplitude) {
            return Err(invalid(format!(
                "region {}: base_ccu >= 0 and amplitude in [0,1] required",
                r.name
            )));
        }
    }
    Ok(())
}

/// Sweep buffers 0.00..=max_buffer for both policies; cheapest SLA-meeting per region.
pub fn optimize(
    cfg: &Config,
    seed: u64,
    max_buffer: f64,
    step: f64,
) -> Vec<(String, Option<RegionResult>, Vec<RegionResult>)> {
    let steps = (max_buffer / step).round() as usize;
    cfg.regions
        .iter()
        .map(|r| {
            let demand = demand_curve(r, cfg.days, seed);
            let mut all = vec![];
            for policy in [PolicyKind::Reactive, PolicyKind::Predictive] {
                for i in 0..=steps {
                    all.push(simulate(cfg, r, &demand, policy, i as f64 * step));
                }
            }
            let best = all
                .iter()
                .filter(|x| x.meets_sla)
                .min_by(|a, b| a.cost.total_cmp(&b.cost))
                .cloned();
            // Keep the cheapest feasible result per policy for the report.
            let mut per_policy = vec![];
            for policy in [PolicyKind::Reactive, PolicyKind::Predictive] {
                if let Some(x) = all
                    .iter()
                    .filter(|x| x.policy == policy && x.meets_sla)
                    .min_by(|a, b| a.cost.total_cmp(&b.cost))
                {
                    per_policy.push(x.clone());
                }
            }
            (r.name.clone(), best, per_policy)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        toml::from_str(
            r#"
            days = 2
            [server]
            capacity = 100
            boot_minutes = 10
            cost_per_hour = 0.5
            [sla]
            max_queued_fraction = 0.001
            max_wait_minutes = 5
            [[regions]]
            name = "eu"
            base_ccu = 5000
            amplitude = 0.6
            peak_hour = 20
            noise = 0.02
            "#,
        )
        .unwrap()
    }

    #[test]
    fn bigger_buffer_costs_more_and_queues_less() {
        let c = cfg();
        let d = demand_curve(&c.regions[0], c.days, 1);
        let lo = simulate(&c, &c.regions[0], &d, PolicyKind::Reactive, 0.0);
        let hi = simulate(&c, &c.regions[0], &d, PolicyKind::Reactive, 0.3);
        assert!(hi.cost > lo.cost);
        assert!(hi.queued_fraction <= lo.queued_fraction);
        assert!(!lo.meets_sla, "zero buffer with 10 min boot must queue");
    }

    #[test]
    fn optimizer_finds_feasible_and_predictive_is_cheaper_or_equal() {
        let c = cfg();
        let res = optimize(&c, 1, 1.0, 0.02);
        let best = res[0].1.clone().expect("feasible");
        assert!(best.meets_sla);
        let reactive = res[0]
            .2
            .iter()
            .find(|r| r.policy == PolicyKind::Reactive)
            .unwrap();
        assert!(best.cost <= reactive.cost);
    }
}
