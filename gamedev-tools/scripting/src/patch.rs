//! Data hot-patching: RFC 6902-style JSON patches between two versions of
//! a data directory, with identity-aware array diffs (records matched by
//! `id`/`key` via LCS), patch application, and rebasing of a concurrent
//! patch over another with conflict detection.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};
use std::collections::{BTreeMap, HashMap};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Op {
    pub op: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub value: Option<Json>,
}

impl Op {
    fn new(op: &str, path: String, value: Option<Json>) -> Op {
        Op {
            op: op.into(),
            path,
            value,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Error)]
#[error("op #{index} ({op} {path}): {msg}")]
pub struct PatchError {
    pub index: usize,
    pub op: String,
    pub path: String,
    pub msg: String,
}

pub fn escape(seg: &str) -> String {
    seg.replace('~', "~0").replace('/', "~1")
}

pub fn split_pointer(p: &str) -> Vec<String> {
    if p.is_empty() {
        return vec![];
    }
    p[1..]
        .split('/')
        .map(|s| s.replace("~1", "/").replace("~0", "~"))
        .collect()
}

const ID_KEYS: [&str; 3] = ["id", "key", "name"];

fn identity(v: &Json) -> Option<(&'static str, &Json)> {
    let o = v.as_object()?;
    ID_KEYS.iter().find_map(|k| o.get(*k).map(|x| (*k, x)))
}

fn same_entity(a: &Json, b: &Json) -> bool {
    a == b || matches!((identity(a), identity(b)), (Some(x), Some(y)) if x == y)
}

/// Compute a patch turning `old` into `new`. With `tests`, each replace and
/// remove is preceded by a `test` of the old value so stale patches fail.
pub fn diff(old: &Json, new: &Json, tests: bool) -> Vec<Op> {
    let mut ops = Vec::new();
    diff_at(old, new, String::new(), tests, &mut ops);
    ops
}

fn diff_at(old: &Json, new: &Json, path: String, tests: bool, ops: &mut Vec<Op>) {
    if old == new {
        return;
    }
    match (old, new) {
        (Json::Object(a), Json::Object(b)) => {
            for (k, v) in a {
                let p = format!("{path}/{}", escape(k));
                match b.get(k) {
                    Some(w) => diff_at(v, w, p, tests, ops),
                    None => {
                        if tests {
                            ops.push(Op::new("test", p.clone(), Some(v.clone())));
                        }
                        ops.push(Op::new("remove", p, None));
                    }
                }
            }
            for (k, w) in b {
                if !a.contains_key(k) {
                    ops.push(Op::new(
                        "add",
                        format!("{path}/{}", escape(k)),
                        Some(w.clone()),
                    ));
                }
            }
        }
        (Json::Array(a), Json::Array(b)) => diff_array(a, b, path, tests, ops),
        _ => {
            if tests {
                ops.push(Op::new("test", path.clone(), Some(old.clone())));
            }
            ops.push(Op::new("replace", path, Some(new.clone())));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    Keep(usize, usize),
    Del(usize),
    Ins(usize),
}

/// LCS alignment where elements match if equal or share an identity key.
fn align(a: &[Json], b: &[Json]) -> Option<Vec<Step>> {
    // Trim common prefix/suffix first: typical data edits touch few rows.
    let mut pre = 0;
    while pre < a.len() && pre < b.len() && same_entity(&a[pre], &b[pre]) {
        pre += 1;
    }
    let mut suf = 0;
    while suf < a.len() - pre
        && suf < b.len() - pre
        && same_entity(&a[a.len() - 1 - suf], &b[b.len() - 1 - suf])
    {
        suf += 1;
    }
    let (ma, mb) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    let (n, m) = (ma.len(), mb.len());
    if n.saturating_mul(m) > 4_000_000 {
        return None;
    }
    // dp[i][j] = LCS of ma[i..], mb[j..]
    let w = m + 1;
    let mut dp = vec![0u32; (n + 1) * w];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * w + j] = if same_entity(&ma[i], &mb[j]) {
                dp[(i + 1) * w + j + 1] + 1
            } else {
                dp[(i + 1) * w + j].max(dp[i * w + j + 1])
            };
        }
    }
    let mut steps: Vec<Step> = (0..pre).map(|i| Step::Keep(i, i)).collect();
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && same_entity(&ma[i], &mb[j]) {
            steps.push(Step::Keep(pre + i, pre + j));
            i += 1;
            j += 1;
        } else if j < m && (i == n || dp[i * w + j + 1] >= dp[(i + 1) * w + j]) {
            steps.push(Step::Ins(pre + j));
            j += 1;
        } else {
            steps.push(Step::Del(pre + i));
            i += 1;
        }
    }
    for k in 0..suf {
        steps.push(Step::Keep(a.len() - suf + k, b.len() - suf + k));
    }
    Some(steps)
}

fn diff_array(a: &[Json], b: &[Json], path: String, tests: bool, ops: &mut Vec<Op>) {
    let Some(steps) = align(a, b) else {
        if tests {
            ops.push(Op::new("test", path.clone(), Some(Json::Array(a.to_vec()))));
        }
        ops.push(Op::new("replace", path, Some(Json::Array(b.to_vec()))));
        return;
    };
    let mut idx = 0usize;
    let mut k = 0;
    while k < steps.len() {
        let p = format!("{path}/{idx}");
        match steps[k] {
            Step::Keep(i, j) => {
                diff_at(&a[i], &b[j], p, tests, ops);
                idx += 1;
            }
            // A deletion directly followed by an insertion is a replacement.
            Step::Del(i) if matches!(steps.get(k + 1), Some(Step::Ins(_))) => {
                let Some(Step::Ins(j)) = steps.get(k + 1).copied() else {
                    unreachable!()
                };
                if tests {
                    ops.push(Op::new("test", p.clone(), Some(a[i].clone())));
                }
                ops.push(Op::new("replace", p, Some(b[j].clone())));
                idx += 1;
                k += 1;
            }
            Step::Del(i) => {
                if tests {
                    ops.push(Op::new("test", p.clone(), Some(a[i].clone())));
                }
                ops.push(Op::new("remove", p, None));
            }
            Step::Ins(j) => {
                ops.push(Op::new("add", p, Some(b[j].clone())));
                idx += 1;
            }
        }
        k += 1;
    }
}

fn parent_mut<'a>(doc: &'a mut Json, segs: &[String]) -> Result<&'a mut Json, String> {
    let mut cur = doc;
    for s in segs {
        cur = match cur {
            Json::Object(m) => m.get_mut(s).ok_or_else(|| format!("no member '{s}'"))?,
            Json::Array(a) => {
                let i: usize = s.parse().map_err(|_| format!("bad array index '{s}'"))?;
                let len = a.len();
                a.get_mut(i)
                    .ok_or_else(|| format!("index {i} out of bounds (len {len})"))?
            }
            _ => return Err(format!("cannot descend into scalar at '{s}'")),
        };
    }
    Ok(cur)
}

/// Apply ops in order to `doc` (atomically: on error `doc` is untouched).
pub fn apply(doc: &Json, ops: &[Op]) -> Result<Json, PatchError> {
    let mut d = doc.clone();
    for (index, op) in ops.iter().enumerate() {
        let fail = |msg: String| PatchError {
            index,
            op: op.op.clone(),
            path: op.path.clone(),
            msg,
        };
        let segs = split_pointer(&op.path);
        let Some((last, parents)) = segs.split_last() else {
            match op.op.as_str() {
                "replace" | "add" => {
                    d = op
                        .value
                        .clone()
                        .ok_or_else(|| fail("missing value".into()))?
                }
                "test" if Some(&d) == op.value.as_ref() => {}
                _ => return Err(fail("unsupported operation on document root".into())),
            }
            continue;
        };
        let parent = parent_mut(&mut d, parents).map_err(fail)?;
        let value = || op.value.clone().ok_or_else(|| fail("missing value".into()));
        match (op.op.as_str(), parent) {
            ("add", Json::Object(m)) => {
                m.insert(last.clone(), value()?);
            }
            ("add", Json::Array(a)) => {
                let i = if last == "-" {
                    a.len()
                } else {
                    last.parse().map_err(|_| fail("bad index".into()))?
                };
                if i > a.len() {
                    return Err(fail(format!("index {i} out of bounds (len {})", a.len())));
                }
                a.insert(i, value()?);
            }
            ("remove", Json::Object(m)) => {
                m.remove(last)
                    .ok_or_else(|| fail("member does not exist".into()))?;
            }
            ("remove", Json::Array(a)) => {
                let i: usize = last.parse().map_err(|_| fail("bad index".into()))?;
                if i >= a.len() {
                    return Err(fail(format!("index {i} out of bounds (len {})", a.len())));
                }
                a.remove(i);
            }
            ("replace" | "test", parent) => {
                let slot = match parent {
                    Json::Object(m) => m.get_mut(last),
                    Json::Array(a) => last.parse::<usize>().ok().and_then(|i| a.get_mut(i)),
                    _ => None,
                }
                .ok_or_else(|| fail("target does not exist".into()))?;
                if op.op == "replace" {
                    *slot = value()?;
                } else if Some(&*slot) != op.value.as_ref() {
                    return Err(fail(
                        "test failed: value differs (data changed since the patch was made)".into(),
                    ));
                }
            }
            (o, _) => return Err(fail(format!("unsupported op '{o}' for this target"))),
        }
    }
    Ok(d)
}

fn is_prefix(a: &str, b: &str) -> bool {
    a == b || (b.starts_with(a) && b.as_bytes().get(a.len()) == Some(&b'/'))
}

#[derive(Debug, Clone, Serialize)]
pub struct Conflict {
    pub ours: Option<usize>,
    pub theirs: usize,
    pub path: String,
    pub reason: String,
}

/// Index remapping for every array that `ours` structurally edits:
/// base index → index after `ours` (None = removed by `ours`).
fn index_maps(base: &Json, ours: &[Op]) -> HashMap<String, (Vec<Option<usize>>, Vec<usize>)> {
    // For each edited array: the evolving list of base indices (None for
    // inserted elements), plus the evolving positions of inserts.
    let mut sims: HashMap<String, Vec<Option<usize>>> = HashMap::new();
    for op in ours {
        if op.op != "add" && op.op != "remove" {
            continue;
        }
        let segs = split_pointer(&op.path);
        let Some((last, parents)) = segs.split_last() else {
            continue;
        };
        let Ok(i) = last.parse::<usize>() else {
            continue;
        };
        let ppath: String = parents.iter().map(|s| format!("/{}", escape(s))).collect();
        let Some(len) = pointer_get(base, parents)
            .and_then(Json::as_array)
            .map(Vec::len)
        else {
            continue;
        };
        let sim = sims
            .entry(ppath)
            .or_insert_with(|| (0..len).map(Some).collect());
        if op.op == "add" && i <= sim.len() {
            sim.insert(i, None);
        } else if op.op == "remove" && i < sim.len() {
            sim.remove(i);
        }
    }
    sims.into_iter()
        .map(|(p, sim)| {
            let len = sim
                .iter()
                .flatten()
                .max()
                .map_or(0, |m| m + 1)
                .max(sim.len());
            let mut map = vec![None; len];
            let mut inserted = Vec::new();
            for (pos, orig) in sim.iter().enumerate() {
                match orig {
                    Some(o) => map[*o] = Some(pos),
                    None => inserted.push(pos),
                }
            }
            (p, (map, inserted))
        })
        .collect()
}

fn pointer_get<'a>(doc: &'a Json, segs: &[String]) -> Option<&'a Json> {
    let mut cur = doc;
    for s in segs {
        cur = match cur {
            Json::Object(m) => m.get(s)?,
            Json::Array(a) => a.get(s.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// Rebase `theirs` (made against `base`) so it applies after `ours`.
/// Array indices are remapped through `ours`' inserts/removals; edits that
/// touch the same values (or records `ours` deleted) are conflicts.
pub fn rebase(base: &Json, ours: &[Op], theirs: &[Op]) -> (Vec<Op>, Vec<Conflict>) {
    let maps = index_maps(base, ours);
    let mut out = Vec::new();
    let mut conflicts = Vec::new();
    'next: for (ti, op) in theirs.iter().enumerate() {
        let segs = split_pointer(&op.path);
        let mut mapped = String::new();
        for (k, s) in segs.iter().enumerate() {
            let mut seg = s.clone();
            if let (Some((map, inserted)), Ok(i)) = (maps.get(&mapped), s.parse::<usize>()) {
                let is_last = k + 1 == segs.len();
                if is_last && op.op == "add" {
                    // insertion point: before base element i (or at the end)
                    let pos = if i < map.len() {
                        map[i]
                    } else {
                        Some(map.iter().flatten().count() + inserted.len())
                    };
                    match pos {
                        Some(p)
                            if !inserted.contains(&p)
                                && !(p > 0 && inserted.contains(&(p - 1))) =>
                        {
                            seg = p.to_string()
                        }
                        _ => {
                            conflicts.push(Conflict {
                                ours: None,
                                theirs: ti,
                                path: op.path.clone(),
                                reason: "both patches insert at the same array position".into(),
                            });
                            continue 'next;
                        }
                    }
                } else {
                    match map.get(i).copied().flatten() {
                        Some(p) => seg = p.to_string(),
                        None => {
                            conflicts.push(Conflict {
                                ours: None,
                                theirs: ti,
                                path: op.path.clone(),
                                reason: "edits an element that the other patch removed".into(),
                            });
                            continue 'next;
                        }
                    }
                }
            }
            mapped.push('/');
            mapped.push_str(&escape(&seg));
        }
        let new_op = Op {
            op: op.op.clone(),
            path: mapped,
            value: op.value.clone(),
        };
        if op.op != "test" {
            for (oi, o) in ours.iter().enumerate() {
                if *o == new_op {
                    continue 'next; // identical change on both sides
                }
                // Array inserts/removals in `ours` were folded into the index
                // maps above (edits to removed elements already conflict).
                let structural = matches!(o.op.as_str(), "add" | "remove")
                    && o.path
                        .rsplit('/')
                        .next()
                        .is_some_and(|l| l.parse::<usize>().is_ok());
                if o.op == "test" || structural {
                    continue;
                }
                if is_prefix(&o.path, &new_op.path) || is_prefix(&new_op.path, &o.path) {
                    conflicts.push(Conflict {
                        ours: Some(oi),
                        theirs: ti,
                        path: new_op.path.clone(),
                        reason: format!("both patches change {}", o.path),
                    });
                    continue 'next;
                }
            }
        }
        out.push(new_op);
    }
    (out, conflicts)
}

/// Load a data directory (`*.json` files) as one object keyed by file name.
pub fn load_tree(dir: &std::path::Path) -> std::io::Result<Json> {
    let mut files = BTreeMap::new();
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        if p.extension().is_some_and(|x| x == "json") {
            let src = std::fs::read_to_string(&p)?;
            let v: Json = serde_json::from_str(&src).map_err(|e| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("{}: {e}", p.display()),
                )
            })?;
            files.insert(p.file_name().unwrap().to_string_lossy().to_string(), v);
        }
    }
    Ok(Json::Object(files.into_iter().collect::<Map<_, _>>()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keyed_array_diff_is_minimal_and_applies() {
        let old = json!({"items": [{"id": "a", "p": 1}, {"id": "b", "p": 2}, {"id": "c", "p": 3}]});
        let new = json!({"items": [{"id": "b", "p": 5}, {"id": "c", "p": 3}, {"id": "d", "p": 4}]});
        let ops = diff(&old, &new, false);
        assert_eq!(ops.len(), 3, "{ops:#?}");
        assert_eq!(ops[0], Op::new("remove", "/items/0".into(), None));
        assert_eq!(ops[1].path, "/items/0/p");
        assert_eq!(apply(&old, &ops).unwrap(), new);
    }

    #[test]
    fn tests_detect_stale_patches() {
        let old = json!({"hp": 10});
        let ops = diff(&old, &json!({"hp": 12}), true);
        assert!(apply(&json!({"hp": 11}), &ops)
            .unwrap_err()
            .msg
            .contains("test failed"));
    }

    #[test]
    fn rebase_remaps_indices_and_finds_conflicts() {
        let base = json!({"t": [{"id": 1, "v": 0}, {"id": 2, "v": 0}, {"id": 3, "v": 0}]});
        let ours = diff(
            &base,
            &json!({"t": [{"id": 0, "v": 9}, {"id": 1, "v": 0}, {"id": 3, "v": 1}]}),
            false,
        );
        let theirs = diff(
            &base,
            &json!({"t": [{"id": 1, "v": 0}, {"id": 2, "v": 0}, {"id": 3, "v": 7}]}),
            false,
        );
        let (_, c) = rebase(&base, &ours, &theirs);
        assert_eq!(c.len(), 1, "{c:#?}");
        assert_eq!(c[0].path, "/t/2/v");
        let theirs = diff(
            &base,
            &json!({"t": [{"id": 1, "v": 5}, {"id": 2, "v": 0}, {"id": 3, "v": 0}]}),
            false,
        );
        let (rebased, c) = rebase(&base, &ours, &theirs);
        assert!(c.is_empty());
        let merged = apply(&apply(&base, &ours).unwrap(), &rebased).unwrap();
        assert_eq!(
            merged,
            json!({"t": [{"id": 0, "v": 9}, {"id": 1, "v": 5}, {"id": 3, "v": 1}]})
        );
        let theirs = diff(
            &base,
            &json!({"t": [{"id": 1, "v": 0}, {"id": 2, "v": 4}, {"id": 3, "v": 0}]}),
            false,
        );
        let (_, c) = rebase(&base, &ours, &theirs);
        assert!(c[0].reason.contains("removed"));
    }

    #[test]
    fn pointer_escaping_round_trips() {
        assert_eq!(
            split_pointer(&format!("/{}", escape("a/b~c"))),
            vec!["a/b~c"]
        );
    }
}
