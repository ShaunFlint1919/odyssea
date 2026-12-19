//! Link shaping model (pure, seeded, unit-testable) used by the UDP proxy.
//!
//! Per packet, per direction:
//! 1. **Pause** (blackhole) — drop everything; for reconnect tests.
//! 2. **Loss** — Bernoulli loss, or Gilbert-Elliott bursts when `burst` is set.
//! 3. **Bandwidth** — token bucket expressed as a serialization queue; tail
//!    drop when queueing delay exceeds `max_queue_ms`.
//! 4. **Latency + jitter** — uniform ±jitter, clamped ≥ 0. Unless a packet is
//!    deliberately reordered, delivery times are kept monotonic so jitter
//!    alone never reorders (that's how real paths mostly behave).
//! 5. **Reorder / duplicate** — extra delay, or a second copy.

use rc_core::rng::Rng;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct LinkProfile {
    /// One-way base latency.
    pub latency_ms: f64,
    pub jitter_ms: f64,
    pub loss: f64,
    pub duplicate: f64,
    pub reorder: f64,
    pub reorder_extra_ms: f64,
    pub bandwidth_kbps: Option<f64>,
    pub max_queue_ms: f64,
    pub burst: Option<BurstLoss>,
}

impl Default for LinkProfile {
    fn default() -> Self {
        LinkProfile {
            latency_ms: 0.0,
            jitter_ms: 0.0,
            loss: 0.0,
            duplicate: 0.0,
            reorder: 0.0,
            reorder_extra_ms: 30.0,
            bandwidth_kbps: None,
            max_queue_ms: 250.0,
            burst: None,
        }
    }
}

/// Gilbert-Elliott two-state loss: in the "bad" state packets are lost with
/// `loss_in_burst`; transitions happen per packet.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BurstLoss {
    pub p_enter: f64,
    pub p_exit: f64,
    pub loss_in_burst: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default)]
    pub description: String,
    /// Client → server.
    pub up: LinkProfile,
    /// Server → client.
    pub down: LinkProfile,
}

fn sym(desc: &str, l: LinkProfile) -> Profile {
    Profile {
        description: desc.into(),
        up: l.clone(),
        down: l,
    }
}

/// Built-in presets. `--profiles file.toml` can add or override.
pub fn presets() -> BTreeMap<String, Profile> {
    let mut m = BTreeMap::new();
    m.insert(
        "passthrough".into(),
        sym("no impairment", LinkProfile::default()),
    );
    m.insert(
        "fiber-clean".into(),
        sym(
            "~10 ms RTT wired fiber",
            LinkProfile {
                latency_ms: 5.0,
                jitter_ms: 1.0,
                ..Default::default()
            },
        ),
    );
    m.insert(
        "cable".into(),
        sym(
            "~30 ms RTT home broadband",
            LinkProfile {
                latency_ms: 15.0,
                jitter_ms: 4.0,
                loss: 0.001,
                ..Default::default()
            },
        ),
    );
    m.insert(
        "4g-jittery".into(),
        sym(
            "~70 ms RTT 4G with heavy jitter and some reordering",
            LinkProfile {
                latency_ms: 35.0,
                jitter_ms: 25.0,
                loss: 0.01,
                reorder: 0.02,
                reorder_extra_ms: 40.0,
                ..Default::default()
            },
        ),
    );
    m.insert(
        "congested-mobile".into(),
        Profile {
            description: "~160 ms RTT congested cell, 512 kbps up, bursty loss".into(),
            up: LinkProfile {
                latency_ms: 80.0,
                jitter_ms: 40.0,
                loss: 0.02,
                bandwidth_kbps: Some(512.0),
                max_queue_ms: 300.0,
                burst: Some(BurstLoss {
                    p_enter: 0.01,
                    p_exit: 0.25,
                    loss_in_burst: 0.6,
                }),
                ..Default::default()
            },
            down: LinkProfile {
                latency_ms: 80.0,
                jitter_ms: 40.0,
                loss: 0.03,
                bandwidth_kbps: Some(1500.0),
                max_queue_ms: 300.0,
                burst: Some(BurstLoss {
                    p_enter: 0.01,
                    p_exit: 0.25,
                    loss_in_burst: 0.6,
                }),
                ..Default::default()
            },
        },
    );
    m.insert(
        "packet-storm".into(),
        sym(
            "pathological: 15% loss, dupes, reordering, 80 ms jitter",
            LinkProfile {
                latency_ms: 60.0,
                jitter_ms: 80.0,
                loss: 0.15,
                duplicate: 0.05,
                reorder: 0.10,
                reorder_extra_ms: 60.0,
                burst: Some(BurstLoss {
                    p_enter: 0.02,
                    p_exit: 0.2,
                    loss_in_burst: 0.8,
                }),
                ..Default::default()
            },
        ),
    );
    m
}

pub fn load_profiles(path: Option<&std::path::Path>) -> anyhow::Result<BTreeMap<String, Profile>> {
    let mut m = presets();
    if let Some(p) = path {
        let text = std::fs::read_to_string(p)?;
        let user: BTreeMap<String, Profile> =
            toml::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
        m.extend(user);
    }
    Ok(m)
}

#[derive(Serialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinkStats {
    pub received: u64,
    pub delivered: u64,
    pub dropped_loss: u64,
    pub dropped_queue: u64,
    pub dropped_paused: u64,
    pub duplicated: u64,
    pub reordered: u64,
    pub bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Decision {
    Drop,
    /// Delivery times in ms since the proxy epoch (second is a duplicate).
    Deliver([Option<f64>; 2]),
}

#[derive(Clone, Debug)]
pub struct LinkShaper {
    pub profile: LinkProfile,
    pub paused: bool,
    pub stats: LinkStats,
    rng: Rng,
    last_delivery_ms: f64,
    link_free_at_ms: f64,
    in_burst: bool,
}

impl LinkShaper {
    pub fn new(profile: LinkProfile, seed: u64) -> Self {
        LinkShaper {
            profile,
            paused: false,
            stats: LinkStats::default(),
            rng: Rng::new(seed),
            last_delivery_ms: 0.0,
            link_free_at_ms: 0.0,
            in_burst: false,
        }
    }

    pub fn set_profile(&mut self, p: LinkProfile) {
        self.profile = p;
        self.in_burst = false;
    }

    pub fn decide(&mut self, now_ms: f64, len: usize) -> Decision {
        let p = &self.profile;
        self.stats.received += 1;
        if self.paused {
            self.stats.dropped_paused += 1;
            return Decision::Drop;
        }
        // Loss (bursty or independent).
        let lost = match p.burst {
            Some(b) => {
                self.in_burst = if self.in_burst {
                    !self.rng.chance(b.p_exit)
                } else {
                    self.rng.chance(b.p_enter)
                };
                self.rng.chance(if self.in_burst {
                    b.loss_in_burst
                } else {
                    p.loss
                })
            }
            None => self.rng.chance(p.loss),
        };
        if lost {
            self.stats.dropped_loss += 1;
            return Decision::Drop;
        }
        // Bandwidth: serialize onto the link.
        let mut base = now_ms;
        if let Some(kbps) = p.bandwidth_kbps.filter(|k| *k > 0.0) {
            let start = self.link_free_at_ms.max(now_ms);
            if start - now_ms > p.max_queue_ms {
                self.stats.dropped_queue += 1;
                return Decision::Drop;
            }
            let tx_ms = len as f64 * 8.0 / kbps;
            self.link_free_at_ms = start + tx_ms;
            base = self.link_free_at_ms;
        }
        let jitter = if p.jitter_ms > 0.0 {
            self.rng.range_f64(-p.jitter_ms, p.jitter_ms)
        } else {
            0.0
        };
        let mut at = base + (p.latency_ms + jitter).max(0.0);
        if self.rng.chance(p.reorder) {
            at += p.reorder_extra_ms;
            self.stats.reordered += 1;
        } else {
            at = at.max(self.last_delivery_ms);
            self.last_delivery_ms = at;
        }
        let dup = if self.rng.chance(p.duplicate) {
            self.stats.duplicated += 1;
            Some(at + self.rng.range_f64(0.0, p.jitter_ms.max(1.0)))
        } else {
            None
        };
        self.stats.delivered += 1 + dup.is_some() as u64;
        self.stats.bytes += len as u64 * (1 + dup.is_some() as u64);
        Decision::Deliver([Some(at), dup])
    }
}

/// Offline simulation of a constant-rate stream; used by `lag-proxy simulate`
/// and tests to sanity-check profiles without opening sockets.
#[derive(Serialize, Debug)]
pub struct SimReport {
    pub packets: u64,
    pub loss_pct: f64,
    pub dup_pct: f64,
    pub reorder_events: u64,
    pub latency_p50_ms: f64,
    pub latency_p95_ms: f64,
    pub latency_p99_ms: f64,
    pub max_consecutive_loss: u64,
}

pub fn simulate(
    profile: &LinkProfile,
    seed: u64,
    packets: u64,
    rate_hz: f64,
    size: usize,
) -> SimReport {
    let mut s = LinkShaper::new(profile.clone(), seed);
    let mut lat = Vec::with_capacity(packets as usize);
    let mut deliveries: Vec<(f64, u64)> = Vec::with_capacity(packets as usize);
    let (mut run, mut max_run) = (0u64, 0u64);
    for i in 0..packets {
        let now = i as f64 * 1000.0 / rate_hz;
        match s.decide(now, size) {
            Decision::Drop => {
                run += 1;
                max_run = max_run.max(run);
            }
            Decision::Deliver([a, _]) => {
                run = 0;
                let a = a.expect("primary delivery");
                lat.push(a - now);
                deliveries.push((a, i));
            }
        }
    }
    deliveries.sort_by(|a, b| a.0.total_cmp(&b.0));
    let reorder_events = deliveries.windows(2).filter(|w| w[1].1 < w[0].1).count() as u64;
    lat.sort_by(f64::total_cmp);
    let pct = |q: f64| {
        if lat.is_empty() {
            0.0
        } else {
            lat[((lat.len() - 1) as f64 * q).round() as usize]
        }
    };
    SimReport {
        packets,
        loss_pct: (s.stats.dropped_loss + s.stats.dropped_queue) as f64 / packets.max(1) as f64
            * 100.0,
        dup_pct: s.stats.duplicated as f64 / packets.max(1) as f64 * 100.0,
        reorder_events,
        latency_p50_ms: pct(0.5),
        latency_p95_ms: pct(0.95),
        latency_p99_ms: pct(0.99),
        max_consecutive_loss: max_run,
    }
}

/// Live control commands (text protocol on the control port).
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Profile(String),
    Set { dir: Dir, field: String, value: f64 },
    Pause(Dir),
    Resume(Dir),
    Stats,
    Show,
    List,
    Help,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Up,
    Down,
    Both,
}

pub fn parse_command(line: &str) -> Result<Command, String> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    let dir = |s: Option<&&str>| match s.copied() {
        None | Some("both") => Ok(Dir::Both),
        Some("up") => Ok(Dir::Up),
        Some("down") => Ok(Dir::Down),
        Some(o) => Err(format!("unknown direction '{o}' (up|down|both)")),
    };
    match parts.as_slice() {
        ["profile", name] => Ok(Command::Profile(name.to_string())),
        ["set", d, field, value] => Ok(Command::Set {
            dir: dir(Some(d))?,
            field: field.to_string(),
            value: value.parse().map_err(|_| format!("bad number '{value}'"))?,
        }),
        ["set", field, value] => Ok(Command::Set {
            dir: Dir::Both,
            field: field.to_string(),
            value: value.parse().map_err(|_| format!("bad number '{value}'"))?,
        }),
        ["pause", rest @ ..] => Ok(Command::Pause(dir(rest.first())?)),
        ["resume", rest @ ..] => Ok(Command::Resume(dir(rest.first())?)),
        ["stats"] => Ok(Command::Stats),
        ["show"] => Ok(Command::Show),
        ["list"] => Ok(Command::List),
        ["help"] | [] => Ok(Command::Help),
        _ => Err(format!("unknown command '{line}' (try 'help')")),
    }
}

pub fn apply_field(p: &mut LinkProfile, field: &str, v: f64) -> Result<(), String> {
    let prob = |v: f64| {
        if (0.0..=1.0).contains(&v) {
            Ok(v)
        } else {
            Err(format!("{field} must be in 0..=1"))
        }
    };
    match field {
        "latency" | "latency_ms" => p.latency_ms = v.max(0.0),
        "jitter" | "jitter_ms" => p.jitter_ms = v.max(0.0),
        "loss" => p.loss = prob(v)?,
        "duplicate" | "dup" => p.duplicate = prob(v)?,
        "reorder" => p.reorder = prob(v)?,
        "reorder_extra_ms" => p.reorder_extra_ms = v.max(0.0),
        "bandwidth" | "bandwidth_kbps" => p.bandwidth_kbps = (v > 0.0).then_some(v),
        "max_queue_ms" => p.max_queue_ms = v.max(0.0),
        _ => return Err(format!("unknown field '{field}'")),
    }
    Ok(())
}

pub const HELP: &str = "commands:
  profile <name>                 switch preset (see 'list')
  set [up|down|both] <field> <v> fields: latency jitter loss dup reorder reorder_extra_ms bandwidth max_queue_ms
  pause [up|down|both]           blackhole traffic (reconnect testing)
  resume [up|down|both]
  stats | show | list | help";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_and_close_to_configured() {
        let p = presets()["4g-jittery"].up.clone();
        let a = simulate(&p, 7, 20_000, 60.0, 64);
        let b = simulate(&p, 7, 20_000, 60.0, 64);
        assert_eq!(a.loss_pct, b.loss_pct);
        assert!((a.loss_pct - 1.0).abs() < 0.4, "loss {}", a.loss_pct);
        assert!(
            a.latency_p50_ms > 30.0 && a.latency_p50_ms < 60.0,
            "p50 {}",
            a.latency_p50_ms
        );
        assert!(a.reorder_events > 0);
    }

    #[test]
    fn jitter_alone_does_not_reorder() {
        let p = LinkProfile {
            latency_ms: 20.0,
            jitter_ms: 30.0,
            ..Default::default()
        };
        assert_eq!(simulate(&p, 1, 5000, 120.0, 32).reorder_events, 0);
    }

    #[test]
    fn bandwidth_queue_drops() {
        let p = LinkProfile {
            bandwidth_kbps: Some(64.0),
            max_queue_ms: 50.0,
            ..Default::default()
        };
        // 1200 B at 120 Hz = 1.15 Mbps into a 64 kbps link.
        assert!(simulate(&p, 1, 2000, 120.0, 1200).loss_pct > 80.0);
    }

    #[test]
    fn commands_parse() {
        assert_eq!(
            parse_command("set up loss 0.1").unwrap(),
            Command::Set {
                dir: Dir::Up,
                field: "loss".into(),
                value: 0.1
            }
        );
        assert_eq!(parse_command("pause").unwrap(), Command::Pause(Dir::Both));
        assert!(parse_command("set loss x").is_err());
    }
}
