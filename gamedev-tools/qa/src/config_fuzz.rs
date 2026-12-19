//! JSON config mutator for loader robustness testing, plus a harness that
//! runs a loader command over every mutant and reports crashes.

use crate::common::{QaError, Result, Rng};
use serde::Serialize;
use serde_json::{Map, Value};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mutation {
    TypeFlip,
    BoundaryNumber,
    MissingKey,
    NullValue,
    HugeString,
    Unicode,
    EmptyContainer,
    DeepNesting,
    DuplicateElement,
}

pub const ALL_MUTATIONS: [Mutation; 9] = [
    Mutation::TypeFlip,
    Mutation::BoundaryNumber,
    Mutation::MissingKey,
    Mutation::NullValue,
    Mutation::HugeString,
    Mutation::Unicode,
    Mutation::EmptyContainer,
    Mutation::DeepNesting,
    Mutation::DuplicateElement,
];

/// A JSON pointer-like path segment.
#[derive(Debug, Clone, PartialEq)]
pub enum Seg {
    Key(String),
    Idx(usize),
}

pub fn path_string(p: &[Seg]) -> String {
    if p.is_empty() {
        return "/".into();
    }
    p.iter()
        .map(|s| match s {
            Seg::Key(k) => format!("/{k}"),
            Seg::Idx(i) => format!("/{i}"),
        })
        .collect()
}

/// Every path in the document (root included), depth-first.
pub fn all_paths(v: &Value) -> Vec<Vec<Seg>> {
    fn walk(v: &Value, cur: &mut Vec<Seg>, out: &mut Vec<Vec<Seg>>) {
        out.push(cur.clone());
        match v {
            Value::Object(m) => {
                for (k, c) in m {
                    cur.push(Seg::Key(k.clone()));
                    walk(c, cur, out);
                    cur.pop();
                }
            }
            Value::Array(a) => {
                for (i, c) in a.iter().enumerate() {
                    cur.push(Seg::Idx(i));
                    walk(c, cur, out);
                    cur.pop();
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(v, &mut Vec::new(), &mut out);
    out
}

fn get_mut<'a>(v: &'a mut Value, p: &[Seg]) -> Option<&'a mut Value> {
    let mut cur = v;
    for s in p {
        cur = match (s, cur) {
            (Seg::Key(k), Value::Object(m)) => m.get_mut(k)?,
            (Seg::Idx(i), Value::Array(a)) => a.get_mut(*i)?,
            _ => return None,
        };
    }
    Some(cur)
}

const UNICODE_SAMPLES: &[&str] = &[
    "\u{202E}evil\u{202C}",
    "\u{0000}nul",
    "😀🎮🔥",
    "Z\u{0351}\u{0352}\u{0357}a\u{0310}\u{0300}l\u{0346}g\u{0300}o",
    "\u{FEFF}bom",
    "名前",
    "\u{FFFF}\u{FFFE}",
    "e\u{0301}",
    "\u{200B}",
];

const BOUNDARY_NUMBERS: &[f64] = &[
    0.0,
    -0.0,
    -1.0,
    1.0,
    2147483647.0,
    2147483648.0,
    -2147483649.0,
    4294967296.0,
    9007199254740993.0,
    1e308,
    -1e308,
    5e-324,
    0.1,
];

#[derive(Debug, Clone, Serialize)]
pub struct MutantInfo {
    pub file: String,
    pub path: String,
    pub mutation: Mutation,
    pub description: String,
}

/// Apply one mutation at `path`; returns a description or None if the
/// mutation does not apply there.
pub fn apply(
    doc: &mut Value,
    path: &[Seg],
    m: Mutation,
    rng: &mut Rng,
    huge_len: usize,
) -> Option<String> {
    if m == Mutation::MissingKey {
        let (last, parent) = path.split_last()?;
        let Seg::Key(k) = last else { return None };
        let Value::Object(obj) = get_mut(doc, parent)? else {
            return None;
        };
        obj.remove(k)?;
        return Some(format!("removed key '{k}'"));
    }
    let target = get_mut(doc, path)?;
    let before = type_name(target);
    let desc = match m {
        Mutation::TypeFlip => {
            let new = match target {
                Value::Number(n) => Value::String(n.to_string()),
                Value::String(s) => match s.parse::<f64>() {
                    Ok(f) => serde_json::json!(f),
                    Err(_) => Value::Bool(true),
                },
                Value::Bool(b) => Value::from(*b as i64),
                Value::Null => Value::from(0),
                Value::Array(a) => {
                    let mut o = Map::new();
                    for (i, x) in a.iter().enumerate() {
                        o.insert(i.to_string(), x.clone());
                    }
                    Value::Object(o)
                }
                Value::Object(o) => Value::Array(o.values().cloned().collect()),
            };
            *target = new;
            format!("{before} -> {}", type_name(target))
        }
        Mutation::BoundaryNumber => {
            if !target.is_number() {
                return None;
            }
            let n = *rng.pick(BOUNDARY_NUMBERS);
            *target = if n.fract() == 0.0 && n.abs() < 9.3e18 && !(n == 0.0 && n.is_sign_negative())
            {
                Value::from(n as i64)
            } else {
                serde_json::json!(n)
            };
            format!("number -> {target}")
        }
        Mutation::NullValue => {
            *target = Value::Null;
            format!("{before} -> null")
        }
        Mutation::HugeString => {
            let unit = *rng.pick(&["A", "%s%n", "../", "é"]);
            *target = Value::String(unit.repeat(huge_len / unit.len().max(1)));
            format!("{before} -> {huge_len}-byte string of {unit:?}")
        }
        Mutation::Unicode => {
            let s = *rng.pick(UNICODE_SAMPLES);
            *target = Value::String(s.to_string());
            format!("{before} -> unicode {:?}", s)
        }
        Mutation::EmptyContainer => match target {
            Value::Array(a) if !a.is_empty() => {
                a.clear();
                "array -> []".into()
            }
            Value::Object(o) if !o.is_empty() => {
                o.clear();
                "object -> {}".into()
            }
            Value::String(s) if !s.is_empty() => {
                s.clear();
                "string -> \"\"".into()
            }
            _ => return None,
        },
        Mutation::DeepNesting => {
            let mut v = target.clone();
            for _ in 0..200 {
                v = Value::Array(vec![v]);
            }
            *target = v;
            format!("{before} wrapped in 200 nested arrays")
        }
        Mutation::DuplicateElement => {
            let Value::Array(a) = target else { return None };
            let first = a.first()?.clone();
            let n = 1000;
            a.extend(std::iter::repeat_n(first, n));
            format!("array: first element duplicated {n}x")
        }
        Mutation::MissingKey => unreachable!(),
    };
    Some(desc)
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Generate `count` mutants (each a single mutation) deterministically.
pub fn generate(doc: &Value, count: usize, seed: u64, huge_len: usize) -> Vec<(Value, MutantInfo)> {
    let mut rng = Rng::new(seed);
    let paths = all_paths(doc);
    let mut out = Vec::new();
    let mut attempts = 0;
    while out.len() < count && attempts < count * 50 {
        attempts += 1;
        let p = rng.pick(&paths).clone();
        // cycle mutation kinds for coverage, then randomize
        let m = if out.len() < ALL_MUTATIONS.len() {
            ALL_MUTATIONS[out.len()]
        } else {
            *rng.pick(&ALL_MUTATIONS)
        };
        let mut d = doc.clone();
        if let Some(desc) = apply(&mut d, &p, m, &mut rng, huge_len) {
            let info = MutantInfo {
                file: format!("mut_{:04}.json", out.len()),
                path: path_string(&p),
                mutation: m,
                description: desc,
            };
            out.push((d, info));
        }
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct RunOutcome {
    pub file: String,
    pub exit_code: Option<i32>,
    pub crashed: bool,
    pub timed_out: bool,
    pub millis: u128,
}

/// Run `cmd` (with `{}` replaced by the file path, or the path appended)
/// and classify the outcome. Exit codes in `allowed` are graceful; anything
/// else (including death by signal or timeout) is a crash.
pub fn run_one(
    cmd: &[String],
    file: &Path,
    allowed: &[i32],
    timeout: Duration,
) -> Result<RunOutcome> {
    let fs = file.display().to_string();
    let mut args: Vec<String> = cmd.iter().map(|a| a.replace("{}", &fs)).collect();
    if !cmd.iter().any(|a| a.contains("{}")) {
        args.push(fs.clone());
    }
    let (prog, rest) = args
        .split_first()
        .ok_or_else(|| QaError::Invalid("empty --cmd".into()))?;
    let start = Instant::now();
    let mut child = Command::new(prog)
        .args(rest)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|source| QaError::Io {
            path: prog.clone(),
            source,
        })?;
    loop {
        if let Some(st) = child.try_wait().map_err(|source| QaError::Io {
            path: prog.clone(),
            source,
        })? {
            let code = st.code();
            let crashed = code.is_none_or(|c| !allowed.contains(&c));
            return Ok(RunOutcome {
                file: fs,
                exit_code: code,
                crashed,
                timed_out: false,
                millis: start.elapsed().as_millis(),
            });
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(RunOutcome {
                file: fs,
                exit_code: None,
                crashed: true,
                timed_out: true,
                millis: start.elapsed().as_millis(),
            });
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        serde_json::json!({"name":"hero","hp":100,"speed":3.5,"tags":["a","b"],"audio":{"volume":0.8,"mute":false}})
    }

    #[test]
    fn paths_and_missing_key() {
        let d = sample();
        let paths = all_paths(&d);
        assert!(paths.iter().any(|p| path_string(p) == "/audio/volume"));
        let mut m = d.clone();
        let mut rng = Rng::new(1);
        let p = vec![Seg::Key("audio".into()), Seg::Key("mute".into())];
        assert!(apply(&mut m, &p, Mutation::MissingKey, &mut rng, 10).is_some());
        assert!(m["audio"].get("mute").is_none());
        // missing key does not apply to array elements
        let p2 = vec![Seg::Key("tags".into()), Seg::Idx(0)];
        assert!(apply(&mut m, &p2, Mutation::MissingKey, &mut rng, 10).is_none());
    }

    #[test]
    fn generation_deterministic_and_covers_kinds() {
        let a = generate(&sample(), 30, 9, 1000);
        let b = generate(&sample(), 30, 9, 1000);
        assert_eq!(a.len(), 30);
        assert_eq!(
            a.iter().map(|x| x.0.to_string()).collect::<Vec<_>>(),
            b.iter().map(|x| x.0.to_string()).collect::<Vec<_>>()
        );
        let kinds: std::collections::BTreeSet<String> =
            a.iter().map(|x| format!("{:?}", x.1.mutation)).collect();
        assert!(kinds.len() >= 7, "{kinds:?}");
    }

    #[test]
    fn type_flip_changes_type() {
        let mut d = sample();
        let mut rng = Rng::new(1);
        apply(
            &mut d,
            &[Seg::Key("hp".into())],
            Mutation::TypeFlip,
            &mut rng,
            10,
        )
        .unwrap();
        assert_eq!(d["hp"], Value::String("100".into()));
    }
}
