//! Lockstep desync log differ: loads per-frame checksum logs from N peers
//! (text `frame=N key=value ...` lines or JSON / JSON-lines), finds the first
//! divergent frame, the divergent fields and subsystems, the odd-one-out peer
//! by majority vote, and a context window of values around the divergence.

use crate::common::{NetError, Result};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub type Fields = BTreeMap<String, String>;

#[derive(Debug, Clone)]
pub struct PeerLog {
    pub name: String,
    pub frames: BTreeMap<u64, Fields>,
}

fn json_value_str(v: serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s,
        other => other.to_string(),
    }
}

/// Takes the frame object by value so keys and string values are moved, not cloned.
fn parse_json_obj(v: serde_json::Value, path: &str) -> Result<(u64, Fields)> {
    let bad = |m: &str| NetError::Parse {
        path: path.to_string(),
        msg: m.to_string(),
    };
    let serde_json::Value::Object(obj) = v else {
        return Err(bad("expected JSON object per frame"));
    };
    let frame = obj
        .get("frame")
        .and_then(|f| f.as_u64())
        .ok_or_else(|| bad("missing integer 'frame'"))?;
    let mut fields = Fields::new();
    for (k, val) in obj {
        if k == "frame" {
            continue;
        }
        match val {
            serde_json::Value::Object(inner) if k == "fields" => {
                for (ik, iv) in inner {
                    fields.insert(ik, json_value_str(iv));
                }
            }
            val => {
                fields.insert(k, json_value_str(val));
            }
        }
    }
    Ok((frame, fields))
}

/// Parse a log from text. `path` is only used in error messages.
pub fn parse_log(name: &str, text: &str, path: &str) -> Result<PeerLog> {
    let mut frames = BTreeMap::new();
    let trimmed = text.trim_start();
    if trimmed.starts_with('[') {
        let v: serde_json::Value = serde_json::from_str(text).map_err(|e| NetError::Parse {
            path: path.into(),
            msg: e.to_string(),
        })?;
        let items = match v {
            serde_json::Value::Array(items) => items,
            _ => Vec::new(),
        };
        for item in items {
            let (f, fields) = parse_json_obj(item, path)?;
            frames.insert(f, fields);
        }
        return Ok(PeerLog {
            name: name.into(),
            frames,
        });
    }
    for (ln, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('{') {
            let v: serde_json::Value = serde_json::from_str(line).map_err(|e| NetError::Parse {
                path: path.into(),
                msg: format!("line {}: {e}", ln + 1),
            })?;
            let (f, fields) = parse_json_obj(v, path)?;
            frames.insert(f, fields);
            continue;
        }
        let mut toks = line.split_whitespace();
        let first = toks.next().unwrap_or_default();
        let fnum = first.strip_prefix("frame=").unwrap_or(first);
        let frame: u64 = fnum.parse().map_err(|_| NetError::Parse {
            path: path.into(),
            msg: format!("line {}: expected frame number, got '{first}'", ln + 1),
        })?;
        let mut fields = Fields::new();
        for t in toks {
            let (k, v) = t.split_once('=').ok_or_else(|| NetError::Parse {
                path: path.into(),
                msg: format!("line {}: expected key=value, got '{t}'", ln + 1),
            })?;
            fields.insert(k.to_string(), v.to_string());
        }
        frames.insert(frame, fields);
    }
    Ok(PeerLog {
        name: name.into(),
        frames,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct FieldDiff {
    pub field: String,
    pub subsystem: String,
    /// value per peer (None = absent)
    pub values: Vec<Option<String>>,
    pub majority: Option<String>,
    pub outliers: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContextRow {
    pub frame: u64,
    pub values: Vec<Vec<Option<String>>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiffReport {
    pub peers: Vec<String>,
    pub frames_compared: usize,
    pub first_divergent_frame: Option<u64>,
    pub missing_in: Vec<String>,
    pub diffs: Vec<FieldDiff>,
    pub subsystems: Vec<String>,
    pub suspect_peers: Vec<String>,
    pub context_fields: Vec<String>,
    pub context: Vec<ContextRow>,
    pub truncated_peers: Vec<String>,
}

fn subsystem(field: &str) -> String {
    field
        .split(['.', ':', '/'])
        .next()
        .unwrap_or(field)
        .to_string()
}

/// Fields of one frame minus the ignored keys, in key order.
fn kept_fields<'a>(
    m: &'a Fields,
    ignore: &'a [String],
) -> impl Iterator<Item = (&'a String, &'a String)> + 'a {
    m.iter()
        .filter(move |(k, _)| !ignore.iter().any(|i| i == *k))
}

pub fn diff(logs: &[PeerLog], ignore: &[String], context: u64) -> Result<DiffReport> {
    if logs.len() < 2 {
        return Err(NetError::Invalid("need at least two peer logs".into()));
    }
    let names: Vec<String> = logs.iter().map(|l| l.name.clone()).collect();
    let common_end = logs
        .iter()
        .map(|l| l.frames.keys().next_back().copied().unwrap_or(0))
        .min()
        .unwrap_or(0);
    let max_end = logs
        .iter()
        .map(|l| l.frames.keys().next_back().copied().unwrap_or(0))
        .max()
        .unwrap_or(0);
    let truncated_peers = logs
        .iter()
        .filter(|l| l.frames.keys().next_back().copied().unwrap_or(0) < max_end)
        .map(|l| l.name.clone())
        .collect();
    let all_frames: BTreeSet<u64> = logs
        .iter()
        .flat_map(|l| l.frames.keys().copied())
        .filter(|f| *f <= common_end)
        .collect();
    let mut report = DiffReport {
        peers: names.clone(),
        frames_compared: 0,
        first_divergent_frame: None,
        missing_in: vec![],
        diffs: vec![],
        subsystems: vec![],
        suspect_peers: vec![],
        context_fields: vec![],
        context: vec![],
        truncated_peers,
    };
    let mut first_rows: Vec<&Fields> = Vec::with_capacity(logs.len());
    for &f in &all_frames {
        report.frames_compared += 1;
        // Fast path: every peer has the frame and the same non-ignored
        // fields and values, so the full comparison below finds nothing.
        first_rows.clear();
        first_rows.extend(logs.iter().filter_map(|l| l.frames.get(&f)));
        if first_rows.len() == logs.len() {
            let base = first_rows[0];
            if first_rows[1..]
                .iter()
                .all(|m| kept_fields(base, ignore).eq(kept_fields(m, ignore)))
            {
                continue;
            }
        }
        let missing: Vec<String> = logs
            .iter()
            .filter(|l| !l.frames.contains_key(&f))
            .map(|l| l.name.clone())
            .collect();
        let keys: BTreeSet<&String> = logs
            .iter()
            .filter_map(|l| l.frames.get(&f))
            .flat_map(|m| m.keys())
            .filter(|k| !ignore.iter().any(|i| i == *k))
            .collect();
        let mut diffs = Vec::new();
        for k in keys {
            let values: Vec<Option<String>> = logs
                .iter()
                .map(|l| l.frames.get(&f).and_then(|m| m.get(k)).cloned())
                .collect();
            let present: Vec<&Option<String>> = values.iter().collect();
            if present.windows(2).all(|w| w[0] == w[1]) {
                continue;
            }
            let mut counts: BTreeMap<&Option<String>, usize> = BTreeMap::new();
            for v in &values {
                *counts.entry(v).or_default() += 1;
            }
            let top = counts.values().copied().max().unwrap_or(0);
            let unique_top = counts.values().filter(|c| **c == top).count() == 1;
            let majority = if unique_top {
                counts
                    .iter()
                    .find(|(_, c)| **c == top)
                    .and_then(|(v, _)| (*v).clone())
            } else {
                None
            };
            let outliers = if unique_top {
                logs.iter()
                    .zip(&values)
                    .filter(|(_, v)| v.as_ref() != majority.as_ref())
                    .map(|(l, _)| l.name.clone())
                    .collect()
            } else {
                vec![]
            };
            diffs.push(FieldDiff {
                field: k.clone(),
                subsystem: subsystem(k),
                values,
                majority,
                outliers,
            });
        }
        if diffs.is_empty() && missing.is_empty() {
            continue;
        }
        report.first_divergent_frame = Some(f);
        report.missing_in = missing;
        let subs: BTreeSet<String> = diffs.iter().map(|d| d.subsystem.clone()).collect();
        report.subsystems = subs.into_iter().collect();
        let suspects: BTreeSet<String> = diffs.iter().flat_map(|d| d.outliers.clone()).collect();
        report.suspect_peers = suspects.into_iter().collect();
        report.context_fields = diffs.iter().map(|d| d.field.clone()).collect();
        report.diffs = diffs;
        let lo = f.saturating_sub(context);
        for cf in all_frames.range(lo..=f + context) {
            report.context.push(ContextRow {
                frame: *cf,
                values: report
                    .context_fields
                    .iter()
                    .map(|k| {
                        logs.iter()
                            .map(|l| l.frames.get(cf).and_then(|m| m.get(k)).cloned())
                            .collect()
                    })
                    .collect(),
            });
        }
        break;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(name: &str, text: &str) -> PeerLog {
        parse_log(name, text, name).unwrap()
    }

    #[test]
    fn finds_first_divergence_and_outlier() {
        let a = "frame=1 total=aa physics.pos=1\nframe=2 total=bb physics.pos=2 ai=7\n";
        let c = "frame=1 total=aa physics.pos=1\nframe=2 total=bx physics.pos=3 ai=7\n";
        let logs = vec![log("a", a), log("b", a), log("c", c)];
        let r = diff(&logs, &[], 2).unwrap();
        assert_eq!(r.first_divergent_frame, Some(2));
        assert_eq!(r.suspect_peers, vec!["c".to_string()]);
        assert_eq!(
            r.subsystems,
            vec!["physics".to_string(), "total".to_string()]
        );
        assert_eq!(r.context.len(), 2);
    }

    #[test]
    fn json_and_text_agree_and_ignore_works() {
        let t = "1 total=5 time=100\n2 total=6 time=200\n";
        let j =
            r#"[{"frame":1,"fields":{"total":5,"time":101}},{"frame":2,"total":"6","time":201}]"#;
        let logs = vec![log("t", t), log("j", j)];
        assert_eq!(diff(&logs, &[], 1).unwrap().first_divergent_frame, Some(1));
        let r = diff(&logs, &["time".to_string()], 1).unwrap();
        assert_eq!(r.first_divergent_frame, None);
        assert_eq!(r.frames_compared, 2);
    }

    #[test]
    fn gap_is_reported_and_bad_line_errors() {
        let logs = vec![log("a", "1 x=1\n2 x=1\n3 x=1"), log("b", "1 x=1\n3 x=1")];
        let r = diff(&logs, &[], 0).unwrap();
        assert_eq!(r.first_divergent_frame, Some(2));
        assert_eq!(r.missing_in, vec!["b".to_string()]);
        assert!(parse_log("x", "frame=1 nokeyvalue", "x").is_err());
    }
}
