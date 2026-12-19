//! Vehicle & pickup tuning validation and diffing.
//!
//! Checks run in three layers:
//! 1. **Schema** — parse with line/column errors, schema version compatibility.
//! 2. **Bounds** — every scalar within designer-configured min/max.
//! 3. **Balance** — cross-field and cross-vehicle rules (class speed bands,
//!    power-index outliers, nitro economy, pickup timing, unlock ordering).

use rc_core::diag::Diagnostic;
use rc_core::vehicle::{PickupKind, TuningFile, VehicleClass, TUNING_SCHEMA};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct Rules {
    /// field name → [min, max]
    pub bounds: BTreeMap<String, [f32; 2]>,
    /// class → top speed band [min, max] in m/s
    pub class_top_speed: BTreeMap<VehicleClass, [f32; 2]>,
    /// Allowed deviation of top_speed*acceleration from the class mean.
    pub power_index_tolerance: f32,
    /// Full-tank boost seconds [min, max].
    pub boost_seconds: [f32; 2],
    /// Seconds to recharge an empty tank [min, max].
    pub recharge_seconds: [f32; 2],
    /// pickup kind → magnitude bounds
    pub pickup_magnitude: BTreeMap<PickupKind, [f32; 2]>,
    pub min_respawn_s: f32,
}

impl Default for Rules {
    fn default() -> Self {
        let bounds = [
            ("top_speed", [10.0, 60.0]),
            ("acceleration", [4.0, 40.0]),
            ("braking", [8.0, 60.0]),
            ("drag", [0.05, 2.0]),
            ("steer_rate_deg", [60.0, 400.0]),
            ("grip", [1.0, 30.0]),
            ("drift_grip", [0.2, 15.0]),
            ("nitro_capacity", [0.5, 8.0]),
            ("nitro_recharge", [0.05, 2.0]),
            ("nitro_accel", [0.0, 40.0]),
            ("nitro_top_speed_mul", [1.0, 1.6]),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
        Rules {
            bounds,
            class_top_speed: [
                (VehicleClass::Rookie, [18.0, 28.0]),
                (VehicleClass::Pro, [24.0, 34.0]),
                (VehicleClass::Elite, [30.0, 45.0]),
            ]
            .into_iter()
            .collect(),
            power_index_tolerance: 0.25,
            boost_seconds: [1.0, 5.0],
            recharge_seconds: [4.0, 20.0],
            pickup_magnitude: [
                (PickupKind::NitroCan, [0.1, 1.0]),
                (PickupKind::BoostPad, [0.0, 2.0]),
                (PickupKind::Shield, [0.0, 2.0]),
            ]
            .into_iter()
            .collect(),
            min_respawn_s: 0.25,
        }
    }
}

impl Rules {
    pub fn load(path: &std::path::Path) -> anyhow::Result<Rules> {
        let text = std::fs::read_to_string(path)?;
        // Merge over defaults so a rules file can override just a few keys.
        let user: Rules =
            toml::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        let mut r = Rules::default();
        r.bounds.extend(user.bounds);
        r.class_top_speed.extend(user.class_top_speed);
        r.pickup_magnitude.extend(user.pickup_magnitude);
        r.power_index_tolerance = user.power_index_tolerance;
        r.boost_seconds = user.boost_seconds;
        r.recharge_seconds = user.recharge_seconds;
        r.min_respawn_s = user.min_respawn_s;
        Ok(r)
    }
}

pub fn validate(t: &TuningFile, rules: &Rules) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    // --- Schema version --------------------------------------------------
    match t.schema() {
        None => d.push(
            Diagnostic::error(
                "E001",
                format!("schema_version '{}' is not MAJOR.MINOR", t.schema_version),
            )
            .at("schema_version"),
        ),
        Some((maj, min)) => {
            let (smaj, smin) = TUNING_SCHEMA;
            if maj != smaj {
                d.push(
                    Diagnostic::error(
                        "E001",
                        format!("schema major {maj} is incompatible with supported {smaj}.x"),
                    )
                    .at("schema_version")
                    .hint("migrate the file or use a matching toolkit release"),
                );
            } else if min > smin {
                d.push(
                    Diagnostic::error(
                        "E002",
                        format!("schema {maj}.{min} is newer than supported {smaj}.{smin}"),
                    )
                    .at("schema_version")
                    .hint("update the toolkit; newer fields would otherwise be ignored"),
                );
            } else if min < smin {
                d.push(Diagnostic::info(
                    "I003",
                    format!(
                        "schema {maj}.{min} is older than {smaj}.{smin}; defaults fill new fields"
                    ),
                ));
            }
        }
    }
    if t.vehicles.is_empty() {
        d.push(Diagnostic::error("E010", "no vehicles defined"));
    }

    // --- Per-vehicle -------------------------------------------------------
    let mut seen = HashSet::new();
    for v in &t.vehicles {
        let loc = format!("vehicles.{}", v.id);
        if !seen.insert(v.id.as_str()) {
            d.push(Diagnostic::error("E010", format!("duplicate vehicle id '{}'", v.id)).at(&loc));
        }
        if v.id.is_empty()
            || !v
                .id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            d.push(Diagnostic::warning("W011", "ids should be lower_snake_case ASCII").at(&loc));
        }
        let s = &v.stats;
        for (name, value) in s.fields() {
            if !value.is_finite() {
                d.push(
                    Diagnostic::error("E021", format!("{name} is not a finite number"))
                        .at(format!("{loc}.{name}")),
                );
                continue;
            }
            if let Some([lo, hi]) = rules.bounds.get(name) {
                if value < *lo || value > *hi {
                    d.push(
                        Diagnostic::error("E020", format!("{name} = {value} outside [{lo}, {hi}]"))
                            .at(format!("{loc}.{name}")),
                    );
                }
            }
        }
        for (sname, g) in [
            ("asphalt", s.surface_grip.asphalt),
            ("dirt", s.surface_grip.dirt),
            ("sand", s.surface_grip.sand),
            ("indoor", s.surface_grip.indoor),
            ("verge", s.surface_grip.verge),
        ] {
            if !(0.1..=1.5).contains(&g) {
                d.push(
                    Diagnostic::error("E022", format!("surface grip {g} outside [0.1, 1.5]"))
                        .at(format!("{loc}.surface_grip.{sname}")),
                );
            }
        }
        if s.drift_grip >= s.grip {
            d.push(
                Diagnostic::error(
                    "E030",
                    format!(
                        "drift_grip {} must be lower than grip {}",
                        s.drift_grip, s.grip
                    ),
                )
                .at(&loc)
                .hint("otherwise holding drift makes the car grip *more*"),
            );
        }
        if s.braking < s.acceleration * 0.8 {
            d.push(
                Diagnostic::warning(
                    "W032",
                    "braking is much weaker than acceleration; cars will overshoot corners",
                )
                .at(&loc),
            );
        }
        if s.acceleration / s.drag.max(1e-3) < s.top_speed {
            d.push(
                Diagnostic::warning(
                    "W033",
                    format!(
                        "drag-limited speed {:.1} m/s is below top_speed {}; top speed is unreachable",
                        s.acceleration / s.drag.max(1e-3),
                        s.top_speed
                    ),
                )
                .at(&loc),
            );
        }
        if let Some([lo, hi]) = rules.class_top_speed.get(&v.class) {
            if s.top_speed < *lo || s.top_speed > *hi {
                d.push(
                    Diagnostic::error(
                        "E040",
                        format!(
                            "top_speed {} outside the {} band [{lo}, {hi}]",
                            s.top_speed,
                            v.class.as_str()
                        ),
                    )
                    .at(&loc),
                );
            }
        }
        let boost = s.nitro_capacity;
        if boost < rules.boost_seconds[0] || boost > rules.boost_seconds[1] {
            d.push(
                Diagnostic::warning(
                    "W050",
                    format!(
                        "full tank lasts {boost:.1} s, outside [{}, {}] s",
                        rules.boost_seconds[0], rules.boost_seconds[1]
                    ),
                )
                .at(&loc),
            );
        }
        let recharge = s.nitro_capacity / s.nitro_recharge.max(1e-3);
        if recharge < rules.recharge_seconds[0] || recharge > rules.recharge_seconds[1] {
            d.push(
                Diagnostic::warning(
                    "W051",
                    format!(
                        "empty→full recharge takes {recharge:.1} s, outside [{}, {}] s",
                        rules.recharge_seconds[0], rules.recharge_seconds[1]
                    ),
                )
                .at(&loc),
            );
        }
    }

    // --- Cross-vehicle balance ----------------------------------------------
    let mut by_class: BTreeMap<VehicleClass, Vec<(&str, f32, f32, u32)>> = BTreeMap::new();
    for v in &t.vehicles {
        by_class.entry(v.class).or_default().push((
            &v.id,
            v.stats.top_speed * v.stats.acceleration,
            v.stats.max_speed(),
            v.unlock_level,
        ));
    }
    for (class, list) in &by_class {
        if list.len() < 2 {
            continue;
        }
        let mean = list.iter().map(|x| x.1).sum::<f32>() / list.len() as f32;
        for (id, pi, _, _) in list {
            let dev = (pi - mean) / mean;
            if dev.abs() > rules.power_index_tolerance {
                d.push(
                    Diagnostic::warning(
                        "W042",
                        format!(
                            "power index {pi:.0} is {:+.0}% from the {} class mean {mean:.0}",
                            dev * 100.0,
                            class.as_str()
                        ),
                    )
                    .at(format!("vehicles.{id}")),
                );
            }
        }
    }
    let class_max = |c| {
        by_class
            .get(&c)
            .map(|l| l.iter().map(|x| x.2).fold(0.0f32, f32::max))
    };
    let class_min_unlock = |c| by_class.get(&c).and_then(|l| l.iter().map(|x| x.3).min());
    let class_max_unlock = |c| by_class.get(&c).and_then(|l| l.iter().map(|x| x.3).max());
    for w in VehicleClass::ALL.windows(2) {
        if let (Some(lo), Some(hi)) = (class_max(w[0]), class_max(w[1])) {
            if lo > hi {
                d.push(Diagnostic::warning(
                    "W041",
                    format!(
                        "fastest {} car ({lo:.1} m/s boosted) beats fastest {} car ({hi:.1})",
                        w[0].as_str(),
                        w[1].as_str()
                    ),
                ));
            }
        }
        if let (Some(lo_max), Some(hi_min)) = (class_max_unlock(w[0]), class_min_unlock(w[1])) {
            if hi_min < lo_max {
                d.push(Diagnostic::warning(
                    "W070",
                    format!("a {} car unlocks at level {hi_min}, before the last {} car (level {lo_max})", w[1].as_str(), w[0].as_str()),
                ));
            }
        }
    }

    // --- Pickups -----------------------------------------------------------
    let mut kinds = HashSet::new();
    for p in &t.pickups {
        let loc = format!("pickups.{}", p.kind.as_str());
        if !kinds.insert(p.kind) {
            d.push(Diagnostic::error("E060", "pickup kind defined twice").at(&loc));
        }
        if p.duration_s > 0.0 && p.cooldown_s < p.duration_s {
            d.push(
                Diagnostic::error(
                    "E061",
                    format!("cooldown {} s is shorter than duration {} s (effects can be chained indefinitely)", p.cooldown_s, p.duration_s),
                )
                .at(&loc),
            );
        }
        if p.respawn_s < rules.min_respawn_s {
            d.push(
                Diagnostic::error(
                    "E062",
                    format!(
                        "respawn {} s below minimum {} s",
                        p.respawn_s, rules.min_respawn_s
                    ),
                )
                .at(&loc),
            );
        }
        if let Some([lo, hi]) = rules.pickup_magnitude.get(&p.kind) {
            if p.magnitude < *lo || p.magnitude > *hi {
                d.push(
                    Diagnostic::error(
                        "E063",
                        format!("magnitude {} outside [{lo}, {hi}]", p.magnitude),
                    )
                    .at(&loc),
                );
            }
        }
        if [p.magnitude, p.duration_s, p.respawn_s, p.cooldown_s]
            .iter()
            .any(|v| !v.is_finite() || *v < 0.0)
        {
            d.push(
                Diagnostic::error("E021", "pickup values must be finite and non-negative").at(&loc),
            );
        }
    }
    for k in PickupKind::ALL {
        if !kinds.contains(&k) {
            d.push(Diagnostic::info(
                "I064",
                format!(
                    "no tuning for pickup '{}'; tracks spawning it will ignore it",
                    k.as_str()
                ),
            ));
        }
    }
    d
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Change {
    pub path: String,
    pub old: Option<String>,
    pub new: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pct: Option<f64>,
}

impl std::fmt::Display for Change {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.old, &self.new) {
            (None, Some(n)) => write!(f, "+ {} = {n}", self.path),
            (Some(o), None) => write!(f, "- {} (was {o})", self.path),
            (Some(o), Some(n)) => {
                write!(f, "~ {}: {o} -> {n}", self.path)?;
                if let Some(p) = self.pct {
                    write!(f, " ({p:+.1}%)")?;
                }
                Ok(())
            }
            (None, None) => Ok(()),
        }
    }
}

/// Field-level diff between two tuning files (stable ordering).
pub fn diff(old: &TuningFile, new: &TuningFile) -> Vec<Change> {
    let mut out = Vec::new();
    let num = |path: String, a: f32, b: f32, out: &mut Vec<Change>| {
        if a != b {
            let pct = (a != 0.0).then(|| ((b - a) / a * 100.0) as f64);
            out.push(Change {
                path,
                old: Some(a.to_string()),
                new: Some(b.to_string()),
                pct,
            });
        }
    };
    if old.schema_version != new.schema_version {
        out.push(Change {
            path: "schema_version".into(),
            old: Some(old.schema_version.clone()),
            new: Some(new.schema_version.clone()),
            pct: None,
        });
    }
    for o in &old.vehicles {
        match new.vehicle(&o.id) {
            None => out.push(Change {
                path: format!("vehicles.{}", o.id),
                old: Some(o.class.as_str().into()),
                new: None,
                pct: None,
            }),
            Some(n) => {
                if o.class != n.class {
                    out.push(Change {
                        path: format!("vehicles.{}.class", o.id),
                        old: Some(o.class.as_str().into()),
                        new: Some(n.class.as_str().into()),
                        pct: None,
                    });
                }
                if o.unlock_level != n.unlock_level {
                    num(
                        format!("vehicles.{}.unlock_level", o.id),
                        o.unlock_level as f32,
                        n.unlock_level as f32,
                        &mut out,
                    );
                }
                for ((name, a), (_, b)) in o.stats.fields().into_iter().zip(n.stats.fields()) {
                    num(format!("vehicles.{}.{name}", o.id), a, b, &mut out);
                }
                for (sn, a, b) in [
                    (
                        "asphalt",
                        o.stats.surface_grip.asphalt,
                        n.stats.surface_grip.asphalt,
                    ),
                    ("dirt", o.stats.surface_grip.dirt, n.stats.surface_grip.dirt),
                    ("sand", o.stats.surface_grip.sand, n.stats.surface_grip.sand),
                    (
                        "indoor",
                        o.stats.surface_grip.indoor,
                        n.stats.surface_grip.indoor,
                    ),
                    (
                        "verge",
                        o.stats.surface_grip.verge,
                        n.stats.surface_grip.verge,
                    ),
                ] {
                    num(
                        format!("vehicles.{}.surface_grip.{sn}", o.id),
                        a,
                        b,
                        &mut out,
                    );
                }
            }
        }
    }
    for n in &new.vehicles {
        if old.vehicle(&n.id).is_none() {
            out.push(Change {
                path: format!("vehicles.{}", n.id),
                old: None,
                new: Some(n.class.as_str().into()),
                pct: None,
            });
        }
    }
    for k in PickupKind::ALL {
        match (old.pickup(k), new.pickup(k)) {
            (Some(a), Some(b)) => {
                let base = format!("pickups.{}", k.as_str());
                num(
                    format!("{base}.magnitude"),
                    a.magnitude,
                    b.magnitude,
                    &mut out,
                );
                num(
                    format!("{base}.duration_s"),
                    a.duration_s,
                    b.duration_s,
                    &mut out,
                );
                num(
                    format!("{base}.respawn_s"),
                    a.respawn_s,
                    b.respawn_s,
                    &mut out,
                );
                num(
                    format!("{base}.cooldown_s"),
                    a.cooldown_s,
                    b.cooldown_s,
                    &mut out,
                );
            }
            (None, Some(_)) => out.push(Change {
                path: format!("pickups.{}", k.as_str()),
                old: None,
                new: Some("defined".into()),
                pct: None,
            }),
            (Some(_), None) => out.push(Change {
                path: format!("pickups.{}", k.as_str()),
                old: Some("defined".into()),
                new: None,
                pct: None,
            }),
            (None, None) => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rc_core::diag::has_errors;

    fn load(name: &str) -> TuningFile {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/tuning")
            .join(name);
        TuningFile::load(&p).unwrap()
    }

    #[test]
    fn fixture_is_clean() {
        let d = validate(&load("vehicles.json"), &Rules::default());
        assert!(!has_errors(&d), "{d:#?}");
    }

    #[test]
    fn broken_fixture_reports_expected_codes() {
        let d = validate(&load("vehicles_broken.json"), &Rules::default());
        for code in ["E010", "E020", "E030", "E040", "E061"] {
            assert!(d.iter().any(|x| x.code == code), "missing {code}: {d:#?}");
        }
    }

    #[test]
    fn diff_reports_percentages() {
        let a = load("vehicles.json");
        let mut b = a.clone();
        b.vehicles[0].stats.top_speed = 26.4;
        let ch = diff(&a, &b);
        assert_eq!(ch.len(), 1);
        assert!((ch[0].pct.unwrap() - 10.0).abs() < 0.01);
    }
}
