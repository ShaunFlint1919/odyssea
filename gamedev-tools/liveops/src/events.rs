//! Telemetry event streams: schema validation of JSONL, a typed loader for the
//! analytics tools, and a seeded synthetic stream generator.

use crate::common::{jsonl_lines, read_file, Error, FxHashMap, FxHashSet, Result, Rng};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::Path;

// ---------------------------------------------------------------------------
// Schema
// ---------------------------------------------------------------------------

/// Field type names accepted in a schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    String,
    Int,
    Number,
    Bool,
    Object,
    Array,
}

impl FieldType {
    pub fn matches(self, v: &Value) -> bool {
        match self {
            FieldType::String => v.is_string(),
            FieldType::Int => v.is_i64() || v.is_u64(),
            FieldType::Number => v.is_number(),
            FieldType::Bool => v.is_boolean(),
            FieldType::Object => v.is_object(),
            FieldType::Array => v.is_array(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct EventSpec {
    #[serde(default)]
    pub required: BTreeMap<String, FieldType>,
    #[serde(default)]
    pub optional: BTreeMap<String, FieldType>,
    #[serde(default)]
    pub enums: BTreeMap<String, Vec<String>>,
    /// Numeric range checks: field -> [min, max].
    #[serde(default)]
    pub ranges: BTreeMap<String, [f64; 2]>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Schema {
    pub accepted_versions: Vec<i64>,
    /// Field names that must never appear anywhere in an event (any depth).
    #[serde(default)]
    pub pii_denylist: Vec<String>,
    pub min_ts: i64,
    pub max_ts: i64,
    /// Per-user timestamps may go backwards by at most this many seconds.
    #[serde(default = "default_skew")]
    pub max_out_of_order_secs: i64,
    /// Envelope fields required on every event (besides `v`, `event`, `ts`, `user_id`).
    #[serde(default)]
    pub envelope: BTreeMap<String, FieldType>,
    #[serde(default)]
    pub envelope_enums: BTreeMap<String, Vec<String>>,
    pub events: BTreeMap<String, EventSpec>,
}

fn default_skew() -> i64 {
    300
}

#[derive(Debug, Clone, Serialize)]
pub struct Issue {
    pub line: usize,
    pub event: String,
    pub kind: String,
    pub detail: String,
    pub severity: Severity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EventSummary {
    pub count: usize,
    pub invalid: usize,
    pub errors_by_kind: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ValidationReport {
    pub lines: usize,
    pub valid: usize,
    pub invalid: usize,
    pub warnings: usize,
    pub per_event: BTreeMap<String, EventSummary>,
    pub issues: Vec<Issue>,
}

impl ValidationReport {
    pub fn passed(&self) -> bool {
        self.invalid == 0
    }
}

/// The schema's PII denylist (already ASCII-lowercased).
struct Deny(FxHashSet<String>);

impl Deny {
    /// `deny.contains(&k.to_ascii_lowercase())`, without allocating for keys that are
    /// already lowercase.
    fn hit(&self, k: &str) -> bool {
        if self.0.is_empty() {
            false
        } else if k.bytes().any(|b| b.is_ascii_uppercase()) {
            self.0.contains(&k.to_ascii_lowercase())
        } else {
            self.0.contains(k)
        }
    }
}

/// Dotted path of the keys on `stack`, built exactly as the recursive formatter did
/// (`k` at the top, `path.k` below it; an empty path contributes no dot).
fn dotted(stack: &[&str]) -> String {
    let mut p = String::new();
    for k in stack {
        if !p.is_empty() {
            p.push('.');
        }
        p.push_str(k);
    }
    p
}

/// Collect denylisted field paths (any depth). Paths are only materialised on a hit.
fn find_pii_map<'a>(
    m: &'a Map<String, Value>,
    deny: &Deny,
    stack: &mut Vec<&'a str>,
    out: &mut Vec<String>,
) {
    for (k, child) in m {
        stack.push(k);
        if deny.hit(k) {
            out.push(dotted(stack));
        }
        find_pii_value(child, deny, stack, out);
        stack.pop();
    }
}

fn find_pii_value<'a>(v: &'a Value, deny: &Deny, stack: &mut Vec<&'a str>, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => find_pii_map(m, deny, stack, out),
        Value::Array(a) => a.iter().for_each(|c| find_pii_value(c, deny, stack, out)),
        _ => {}
    }
}

/// Validate a JSONL event stream against a schema.
pub fn validate(text: &str, schema: &Schema) -> ValidationReport {
    let deny = Deny(
        schema
            .pii_denylist
            .iter()
            .map(|s| s.to_ascii_lowercase())
            .collect(),
    );
    let mut report = ValidationReport::default();
    let mut last_ts: FxHashMap<String, i64> = FxHashMap::default();
    let mut seen_ids: FxHashSet<String> = FxHashSet::default();
    let mut errs: Vec<(String, String)> = Vec::new();
    let mut warns: Vec<(String, String)> = Vec::new();

    for line in jsonl_lines(text) {
        report.lines += 1;
        errs.clear();
        warns.clear();
        let mut name = "<unparsed>";
        match &line.value {
            Err(e) => errs.push(("json".into(), e.clone())),
            Ok(Value::Object(obj)) => {
                if let Some(n) = obj.get("event").and_then(Value::as_str) {
                    name = n;
                }
                check_object(
                    obj,
                    schema,
                    &deny,
                    name,
                    &mut errs,
                    &mut warns,
                    &mut last_ts,
                    &mut seen_ids,
                );
            }
            Ok(_) => errs.push(("json".into(), "line is not a JSON object".into())),
        }
        let summary = match report.per_event.get_mut(name) {
            Some(s) => s,
            None => report.per_event.entry(name.to_string()).or_default(),
        };
        summary.count += 1;
        if !errs.is_empty() {
            summary.invalid += 1;
            report.invalid += 1;
        } else {
            report.valid += 1;
        }
        for (kind, _) in &errs {
            match summary.errors_by_kind.get_mut(kind) {
                Some(n) => *n += 1,
                None => {
                    summary.errors_by_kind.insert(kind.clone(), 1);
                }
            }
        }
        report.warnings += warns.len();
        let mk = |(kind, detail): (String, String), severity| Issue {
            line: line.line,
            event: name.to_string(),
            kind,
            detail,
            severity,
        };
        report
            .issues
            .extend(errs.drain(..).map(|e| mk(e, Severity::Error)));
        report
            .issues
            .extend(warns.drain(..).map(|w| mk(w, Severity::Warning)));
    }
    report
}

#[allow(clippy::too_many_arguments)]
fn check_object(
    obj: &Map<String, Value>,
    schema: &Schema,
    deny: &Deny,
    name: &str,
    errs: &mut Vec<(String, String)>,
    warns: &mut Vec<(String, String)>,
    last_ts: &mut FxHashMap<String, i64>,
    seen_ids: &mut FxHashSet<String>,
) {
    let mut err = |k: &str, d: String| errs.push((k.to_string(), d));
    if obj.get("event").and_then(Value::as_str).is_none() {
        err(
            "missing_field",
            "envelope field 'event' (string) missing".into(),
        );
    }
    match obj.get("v").and_then(Value::as_i64) {
        Some(v) if schema.accepted_versions.contains(&v) => {}
        Some(v) => err(
            "version",
            format!("schema version {v} not in {:?}", schema.accepted_versions),
        ),
        None => err("missing_field", "envelope field 'v' (int) missing".into()),
    }
    let user = obj.get("user_id").and_then(Value::as_str);
    if user.is_none() {
        err(
            "missing_field",
            "envelope field 'user_id' (string) missing".into(),
        );
    }
    let ts = obj.get("ts").and_then(Value::as_i64);
    match ts {
        None => err(
            "missing_field",
            "envelope field 'ts' (int, unix seconds) missing".into(),
        ),
        Some(t) if t < schema.min_ts || t > schema.max_ts => err(
            "timestamp",
            format!(
                "ts {t} ({}) outside [{}, {}]",
                crate::common::format_ts(t),
                schema.min_ts,
                schema.max_ts
            ),
        ),
        Some(_) => {}
    }
    for (field, ty) in &schema.envelope {
        match obj.get(field) {
            None => err("missing_field", format!("envelope field '{field}' missing")),
            Some(v) if !ty.matches(v) => {
                err("type", format!("envelope field '{field}' should be {ty:?}"))
            }
            Some(v) => {
                if let (Some(allowed), Some(s)) = (schema.envelope_enums.get(field), v.as_str()) {
                    if !allowed.iter().any(|a| a == s) {
                        err("enum", format!("'{field}'='{s}' not in {allowed:?}"));
                    }
                }
            }
        }
    }
    if let Some(id) = obj.get("event_id").and_then(Value::as_str) {
        if seen_ids.contains(id) {
            err("duplicate", format!("duplicate event_id '{id}'"));
        } else {
            seen_ids.insert(id.to_string());
        }
    }
    let mut pii = Vec::new();
    find_pii_map(obj, deny, &mut Vec::new(), &mut pii);
    for p in pii {
        err("pii", format!("denylisted field '{p}' present"));
    }

    // Only in-range timestamps feed the ordering check, so one bad ts cannot poison it.
    let ts_ok = ts.filter(|t| (schema.min_ts..=schema.max_ts).contains(t));
    if let (Some(u), Some(t)) = (user, ts_ok) {
        if !last_ts.contains_key(u) {
            last_ts.insert(u.to_string(), t);
        }
        let prev = last_ts.get_mut(u).expect("inserted above");
        if t + schema.max_out_of_order_secs < *prev {
            warns.push((
                "out_of_order".into(),
                format!("user {u}: ts {t} is {}s before previous", *prev - t),
            ));
        }
        *prev = (*prev).max(t);
    }

    let Some(spec) = schema.events.get(name) else {
        if obj.contains_key("event") {
            err(
                "unknown_event",
                format!("event '{name}' not declared in schema"),
            );
        }
        return;
    };
    let empty = Map::new();
    let props = match obj.get("props") {
        None => &empty,
        Some(Value::Object(m)) => m,
        Some(_) => {
            err("type", "'props' must be an object".into());
            return;
        }
    };
    for (field, ty) in &spec.required {
        match props.get(field) {
            None => err("missing_prop", format!("required prop '{field}' missing")),
            Some(v) if !ty.matches(v) => {
                err("type", format!("prop '{field}' should be {ty:?}, got {v}"))
            }
            _ => {}
        }
    }
    for (field, v) in props {
        if let Some(ty) = spec.optional.get(field) {
            if !ty.matches(v) {
                err("type", format!("prop '{field}' should be {ty:?}, got {v}"));
            }
        } else if !spec.required.contains_key(field) {
            warns.push((
                "unknown_prop".into(),
                format!("prop '{field}' not declared"),
            ));
        }
        if let (Some(allowed), Some(s)) = (spec.enums.get(field), v.as_str()) {
            if !allowed.iter().any(|a| a == s) {
                err("enum", format!("prop '{field}'='{s}' not in {allowed:?}"));
            }
        }
        if let (Some([lo, hi]), Some(x)) = (spec.ranges.get(field), v.as_f64()) {
            if x < *lo || x > *hi {
                err("range", format!("prop '{field}'={x} outside [{lo}, {hi}]"));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Typed loader used by funnel / retention
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub user_id: String,
    pub event: String,
    pub ts: i64,
    pub props: Map<String, Value>,
}

impl Event {
    pub fn num(&self, key: &str) -> Option<f64> {
        self.props.get(key).and_then(Value::as_f64)
    }
}

/// The four envelope fields the analytics loader needs, decoded straight from a JSONL
/// line without building a map for the whole object. Other values go through [`Skip`],
/// which parses exactly like a `serde_json::Value` (same syntax and number-range errors)
/// without allocating; a repeated key keeps its last value, as a `Value` map would.
#[derive(Default)]
struct Envelope {
    user_id: Option<Value>,
    event: Option<Value>,
    ts: Option<Value>,
    props: Option<Value>,
}

enum EnvKey {
    UserId,
    Event,
    Ts,
    Props,
    Other,
}

impl<'de> Deserialize<'de> for EnvKey {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl serde::de::Visitor<'_> for V {
            type Value = EnvKey;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a key")
            }
            fn visit_str<E: serde::de::Error>(self, k: &str) -> std::result::Result<EnvKey, E> {
                Ok(match k {
                    "user_id" => EnvKey::UserId,
                    "event" => EnvKey::Event,
                    "ts" => EnvKey::Ts,
                    "props" => EnvKey::Props,
                    _ => EnvKey::Other,
                })
            }
        }
        d.deserialize_identifier(V)
    }
}

/// Parses any JSON value through the same `deserialize_any` path as `serde_json::Value`
/// (so it accepts and rejects exactly the same input) but keeps nothing.
struct Skip;

impl<'de> Deserialize<'de> for Skip {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Skip;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("any valid JSON value")
            }
            fn visit_bool<E>(self, _: bool) -> std::result::Result<Skip, E> {
                Ok(Skip)
            }
            fn visit_i64<E>(self, _: i64) -> std::result::Result<Skip, E> {
                Ok(Skip)
            }
            fn visit_u64<E>(self, _: u64) -> std::result::Result<Skip, E> {
                Ok(Skip)
            }
            fn visit_f64<E>(self, _: f64) -> std::result::Result<Skip, E> {
                Ok(Skip)
            }
            fn visit_str<E>(self, _: &str) -> std::result::Result<Skip, E> {
                Ok(Skip)
            }
            fn visit_none<E>(self) -> std::result::Result<Skip, E> {
                Ok(Skip)
            }
            fn visit_some<D: serde::Deserializer<'de>>(
                self,
                d: D,
            ) -> std::result::Result<Skip, D::Error> {
                Skip::deserialize(d)
            }
            fn visit_unit<E>(self) -> std::result::Result<Skip, E> {
                Ok(Skip)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> std::result::Result<Skip, A::Error> {
                while seq.next_element::<Skip>()?.is_some() {}
                Ok(Skip)
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Skip, A::Error> {
                while map.next_key::<Skip>()?.is_some() {
                    map.next_value::<Skip>()?;
                }
                Ok(Skip)
            }
        }
        d.deserialize_any(V)
    }
}

impl<'de> Deserialize<'de> for Envelope {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Envelope;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Envelope, A::Error> {
                let mut env = Envelope::default();
                while let Some(key) = map.next_key::<EnvKey>()? {
                    match key {
                        EnvKey::UserId => env.user_id = Some(map.next_value()?),
                        EnvKey::Event => env.event = Some(map.next_value()?),
                        EnvKey::Ts => env.ts = Some(map.next_value()?),
                        EnvKey::Props => env.props = Some(map.next_value()?),
                        EnvKey::Other => {
                            map.next_value::<Skip>()?;
                        }
                    }
                }
                Ok(env)
            }
        }
        d.deserialize_map(V)
    }
}

/// Parse the minimal analytics envelope from JSONL; returns events and the number
/// of lines skipped because they lacked `user_id`/`event`/`ts`.
pub fn parse_events(text: &str) -> (Vec<Event>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        // A line that is not a JSON object (or not JSON) is skipped, as before.
        let ev = serde_json::from_str::<Envelope>(line).ok().and_then(|env| {
            let Some(Value::String(user_id)) = env.user_id else {
                return None;
            };
            let Some(Value::String(event)) = env.event else {
                return None;
            };
            let ts = env.ts?.as_i64()?;
            let props = match env.props {
                Some(Value::Object(m)) => m,
                _ => Map::new(),
            };
            Some(Event {
                user_id,
                event,
                ts,
                props,
            })
        });
        match ev {
            Some(e) => out.push(e),
            None => skipped += 1,
        }
    }
    (out, skipped)
}

pub fn load_events(path: &Path) -> Result<(Vec<Event>, usize)> {
    Ok(parse_events(&read_file(path)?))
}

/// Group events by user, each sorted by timestamp.
pub fn by_user(events: &[Event]) -> BTreeMap<&str, Vec<&Event>> {
    let mut m: BTreeMap<&str, Vec<&Event>> = BTreeMap::new();
    for e in events {
        m.entry(e.user_id.as_str()).or_default().push(e);
    }
    for v in m.values_mut() {
        v.sort_by_key(|e| e.ts);
    }
    m
}

// ---------------------------------------------------------------------------
// Synthetic generator
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct GenParams {
    pub users: usize,
    pub days: u32,
    pub install_days: u32,
    pub start_ts: i64,
    pub seed: u64,
    /// Number of deliberately corrupted events to inject (for negative fixtures).
    pub corrupt: usize,
}

const PLATFORMS: [&str; 3] = ["ios", "android", "pc"];
const SOURCES: [&str; 3] = ["organic", "paid", "referral"];
const SKUS: [(&str, f64); 4] = [
    ("gems_small", 0.99),
    ("gems_medium", 4.99),
    ("gems_large", 19.99),
    ("starter_pack", 9.99),
];

/// A synthetic event, kept typed until it is written. It serialises exactly like the
/// `serde_json::Value` object the generator used to build: same keys in the same (sorted)
/// order and the same number formatting.
struct GenEvent {
    event: &'static str,
    /// 1-based position after sorting (`e{:07}`); 0 until assigned.
    event_id: usize,
    platform: &'static str,
    /// Props sorted by key, like a `serde_json::Map`.
    props: Vec<(&'static str, PropVal)>,
    ts: i64,
    /// User index (`u{:05}`); `None` once corrupted away.
    user: Option<usize>,
    v: i64,
}

enum PropVal {
    Str(&'static str),
    Int(i64),
    Num(f64),
    /// `"{uid}-s{n}"`
    Session(usize, u32),
}

impl Serialize for PropVal {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            PropVal::Str(v) => s.serialize_str(v),
            PropVal::Int(v) => s.serialize_i64(*v),
            PropVal::Num(v) => {
                // `json!(f64)` stores non-finite numbers as null.
                if v.is_finite() {
                    s.serialize_f64(*v)
                } else {
                    s.serialize_unit()
                }
            }
            PropVal::Session(u, n) => s.collect_str(&format_args!("u{u:05}-s{n}")),
        }
    }
}

/// `"{prefix}{n:0width$}"`, written straight into the output.
struct Formatted(&'static str, usize, usize);

impl Serialize for Formatted {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_str(&format_args!("{}{:0w$}", self.0, self.2, w = self.1))
    }
}

struct Props<'a>(&'a [(&'static str, PropVal)]);

impl Serialize for Props<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(Some(self.0.len()))?;
        for (k, v) in self.0 {
            m.serialize_entry(k, v)?;
        }
        m.end()
    }
}

impl Serialize for GenEvent {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut m = s.serialize_map(None)?;
        m.serialize_entry("event", self.event)?;
        if self.event_id > 0 {
            m.serialize_entry("event_id", &Formatted("e", 7, self.event_id))?;
        }
        m.serialize_entry("platform", self.platform)?;
        m.serialize_entry("props", &Props(&self.props))?;
        m.serialize_entry("ts", &self.ts)?;
        if let Some(u) = self.user {
            m.serialize_entry("user_id", &Formatted("u", 5, u))?;
        }
        m.serialize_entry("v", &self.v)?;
        m.end()
    }
}

/// Generate a plausible, seeded event stream as JSONL text.
pub fn generate(p: &GenParams) -> Result<String> {
    if p.users == 0 || p.days == 0 {
        return Err(Error::Invalid("users and days must be > 0".into()));
    }
    let mut rng = Rng::new(p.seed);
    let mut events: Vec<GenEvent> = Vec::new();
    for u in 0..p.users {
        let platform = PLATFORMS[rng.below(3) as usize];
        let engagement = 0.25 + 0.7 * rng.f64(); // per-user stickiness
        let payer = rng.chance(0.08);
        let install_day = rng.below(p.install_days.max(1) as u64) as i64;
        let install_ts = p.start_ts + install_day * 86_400 + rng.below(80_000) as i64;
        let push = |events: &mut Vec<GenEvent>,
                    ts: i64,
                    name: &'static str,
                    props: Vec<(&'static str, PropVal)>| {
            events.push(GenEvent {
                event: name,
                event_id: 0,
                platform,
                props,
                ts,
                user: Some(u),
                v: 2,
            });
        };
        push(
            &mut events,
            install_ts,
            "install",
            vec![("source", PropVal::Str(SOURCES[u % 3]))],
        );
        let mut tutorial_done = false;
        let mut level = 1;
        let mut session = 0u32;
        for day in 0..(p.days as i64 - install_day).max(1) {
            let p_active = if day == 0 {
                1.0
            } else {
                engagement * (day as f64 + 1.0).powf(-0.45)
            };
            if !rng.chance(p_active) {
                continue;
            }
            let sessions = 1 + rng.poisson(0.8 * engagement);
            let mut t = if day == 0 {
                install_ts + 30
            } else {
                install_ts + day * 86_400 - 3600 + rng.below(7200) as i64
            };
            for _ in 0..sessions {
                session += 1;
                let sid = || PropVal::Session(u, session);
                push(&mut events, t, "session_start", vec![("session_id", sid())]);
                let dur = (rng.exp(420.0) + 30.0).round() as i64;
                if !tutorial_done && rng.chance(0.72) {
                    tutorial_done = true;
                    push(
                        &mut events,
                        t + dur / 4,
                        "tutorial_complete",
                        vec![("duration_s", PropVal::Int(dur / 4))],
                    );
                }
                let levels = rng.poisson(1.5);
                for k in 0..levels {
                    push(
                        &mut events,
                        t + dur * (k as i64 + 1) / (levels as i64 + 2),
                        "level_complete",
                        vec![("level", PropVal::Int(level))],
                    );
                    level += 1;
                }
                if tutorial_done && rng.chance(0.25) {
                    push(
                        &mut events,
                        t + dur / 2,
                        "store_open",
                        vec![("session_id", sid())],
                    );
                    if rng.chance(if payer { 0.45 } else { 0.01 }) {
                        let (sku, price) = SKUS[rng.below(SKUS.len() as u64) as usize];
                        push(
                            &mut events,
                            t + dur / 2 + 20,
                            "purchase",
                            vec![
                                ("amount_usd", PropVal::Num(price)),
                                ("currency", PropVal::Str("USD")),
                                ("sku", PropVal::Str(sku)),
                            ],
                        );
                    }
                }
                push(
                    &mut events,
                    t + dur,
                    "session_end",
                    vec![("duration_s", PropVal::Int(dur)), ("session_id", sid())],
                );
                t += dur + 1800 + rng.below(14_400) as i64;
            }
        }
    }
    events.sort_by_key(|e| e.ts);
    for (i, e) in events.iter_mut().enumerate() {
        e.event_id = i + 1;
    }
    for k in 0..p.corrupt.min(events.len()) {
        let idx = rng.below(events.len() as u64) as usize;
        let e = &mut events[idx];
        match k % 5 {
            0 => {
                // Insert (or overwrite) in key order, as a map would.
                let email = ("email", PropVal::Str("player@example.com"));
                match e.props.binary_search_by(|(k, _)| k.cmp(&"email")) {
                    Ok(i) => e.props[i] = email,
                    Err(i) => e.props.insert(i, email),
                }
            }
            1 => e.platform = "toaster",
            2 => e.ts = 4_102_444_800, // 2100-01-01
            3 => e.user = None,
            _ => e.v = 99,
        }
    }
    let mut out: Vec<u8> = Vec::with_capacity(events.len() * 128);
    for e in &events {
        serde_json::to_writer(&mut out, e).map_err(|e| Error::Parse(e.to_string()))?;
        out.push(b'\n');
    }
    String::from_utf8(out).map_err(|e| Error::Parse(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn schema() -> Schema {
        toml::from_str(
            r#"
accepted_versions = [2]
pii_denylist = ["email", "phone"]
min_ts = 1700000000
max_ts = 1900000000
[envelope]
platform = "string"
[envelope_enums]
platform = ["ios", "android", "pc"]
[events.install]
optional = { source = "string" }
[events.purchase]
required = { sku = "string", amount_usd = "number" }
optional = { currency = "string" }
ranges = { amount_usd = [0.0, 500.0] }
[events.session_start]
required = { session_id = "string" }
[events.session_end]
required = { session_id = "string", duration_s = "int" }
[events.tutorial_complete]
optional = { duration_s = "int" }
[events.level_complete]
required = { level = "int" }
[events.store_open]
optional = { session_id = "string" }
"#,
        )
        .unwrap()
    }

    fn params(corrupt: usize) -> GenParams {
        GenParams {
            users: 40,
            days: 10,
            install_days: 3,
            start_ts: 1_798_761_600,
            seed: 3,
            corrupt,
        }
    }

    #[test]
    fn generated_stream_is_valid_and_deterministic() {
        let a = generate(&params(0)).unwrap();
        assert_eq!(a, generate(&params(0)).unwrap());
        let r = validate(&a, &schema());
        assert!(
            r.passed(),
            "{:?}",
            r.issues.iter().take(3).collect::<Vec<_>>()
        );
        assert!(r.per_event.contains_key("install"));
    }

    #[test]
    fn corruption_is_detected() {
        let r = validate(&generate(&params(5)).unwrap(), &schema());
        assert!(!r.passed());
        let kinds: HashSet<&str> = r.issues.iter().map(|i| i.kind.as_str()).collect();
        assert!(
            kinds.contains("pii") && kinds.contains("enum") && kinds.contains("version"),
            "{kinds:?}"
        );
    }

    #[test]
    fn bad_props_flagged() {
        let line = r#"{"v":2,"event":"purchase","user_id":"u","ts":1800000000,"platform":"pc","props":{"sku":5,"amount_usd":9999}}"#;
        let r = validate(line, &schema());
        let kinds: Vec<&str> = r.issues.iter().map(|i| i.kind.as_str()).collect();
        assert!(kinds.contains(&"type") && kinds.contains(&"range"));
    }
}
