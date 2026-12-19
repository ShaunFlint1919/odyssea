//! Bandwidth budget calculator: tick rate, players, visible entities, field
//! sizes, header overheads and input redundancy → kbps per client and server
//! egress, checked against platform caps and the path MTU.

use crate::common::{NetError, Result, UDP_IPV4_HEADER, UDP_IPV6_HEADER};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Field {
    pub name: String,
    pub bits: u32,
    /// Fraction of ticks this field changes (delta compression); default 1.
    #[serde(default = "one")]
    pub change_rate: f64,
}

fn one() -> f64 {
    1.0
}
fn default_mtu() -> usize {
    1200
}
fn default_proto() -> usize {
    12
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Scenario {
    pub name: String,
    /// Platform cap profile: mobile | console | pc | custom.
    pub platform: String,
    pub tick_rate: f64,
    pub players: u32,
    pub visible_entities: u32,
    pub fields: Vec<Field>,
    /// Snapshot send rate (Hz); defaults to tick_rate.
    #[serde(default)]
    pub snapshot_rate: Option<f64>,
    pub input_rate: f64,
    pub input_bytes: usize,
    /// Number of past inputs repeated in each input packet.
    #[serde(default = "one_u")]
    pub input_redundancy: usize,
    #[serde(default)]
    pub ipv6: bool,
    #[serde(default = "default_proto")]
    pub protocol_header_bytes: usize,
    /// Per-entity id/flags overhead in bits.
    #[serde(default = "default_entity_header")]
    pub entity_header_bits: u32,
    #[serde(default = "default_mtu")]
    pub mtu: usize,
    /// Custom caps (kbps) when platform = "custom".
    #[serde(default)]
    pub cap_down_kbps: Option<f64>,
    #[serde(default)]
    pub cap_up_kbps: Option<f64>,
    /// Server NIC egress cap in Mbps for the whole match.
    #[serde(default)]
    pub server_cap_mbps: Option<f64>,
}

fn one_u() -> usize {
    1
}
fn default_entity_header() -> u32 {
    10
}

#[derive(Debug, Deserialize)]
pub struct BudgetFile {
    #[serde(rename = "scenario")]
    pub scenarios: Vec<Scenario>,
}

/// Conservative per-client guidelines (kbps): (down, up).
pub fn platform_caps(name: &str) -> Option<(f64, f64)> {
    match name {
        "mobile" => Some((256.0, 64.0)),
        "console" => Some((1024.0, 256.0)),
        "pc" => Some((2048.0, 512.0)),
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BudgetReport {
    pub name: String,
    pub snapshot_payload_bytes: f64,
    pub fragments_per_snapshot: u32,
    pub down_kbps: f64,
    pub up_kbps: f64,
    pub server_egress_mbps: f64,
    pub server_ingress_mbps: f64,
    pub header_overhead_pct: f64,
    pub cap_down_kbps: f64,
    pub cap_up_kbps: f64,
    pub max_entities_within_cap: u32,
    pub violations: Vec<String>,
    pub pass: bool,
}

impl Scenario {
    fn caps(&self) -> Result<(f64, f64)> {
        if self.platform == "custom" {
            match (self.cap_down_kbps, self.cap_up_kbps) {
                (Some(d), Some(u)) => Ok((d, u)),
                _ => Err(NetError::Invalid(format!(
                    "{}: platform 'custom' needs cap_down_kbps and cap_up_kbps",
                    self.name
                ))),
            }
        } else {
            platform_caps(&self.platform).ok_or_else(|| {
                NetError::Invalid(format!(
                    "{}: unknown platform '{}' (mobile|console|pc|custom)",
                    self.name, self.platform
                ))
            })
        }
    }

    fn ip_header(&self) -> usize {
        if self.ipv6 {
            UDP_IPV6_HEADER
        } else {
            UDP_IPV4_HEADER
        }
    }

    /// Bytes of entity payload in one snapshot for `entities` visible entities.
    fn payload_bytes(&self, entities: u32) -> f64 {
        let per_entity: f64 = self
            .fields
            .iter()
            .map(|f| f64::from(f.bits) * f.change_rate.clamp(0.0, 1.0) + 1.0) // +1 changed bit
            .sum::<f64>()
            + f64::from(self.entity_header_bits);
        (per_entity * f64::from(entities) / 8.0).ceil()
    }

    /// (down kbps, fragments) for `entities` visible entities.
    fn down(&self, entities: u32) -> (f64, u32) {
        let rate = self.snapshot_rate.unwrap_or(self.tick_rate);
        let payload = self.payload_bytes(entities);
        let room = (self
            .mtu
            .saturating_sub(self.ip_header() + self.protocol_header_bytes))
        .max(1);
        let frags = ((payload / room as f64).ceil() as u32).max(1);
        let wire =
            payload + f64::from(frags) * (self.ip_header() + self.protocol_header_bytes) as f64;
        (wire * 8.0 * rate / 1000.0, frags)
    }
}

pub fn evaluate(s: &Scenario) -> Result<BudgetReport> {
    if s.tick_rate <= 0.0 || s.input_rate <= 0.0 || s.players == 0 || s.fields.is_empty() {
        return Err(NetError::Invalid(format!(
            "{}: tick_rate, input_rate, players and fields must be positive/non-empty",
            s.name
        )));
    }
    let (cap_down, cap_up) = s.caps()?;
    let (down, frags) = s.down(s.visible_entities);
    let hdr = (s.ip_header() + s.protocol_header_bytes) as f64;
    let up_packet = hdr + (s.input_bytes * s.input_redundancy.max(1)) as f64;
    let up = up_packet * 8.0 * s.input_rate / 1000.0;
    let rate = s.snapshot_rate.unwrap_or(s.tick_rate);
    let header_bits = (f64::from(frags) * hdr * rate + hdr * s.input_rate) * 8.0 / 1000.0;
    let egress = down * f64::from(s.players) / 1000.0;
    let ingress = up * f64::from(s.players) / 1000.0;
    // largest entity count that keeps the down link under the cap (binary search)
    let (mut lo, mut hi) = (0u32, 1u32 << 20);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if s.down(mid).0 <= cap_down {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut violations = Vec::new();
    if down > cap_down {
        violations.push(format!(
            "downstream {down:.1} kbps > cap {cap_down:.0} kbps"
        ));
    }
    if up > cap_up {
        violations.push(format!("upstream {up:.1} kbps > cap {cap_up:.0} kbps"));
    }
    if frags > 1 {
        violations.push(format!(
            "snapshot needs {frags} fragments at MTU {} (send rate {rate} Hz)",
            s.mtu
        ));
    }
    if let Some(cap) = s.server_cap_mbps {
        if egress > cap {
            violations.push(format!("server egress {egress:.2} Mbps > cap {cap} Mbps"));
        }
    }
    Ok(BudgetReport {
        name: s.name.clone(),
        snapshot_payload_bytes: s.payload_bytes(s.visible_entities),
        fragments_per_snapshot: frags,
        down_kbps: down,
        up_kbps: up,
        server_egress_mbps: egress,
        server_ingress_mbps: ingress,
        header_overhead_pct: 100.0 * header_bits / (down + up).max(1e-9),
        cap_down_kbps: cap_down,
        cap_up_kbps: cap_up,
        max_entities_within_cap: lo,
        pass: violations.is_empty(),
        violations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scen(entities: u32, platform: &str) -> Scenario {
        Scenario {
            name: "t".into(),
            platform: platform.into(),
            tick_rate: 30.0,
            players: 16,
            visible_entities: entities,
            fields: vec![
                Field {
                    name: "pos".into(),
                    bits: 48,
                    change_rate: 0.8,
                },
                Field {
                    name: "yaw".into(),
                    bits: 8,
                    change_rate: 0.5,
                },
            ],
            snapshot_rate: Some(20.0),
            input_rate: 60.0,
            input_bytes: 6,
            input_redundancy: 3,
            ipv6: false,
            protocol_header_bytes: 12,
            entity_header_bits: 10,
            mtu: 1200,
            cap_down_kbps: None,
            cap_up_kbps: None,
            server_cap_mbps: None,
        }
    }

    #[test]
    fn hand_computed_upstream() {
        let r = evaluate(&scen(10, "pc")).unwrap();
        // (28 + 12 + 18) bytes * 8 * 60 Hz = 27.84 kbps
        assert!((r.up_kbps - 27.84).abs() < 1e-9);
        assert!(r.pass);
        assert!(r.max_entities_within_cap > 10);
    }

    #[test]
    fn mobile_cap_violated_by_many_entities() {
        let r = evaluate(&scen(400, "mobile")).unwrap();
        assert!(!r.pass);
        assert!(r.fragments_per_snapshot > 1);
        let max = r.max_entities_within_cap;
        assert!(evaluate(&scen(max, "mobile")).unwrap().down_kbps <= 256.0);
    }

    #[test]
    fn unknown_platform_errors() {
        assert!(evaluate(&scen(10, "toaster")).is_err());
    }
}
