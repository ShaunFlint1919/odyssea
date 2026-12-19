//! Server-config hardening checker: flattens a TOML server config into
//! dotted paths and evaluates a TOML policy of glob-addressed rules, plus
//! built-in heuristics for placeholder secrets, exposed admin endpoints,
//! disabled TLS and plaintext URLs.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use toml::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    Eq,
    Ne,
    Max,
    Min,
    Required,
    Forbidden,
    OneOf,
    NotContains,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    /// Dotted path glob: `*` = one segment (or wildcard inside a segment), `**` = any depth.
    pub path: String,
    pub check: Check,
    #[serde(default)]
    pub value: Option<Value>,
    #[serde(default)]
    pub values: Vec<Value>,
    pub severity: Severity,
    pub message: String,
    /// Only apply when the config's environment equals this.
    #[serde(default)]
    pub environment: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Policy {
    /// Path in the config holding the environment name.
    #[serde(default = "default_env_key")]
    pub environment_key: String,
    #[serde(default = "default_fail_on")]
    pub fail_on: Severity,
    #[serde(default = "yes")]
    pub builtin: bool,
    #[serde(default, rename = "rule")]
    pub rules: Vec<Rule>,
}

fn default_env_key() -> String {
    "environment".into()
}
fn default_fail_on() -> Severity {
    Severity::High
}
fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Finding {
    pub rule: String,
    pub path: String,
    pub severity: Severity,
    pub message: String,
    pub actual: Option<String>,
}

pub fn flatten(v: &Value) -> BTreeMap<String, Value> {
    fn go(prefix: &str, v: &Value, out: &mut BTreeMap<String, Value>) {
        let join = |k: &str| {
            if prefix.is_empty() {
                k.to_string()
            } else {
                format!("{prefix}.{k}")
            }
        };
        match v {
            Value::Table(t) => {
                for (k, x) in t {
                    go(&join(k), x, out);
                }
            }
            Value::Array(a) if a.iter().any(|x| x.is_table()) => {
                for (i, x) in a.iter().enumerate() {
                    go(&join(&i.to_string()), x, out);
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

/// `*` wildcard match within a string (iterative, linear-ish backtracking).
pub fn wild(p: &str, s: &str) -> bool {
    let (p, s) = (p.as_bytes(), s.as_bytes());
    let (mut i, mut j, mut star, mut mark) = (0, 0, None, 0);
    while j < s.len() {
        if i < p.len() && (p[i] == s[j] || p[i] == b'?') {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == b'*' {
            star = Some(i);
            mark = j;
            i += 1;
        } else if let Some(st) = star {
            i = st + 1;
            mark += 1;
            j = mark;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == b'*')
}

/// Segment-wise path glob with `**` spanning any number of segments.
pub fn path_match(pattern: &str, path: &str) -> bool {
    fn go(p: &[&str], s: &[&str]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some(&"**") => (0..=s.len()).any(|k| go(&p[1..], &s[k..])),
            Some(seg) => !s.is_empty() && wild(seg, s[0]) && go(&p[1..], &s[1..]),
        }
    }
    let p: Vec<&str> = pattern.split('.').collect();
    let s: Vec<&str> = path.split('.').collect();
    go(&p, &s)
}

fn num(v: &Value) -> Option<f64> {
    match v {
        Value::Integer(i) => Some(*i as f64),
        Value::Float(f) => Some(*f),
        _ => None,
    }
}

fn same(a: &Value, b: &Value) -> bool {
    match (num(a), num(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

fn show(v: &Value) -> String {
    match v {
        Value::String(s) => format!("{s:?}"),
        other => other.to_string(),
    }
}

const PLACEHOLDERS: [&str; 12] = [
    "",
    "changeme",
    "change_me",
    "password",
    "admin",
    "default",
    "secret",
    "1234",
    "12345678",
    "todo",
    "xxx",
    "test",
];

fn builtin(flat: &BTreeMap<String, Value>, prod: bool) -> Vec<Finding> {
    let mut out = Vec::new();
    for (path, v) in flat {
        let leaf = path.rsplit('.').next().unwrap_or(path).to_ascii_lowercase();
        let lower = path.to_ascii_lowercase();
        let secretish = [
            "password",
            "passwd",
            "secret",
            "token",
            "api_key",
            "apikey",
            "private_key",
        ]
        .iter()
        .any(|k| leaf.contains(k));
        if let (true, Value::String(s)) = (secretish, v) {
            let t = s.trim().to_ascii_lowercase();
            if PLACEHOLDERS.contains(&t.as_str()) || t.starts_with("<") || t.contains("changeme") {
                out.push(Finding {
                    rule: "builtin.placeholder-secret".into(),
                    path: path.clone(),
                    severity: Severity::Critical,
                    message: "secret holds a default/placeholder value".into(),
                    actual: Some("<redacted>".into()),
                });
            } else if s.len() < 12 && !s.starts_with("env:") && !s.starts_with("file:") {
                out.push(Finding {
                    rule: "builtin.weak-secret".into(),
                    path: path.clone(),
                    severity: Severity::High,
                    message:
                        "secret is shorter than 12 characters; load it from env:/file: instead"
                            .into(),
                    actual: Some("<redacted>".into()),
                });
            }
        }
        if lower.contains("admin")
            && (leaf.contains("bind") || leaf.contains("listen") || leaf.contains("host"))
        {
            if let Value::String(s) = v {
                if s.starts_with("0.0.0.0") || s.starts_with("::") || s.starts_with("[::]") {
                    out.push(Finding {
                        rule: "builtin.admin-exposed".into(),
                        path: path.clone(),
                        severity: Severity::High,
                        message: "admin endpoint bound to all interfaces".into(),
                        actual: Some(show(v)),
                    });
                }
            }
        }
        if prod
            && (leaf == "tls"
                || leaf == "ssl"
                || lower.ends_with("tls.enabled")
                || lower.ends_with("ssl.enabled"))
            && *v == Value::Boolean(false)
        {
            out.push(Finding {
                rule: "builtin.tls-disabled".into(),
                path: path.clone(),
                severity: Severity::High,
                message: "TLS disabled in production".into(),
                actual: Some(show(v)),
            });
        }
        if let Value::String(s) = v {
            if prod
                && s.starts_with("http://")
                && !s.starts_with("http://localhost")
                && !s.starts_with("http://127.")
            {
                out.push(Finding {
                    rule: "builtin.plaintext-url".into(),
                    path: path.clone(),
                    severity: Severity::Medium,
                    message: "plaintext http:// URL to a remote host".into(),
                    actual: Some(show(v)),
                });
            }
        }
    }
    out
}

pub fn check(config: &Value, policy: &Policy) -> Vec<Finding> {
    let flat = flatten(config);
    let env = flat
        .get(&policy.environment_key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut out = Vec::new();
    for r in &policy.rules {
        if r.environment.as_ref().is_some_and(|e| *e != env) {
            continue;
        }
        let hits: Vec<(&String, &Value)> = flat
            .iter()
            .filter(|(p, _)| path_match(&r.path, p))
            .collect();
        let mut push = |path: &str, actual: Option<&Value>| {
            out.push(Finding {
                rule: r.id.clone(),
                path: path.into(),
                severity: r.severity,
                message: r.message.clone(),
                actual: actual.map(show),
            });
        };
        match r.check {
            Check::Required => {
                if hits.is_empty() {
                    push(&r.path, None);
                }
            }
            Check::Forbidden => hits.iter().for_each(|(p, v)| push(p, Some(v))),
            _ => {
                for (p, v) in hits {
                    let bad = match (r.check, r.value.as_ref()) {
                        (Check::Eq, Some(x)) => !same(v, x),
                        (Check::Ne, Some(x)) => same(v, x),
                        (Check::Max, Some(x)) => {
                            matches!((num(v), num(x)), (Some(a), Some(b)) if a > b)
                        }
                        (Check::Min, Some(x)) => {
                            matches!((num(v), num(x)), (Some(a), Some(b)) if a < b)
                        }
                        (Check::OneOf, _) => !r.values.iter().any(|x| same(v, x)),
                        (Check::NotContains, Some(Value::String(needle))) => {
                            v.as_str().is_some_and(|s| s.contains(needle.as_str()))
                        }
                        _ => false,
                    };
                    if bad {
                        push(p, Some(v));
                    }
                }
            }
        }
    }
    if policy.builtin {
        out.extend(builtin(&flat, env == "production"));
    }
    out.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then_with(|| a.path.cmp(&b.path))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(path_match("server.*.debug", "server.http.debug"));
        assert!(!path_match("server.*.debug", "server.debug"));
        assert!(path_match("**.debug", "server.debug"));
        assert!(path_match("**.debug", "debug"));
        assert!(path_match("session.*_ttl_*", "session.max_ttl_secs"));
        assert!(wild("a*b?d", "axxbcd"));
        assert!(!wild("a*b", "acd"));
    }

    #[test]
    fn rules_and_builtins_fire() {
        let cfg: Value = toml::from_str(
            r#"
            environment = "production"
            [server]
            debug = true
            [admin]
            bind = "0.0.0.0:9000"
            password = "changeme"
            [session]
            lifetime_hours = 720
            [net]
            tls = false
            "#,
        )
        .unwrap();
        let pol: Policy = toml::from_str(
            r#"
            [[rule]]
            id = "no-debug"
            path = "**.debug"
            check = "eq"
            value = false
            severity = "high"
            message = "debug on"
            environment = "production"
            [[rule]]
            id = "session"
            path = "session.lifetime_hours"
            check = "max"
            value = 24
            severity = "medium"
            message = "too long"
            [[rule]]
            id = "rate"
            path = "net.rate_limit"
            check = "required"
            severity = "medium"
            message = "missing"
            "#,
        )
        .unwrap();
        let f = check(&cfg, &pol);
        let ids: Vec<&str> = f.iter().map(|x| x.rule.as_str()).collect();
        for want in [
            "no-debug",
            "session",
            "rate",
            "builtin.placeholder-secret",
            "builtin.admin-exposed",
            "builtin.tls-disabled",
        ] {
            assert!(ids.contains(&want), "{want} missing from {ids:?}");
        }
        assert_eq!(f[0].severity, Severity::Critical);
        // The secret value itself is never echoed.
        assert!(f
            .iter()
            .all(|x| x.actual.as_deref() != Some("\"changeme\"")));
    }

    #[test]
    fn environment_scoping() {
        let cfg: Value = toml::from_str("environment = \"dev\"\n[server]\ndebug = true\n").unwrap();
        let pol: Policy = toml::from_str("[[rule]]\nid='d'\npath='server.debug'\ncheck='eq'\nvalue=false\nseverity='high'\nmessage='x'\nenvironment='production'\n").unwrap();
        assert!(check(&cfg, &pol).is_empty());
    }
}
