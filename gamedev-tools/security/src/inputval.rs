//! Client->server message validation coverage. A schema declares each
//! field's contract; a validator file describes what the server actually
//! checks. A seeded fuzzer throws boundary and random values at a reference
//! model of the server validator and reports fields that accept
//! out-of-contract input (including the classic NaN-passes-range-check bug),
//! fields with no validation at all, and over-strict checks.

use crate::common::Rng;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldType {
    Int,
    Float,
    String,
    Bool,
    Enum,
    Array,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldSpec {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: FieldType,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub max_len: Option<usize>,
    #[serde(default)]
    pub values: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageSpec {
    pub name: String,
    #[serde(default, rename = "field")]
    pub fields: Vec<FieldSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Schema {
    #[serde(default, rename = "message")]
    pub messages: Vec<MessageSpec>,
}

/// One server-side check (as implemented, not as intended).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServerCheck {
    pub message: String,
    pub field: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub max_len: Option<usize>,
    #[serde(default)]
    pub values: Vec<String>,
    /// Whether the implementation rejects NaN/inf explicitly.
    #[serde(default)]
    pub reject_non_finite: bool,
    /// Whether the implementation rejects control characters in strings.
    #[serde(default)]
    pub reject_control: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Validator {
    #[serde(default, rename = "check")]
    pub checks: Vec<ServerCheck>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FuzzValue {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Array(usize),
}

impl std::fmt::Display for FuzzValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FuzzValue::Int(i) => write!(f, "{i}"),
            FuzzValue::Float(x) if x.is_finite() && x.abs() >= 1e9 => write!(f, "{x:e}"),
            FuzzValue::Float(x) => write!(f, "{x}"),
            FuzzValue::Str(s) if s.chars().count() > 24 => {
                write!(f, "<string of {} chars>", s.chars().count())
            }
            FuzzValue::Str(s) => write!(f, "{s:?}"),
            FuzzValue::Bool(b) => write!(f, "{b}"),
            FuzzValue::Array(n) => write!(f, "<array of {n}>"),
        }
    }
}

/// Does the value satisfy the schema contract?
pub fn contract_ok(f: &FieldSpec, v: &FuzzValue) -> bool {
    let in_range = |x: f64| f.min.is_none_or(|m| x >= m) && f.max.is_none_or(|m| x <= m);
    match (f.ty, v) {
        (FieldType::Int, FuzzValue::Int(i)) => in_range(*i as f64),
        (FieldType::Float, FuzzValue::Float(x)) => x.is_finite() && in_range(*x),
        (FieldType::String, FuzzValue::Str(s)) => {
            f.max_len.is_none_or(|m| s.chars().count() <= m) && !s.chars().any(|c| c.is_control())
        }
        (FieldType::Bool, FuzzValue::Bool(_)) => true,
        (FieldType::Enum, FuzzValue::Str(s)) => f.values.iter().any(|x| x == s),
        (FieldType::Array, FuzzValue::Array(n)) => f.max_len.is_none_or(|m| *n <= m),
        _ => false,
    }
}

/// Reference model of what the server implementation accepts. Range checks
/// are modelled as `if v < min || v > max { reject }`, so NaN slips through
/// unless `reject_non_finite` is set. Type mismatches are always rejected
/// (the deserializer enforces types).
pub fn server_accepts(ty: FieldType, checks: &[&ServerCheck], v: &FuzzValue) -> bool {
    let type_ok = matches!(
        (ty, v),
        (FieldType::Int, FuzzValue::Int(_))
            | (FieldType::Float, FuzzValue::Float(_))
            | (FieldType::String | FieldType::Enum, FuzzValue::Str(_))
            | (FieldType::Bool, FuzzValue::Bool(_))
            | (FieldType::Array, FuzzValue::Array(_))
    );
    if !type_ok {
        return false;
    }
    checks.iter().all(|c| {
        let num = match v {
            FuzzValue::Int(i) => Some(*i as f64),
            FuzzValue::Float(x) => Some(*x),
            _ => None,
        };
        if let Some(x) = num {
            if c.reject_non_finite && !x.is_finite() {
                return false;
            }
            if c.min.is_some_and(|m| x < m) || c.max.is_some_and(|m| x > m) {
                return false;
            }
        }
        match v {
            FuzzValue::Str(s) => {
                c.max_len.is_none_or(|m| s.chars().count() <= m)
                    && (c.values.is_empty() || c.values.iter().any(|x| x == s))
                    && !(c.reject_control && s.chars().any(|ch| ch.is_control()))
            }
            FuzzValue::Array(n) => c.max_len.is_none_or(|m| *n <= m),
            _ => true,
        }
    })
}

/// Boundary, adversarial and seeded random probes for one field. `server_values`
/// are enum/string values the implementation whitelists (white-box probes).
pub fn fuzz_values(
    f: &FieldSpec,
    server_values: &[&str],
    rng: &mut Rng,
    random: usize,
) -> Vec<FuzzValue> {
    let mut v = Vec::new();
    match f.ty {
        FieldType::Int => {
            let (lo, hi) = (f.min.unwrap_or(-1e6) as i64, f.max.unwrap_or(1e6) as i64);
            v.extend(
                [
                    lo,
                    hi,
                    lo.saturating_sub(1),
                    hi.saturating_add(1),
                    0,
                    -1,
                    i64::MIN,
                    i64::MAX,
                    i32::MAX as i64 + 1,
                ]
                .map(FuzzValue::Int),
            );
            let span = (hi as f64 - lo as f64).max(1.0);
            for _ in 0..random {
                v.push(FuzzValue::Int(
                    lo.saturating_add((rng.range(-1.0, 2.0) * span) as i64),
                ));
            }
        }
        FieldType::Float => {
            let (lo, hi) = (f.min.unwrap_or(-1e6), f.max.unwrap_or(1e6));
            v.extend(
                [
                    lo,
                    hi,
                    lo - 1e-3,
                    hi + 1e-3,
                    0.0,
                    -0.0,
                    f64::NAN,
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                    f64::MAX,
                    f64::MIN_POSITIVE,
                ]
                .map(FuzzValue::Float),
            );
            for _ in 0..random {
                v.push(FuzzValue::Float(lo + rng.range(-1.0, 2.0) * (hi - lo)));
            }
        }
        FieldType::String | FieldType::Enum => {
            let m = f.max_len.unwrap_or(64);
            v.extend(
                [
                    String::new(),
                    "a".repeat(m),
                    "a".repeat(m + 1),
                    "é".repeat(m),
                    "x".repeat(65_536),
                    "a\u{0}b".into(),
                    "\u{202e}rtl".into(),
                    "' OR 1=1 --".into(),
                ]
                .map(FuzzValue::Str),
            );
            v.extend(f.values.iter().map(|s| FuzzValue::Str(s.clone())));
            v.extend(
                f.values
                    .iter()
                    .map(|s| FuzzValue::Str(s.to_uppercase() + "_X")),
            );
            v.extend(server_values.iter().map(|s| FuzzValue::Str(s.to_string())));
            for _ in 0..random {
                let n = rng.below(m as u64 * 2 + 2) as usize;
                v.push(FuzzValue::Str(
                    (0..n)
                        .map(|_| (b'a' + rng.below(26) as u8) as char)
                        .collect(),
                ));
            }
        }
        FieldType::Bool => v.extend([FuzzValue::Bool(true), FuzzValue::Bool(false)]),
        FieldType::Array => {
            let m = f.max_len.unwrap_or(16);
            v.extend([0, m, m + 1, 1 << 20].map(FuzzValue::Array));
            for _ in 0..random {
                v.push(FuzzValue::Array(rng.below(m as u64 * 3 + 1) as usize));
            }
        }
    }
    // Cross-type probes (wrong JSON type for the field).
    v.push(if f.ty == FieldType::String {
        FuzzValue::Int(1)
    } else {
        FuzzValue::Str("1".into())
    });
    v
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Validated,
    Partial,
    Unvalidated,
    Overstrict,
    UnboundedContract,
}

#[derive(Debug, Clone, Serialize)]
pub struct FieldResult {
    pub message: String,
    pub field: String,
    pub status: Status,
    pub cases: usize,
    pub accepted_invalid: Vec<String>,
    pub rejected_valid: Vec<String>,
}

pub struct Coverage {
    pub fields: Vec<FieldResult>,
    pub unknown_checks: Vec<String>,
}

pub fn run(schema: &Schema, val: &Validator, seed: u64, random: usize) -> Coverage {
    let mut rng = Rng::new(seed);
    let mut by: BTreeMap<(&str, &str), Vec<&ServerCheck>> = BTreeMap::new();
    for c in &val.checks {
        by.entry((&c.message, &c.field)).or_default().push(c);
    }
    let mut known = std::collections::BTreeSet::new();
    let mut fields = Vec::new();
    for m in &schema.messages {
        for f in &m.fields {
            known.insert((m.name.as_str(), f.name.as_str()));
            let checks = by
                .get(&(m.name.as_str(), f.name.as_str()))
                .cloned()
                .unwrap_or_default();
            let server_values: Vec<&str> = checks
                .iter()
                .flat_map(|c| c.values.iter().map(String::as_str))
                .collect();
            let cases = fuzz_values(f, &server_values, &mut rng, random);
            let (mut acc_bad, mut rej_good) = (Vec::new(), Vec::new());
            for v in &cases {
                let c = contract_ok(f, v);
                let s = server_accepts(f.ty, &checks, v);
                if !c && s && !acc_bad.contains(&v.to_string()) {
                    acc_bad.push(v.to_string());
                }
                if c && !s && !rej_good.contains(&v.to_string()) {
                    rej_good.push(v.to_string());
                }
            }
            let unbounded = match f.ty {
                FieldType::Int | FieldType::Float => f.min.is_none() || f.max.is_none(),
                FieldType::String | FieldType::Array => f.max_len.is_none(),
                FieldType::Enum => f.values.is_empty(),
                FieldType::Bool => false,
            };
            let status = if unbounded {
                Status::UnboundedContract
            } else if checks.is_empty() && !acc_bad.is_empty() {
                Status::Unvalidated
            } else if !acc_bad.is_empty() {
                Status::Partial
            } else if !rej_good.is_empty() {
                Status::Overstrict
            } else {
                Status::Validated
            };
            acc_bad.truncate(6);
            rej_good.truncate(6);
            fields.push(FieldResult {
                message: m.name.clone(),
                field: f.name.clone(),
                status,
                cases: cases.len(),
                accepted_invalid: acc_bad,
                rejected_valid: rej_good,
            });
        }
    }
    let unknown_checks = val
        .checks
        .iter()
        .filter(|c| !known.contains(&(c.message.as_str(), c.field.as_str())))
        .map(|c| format!("{}.{}", c.message, c.field))
        .collect();
    Coverage {
        fields,
        unknown_checks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fspec(ty: FieldType, min: Option<f64>, max: Option<f64>) -> FieldSpec {
        FieldSpec {
            name: "f".into(),
            ty,
            min,
            max,
            max_len: Some(8),
            values: vec!["a".into(), "b".into()],
        }
    }

    #[test]
    fn nan_slips_through_naive_range_check() {
        let f = fspec(FieldType::Float, Some(-1.0), Some(1.0));
        let naive = ServerCheck {
            min: Some(-1.0),
            max: Some(1.0),
            ..Default::default()
        };
        assert!(server_accepts(
            FieldType::Float,
            &[&naive],
            &FuzzValue::Float(f64::NAN)
        ));
        assert!(!contract_ok(&f, &FuzzValue::Float(f64::NAN)));
        let strict = ServerCheck {
            reject_non_finite: true,
            ..naive
        };
        assert!(!server_accepts(
            FieldType::Float,
            &[&strict],
            &FuzzValue::Float(f64::NAN)
        ));
    }

    #[test]
    fn coverage_statuses() {
        let schema: Schema = toml::from_str(
            r#"
            [[message]]
            name = "M"
            [[message.field]]
            name = "full"
            type = "int"
            min = 0
            max = 10
            [[message.field]]
            name = "half"
            type = "int"
            min = 0
            max = 10
            [[message.field]]
            name = "none"
            type = "enum"
            values = ["x", "y"]
            [[message.field]]
            name = "strict"
            type = "string"
            max_len = 10
            "#,
        )
        .unwrap();
        let val: Validator = toml::from_str(
            r#"
            [[check]]
            message = "M"
            field = "full"
            min = 0
            max = 10
            [[check]]
            message = "M"
            field = "half"
            min = 0
            [[check]]
            message = "M"
            field = "strict"
            max_len = 4
            reject_control = true
            [[check]]
            message = "M"
            field = "ghost"
            "#,
        )
        .unwrap();
        let cov = run(&schema, &val, 1, 50);
        let st: Vec<Status> = cov.fields.iter().map(|f| f.status).collect();
        assert_eq!(
            st,
            vec![
                Status::Validated,
                Status::Partial,
                Status::Unvalidated,
                Status::Overstrict
            ]
        );
        assert_eq!(cov.unknown_checks, vec!["M.ghost".to_string()]);
    }
}
