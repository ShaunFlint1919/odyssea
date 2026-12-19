//! Remote-config diff and rollout planner: typed diff between two environment
//! configs (JSON), glob-based risk classification with numeric-magnitude
//! escalation, kill-switch presence checks and a staged rollout plan.

use crate::common::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Low,
    Medium,
    High,
}

impl Risk {
    fn bump(self) -> Risk {
        match self {
            Risk::Low => Risk::Medium,
            _ => Risk::High,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RiskRules {
    #[serde(default)]
    pub high: Vec<String>,
    #[serde(default)]
    pub medium: Vec<String>,
    /// Relative numeric change above which risk is bumped one level.
    #[serde(default = "default_esc")]
    pub numeric_change_escalation: f64,
}

fn default_esc() -> f64 {
    0.5
}

#[derive(Debug, Clone, Deserialize)]
pub struct Rollout {
    pub high: Vec<u32>,
    pub medium: Vec<u32>,
    pub low: Vec<u32>,
    #[serde(default)]
    pub hold_hours: BTreeMap<String, u32>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct KillSwitch {
    #[serde(default)]
    pub required_for: Vec<String>,
    #[serde(default = "default_depth")]
    pub depth: usize,
    #[serde(default = "default_suffix")]
    pub suffix: String,
}

fn default_depth() -> usize {
    2
}
fn default_suffix() -> String {
    "enabled".into()
}

#[derive(Debug, Clone, Deserialize)]
pub struct Rules {
    pub risk: RiskRules,
    pub rollout: Rollout,
    #[serde(default)]
    pub kill_switch: Option<KillSwitch>,
    #[serde(default = "yes")]
    pub forbid_type_change: bool,
    #[serde(default = "yes")]
    pub forbid_high_risk_removal: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
pub struct Change {
    pub key: String,
    pub kind: String,
    pub from: Option<Value>,
    pub to: Option<Value>,
    pub risk: Risk,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Stage {
    pub percent: u32,
    pub start_hour: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub changes: Vec<Change>,
    pub overall_risk: Option<Risk>,
    pub stages: Vec<Stage>,
    pub failures: Vec<String>,
}

/// `*` matches any run of characters (including dots); everything else is literal.
pub fn glob(pattern: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut pi, mut ti, mut star, mut mark) = (0, 0, None, 0);
    while ti < t.len() {
        if pi < p.len() && p[pi] != '*' && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// Flatten nested objects into dotted keys; arrays and scalars are leaves.
pub fn flatten(v: &Value) -> BTreeMap<String, Value> {
    fn go(prefix: &str, v: &Value, out: &mut BTreeMap<String, Value>) {
        match v {
            Value::Object(m) if !m.is_empty() => {
                for (k, c) in m {
                    let key = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    go(&key, c, out);
                }
            }
            _ => {
                out.insert(prefix.to_string(), v.clone());
            }
        }
    }
    let mut out = BTreeMap::new();
    go("", v, &mut out);
    out
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(n) if n.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn base_risk(rules: &RiskRules, key: &str) -> Risk {
    if rules.high.iter().any(|g| glob(g, key)) {
        Risk::High
    } else if rules.medium.iter().any(|g| glob(g, key)) {
        Risk::Medium
    } else {
        Risk::Low
    }
}

pub fn plan(from: &Value, to: &Value, rules: &Rules) -> Result<Plan> {
    if !from.is_object() || !to.is_object() {
        return Err(Error::Invalid("both configs must be JSON objects".into()));
    }
    let (a, b) = (flatten(from), flatten(to));
    let mut changes = Vec::new();
    let mut failures = Vec::new();
    let keys: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    for key in keys {
        let (va, vb) = (a.get(key), b.get(key));
        if va == vb {
            continue;
        }
        let mut risk = base_risk(&rules.risk, key);
        let mut reasons = vec![format!("pattern risk {risk:?}")];
        let kind = match (va, vb) {
            (None, Some(_)) => "added",
            (Some(_), None) => "removed",
            (Some(x), Some(y))
                if type_name(x) != type_name(y) && !(x.is_number() && y.is_number()) =>
            {
                "type_changed"
            }
            _ => "changed",
        };
        if kind == "type_changed" {
            risk = Risk::High;
            reasons.push(format!(
                "type {} -> {}",
                type_name(va.unwrap_or(&Value::Null)),
                type_name(vb.unwrap_or(&Value::Null))
            ));
            if rules.forbid_type_change {
                failures.push(format!("{key}: type change is forbidden"));
            }
        }
        if let (Some(x), Some(y)) = (va.and_then(Value::as_f64), vb.and_then(Value::as_f64)) {
            let rel = if x != 0.0 {
                ((y - x) / x).abs()
            } else if y != 0.0 {
                f64::INFINITY
            } else {
                0.0
            };
            if rel > rules.risk.numeric_change_escalation {
                risk = risk.bump();
                reasons.push(format!(
                    "numeric change {:.0}% > {:.0}%",
                    rel * 100.0,
                    rules.risk.numeric_change_escalation * 100.0
                ));
            }
        }
        if kind == "removed" && risk == Risk::High && rules.forbid_high_risk_removal {
            failures.push(format!("{key}: removing a high-risk key is forbidden"));
        }
        if let Some(ks) = &rules.kill_switch {
            if ks.required_for.iter().any(|g| glob(g, key)) {
                let segs: Vec<&str> = key.split('.').collect();
                if segs.len() > ks.depth {
                    let switch = format!("{}.{}", segs[..ks.depth].join("."), ks.suffix);
                    if switch != *key && !matches!(b.get(&switch), Some(Value::Bool(_))) {
                        failures.push(format!(
                            "{key}: no boolean kill switch '{switch}' in target config"
                        ));
                        reasons.push("missing kill switch".into());
                    }
                }
            }
        }
        changes.push(Change {
            key: key.clone(),
            kind: kind.into(),
            from: va.cloned(),
            to: vb.cloned(),
            risk,
            reasons,
        });
    }
    let overall_risk = changes.iter().map(|c| c.risk).max();
    let mut stages = Vec::new();
    if let Some(r) = overall_risk {
        let pcts = match r {
            Risk::High => &rules.rollout.high,
            Risk::Medium => &rules.rollout.medium,
            Risk::Low => &rules.rollout.low,
        };
        if pcts.is_empty() || pcts.windows(2).any(|w| w[1] <= w[0]) || pcts.last() != Some(&100) {
            return Err(Error::Invalid(format!(
                "rollout for {r:?} must be strictly increasing and end at 100"
            )));
        }
        let hold = rules
            .rollout
            .hold_hours
            .get(&format!("{r:?}").to_lowercase())
            .copied()
            .unwrap_or(0);
        stages = pcts
            .iter()
            .enumerate()
            .map(|(i, p)| Stage {
                percent: *p,
                start_hour: i as u32 * hold,
            })
            .collect();
    }
    Ok(Plan {
        changes,
        overall_risk,
        stages,
        failures,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rules() -> Rules {
        toml::from_str(
            r#"
[risk]
high = ["economy.*"]
medium = ["features.*"]
[rollout]
high = [1, 10, 50, 100]
medium = [20, 100]
low = [100]
hold_hours = { high = 24, medium = 6 }
[kill_switch]
required_for = ["features.*"]
"#,
        )
        .unwrap()
    }

    #[test]
    fn glob_matching() {
        assert!(glob("economy.*", "economy.gold.rate"));
        assert!(glob("*.price", "shop.item.price"));
        assert!(!glob("economy.*", "eco.x"));
        assert!(glob("a*b*c", "aXXbYc"));
    }

    #[test]
    fn diff_risk_and_plan() {
        let from = json!({"economy": {"gold_mult": 1.0}, "ui": {"theme": "dark"}, "features": {"shop": {"enabled": true, "slots": 4}}});
        let to = json!({"economy": {"gold_mult": 2.0}, "ui": {"theme": "light"}, "features": {"shop": {"enabled": true, "slots": 6}}});
        let p = plan(&from, &to, &rules()).unwrap();
        assert!(p.failures.is_empty(), "{:?}", p.failures);
        assert_eq!(p.changes.len(), 3);
        assert_eq!(p.overall_risk, Some(Risk::High));
        assert_eq!(p.stages.last().unwrap().start_hour, 72);
    }

    #[test]
    fn missing_kill_switch_and_type_change_fail() {
        let from = json!({"features": {"raid": {"size": 5}}, "economy": {"cap": 10}});
        let to = json!({"features": {"raid": {"size": 8}}, "economy": {"cap": "10"}});
        let p = plan(&from, &to, &rules()).unwrap();
        assert_eq!(p.failures.len(), 2, "{:?}", p.failures);
    }
}
