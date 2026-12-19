//! Player-database schema migration planner: diffs consecutive schema versions
//! into expand / migrate / contract phases that are safe for rolling deploys
//! (old and new app versions running at once), with FK-aware ordering.

use crate::common::{invalid, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Column {
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(default)]
    pub pk: bool,
    #[serde(default)]
    pub nullable: bool,
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub renamed_from: Option<String>,
    /// Foreign key target `table.column`.
    #[serde(default)]
    pub fk: Option<String>,
    #[serde(default)]
    pub index: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Table {
    pub columns: BTreeMap<String, Column>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Version {
    pub id: u32,
    #[serde(default)]
    pub tables: BTreeMap<String, Table>,
    /// Columns this app version reads, per table.
    #[serde(default)]
    pub reads: BTreeMap<String, Vec<String>>,
    /// Columns this app version writes on insert/update, per table.
    #[serde(default)]
    pub writes: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Schema {
    #[serde(default)]
    pub allow_narrowing: bool,
    pub versions: Vec<Version>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Transition {
    pub from: u32,
    pub to: u32,
    /// Before the rolling deploy: additive changes, compatible with the old app.
    pub expand: Vec<String>,
    /// During/after deploy: backfills and dual writes.
    pub migrate: Vec<String>,
    /// After every old instance is gone: destructive changes.
    pub contract: Vec<String>,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub version_errors: Vec<String>,
    pub transitions: Vec<Transition>,
}

impl Plan {
    pub fn error_count(&self) -> usize {
        self.version_errors.len()
            + self
                .transitions
                .iter()
                .map(|t| t.errors.len())
                .sum::<usize>()
    }
}

/// Integer / float widening ladder; `true` if `from -> to` never loses data.
pub fn is_widening(from: &str, to: &str) -> bool {
    const LADDERS: [&[&str]; 4] = [
        &["i8", "i16", "i32", "i64"],
        &["u8", "u16", "u32", "u64"],
        &["f32", "f64"],
        &["varchar", "string", "text"],
    ];
    if from == to {
        return true;
    }
    for l in LADDERS {
        if let (Some(a), Some(b)) = (
            l.iter().position(|x| *x == from),
            l.iter().position(|x| *x == to),
        ) {
            return a < b;
        }
    }
    // Unsigned fits into a strictly larger signed type.
    matches!(
        (from, to),
        ("u8", "i16" | "i32" | "i64")
            | ("u16", "i32" | "i64")
            | ("u32", "i64")
            | ("i8" | "i16" | "i32" | "u8" | "u16", "f64")
    )
}

/// Order tables so FK targets come first (Kahn's algorithm). Err on cycles.
pub fn fk_order(tables: &BTreeMap<String, Table>) -> std::result::Result<Vec<String>, String> {
    let mut deps: BTreeMap<&str, BTreeSet<&str>> = tables
        .keys()
        .map(|t| (t.as_str(), BTreeSet::new()))
        .collect();
    for (name, t) in tables {
        for c in t.columns.values() {
            if let Some((target, _)) = c.fk.as_deref().and_then(|f| f.split_once('.')) {
                if target != name && tables.contains_key(target) {
                    deps.get_mut(name.as_str()).expect("present").insert(target);
                }
            }
        }
    }
    let mut out = vec![];
    let mut ready: BTreeSet<&str> = deps
        .iter()
        .filter(|(_, d)| d.is_empty())
        .map(|(n, _)| *n)
        .collect();
    while let Some(n) = ready.pop_first() {
        out.push(n.to_string());
        deps.remove(n);
        for (m, d) in deps.iter_mut() {
            if d.remove(n) && d.is_empty() {
                ready.insert(m);
            }
        }
    }
    if deps.is_empty() {
        Ok(out)
    } else {
        Err(format!(
            "foreign-key cycle among tables: {}",
            deps.keys().copied().collect::<Vec<_>>().join(", ")
        ))
    }
}

fn check_version(v: &Version, errs: &mut Vec<String>) {
    for (what, map) in [("reads", &v.reads), ("writes", &v.writes)] {
        for (table, cols) in map {
            match v.tables.get(table) {
                None => errs.push(format!(
                    "v{} {what} table {table} which does not exist in its schema",
                    v.id
                )),
                Some(t) => {
                    for c in cols {
                        if !t.columns.contains_key(c) {
                            errs.push(format!(
                                "v{} {what} {table}.{c} which does not exist in its schema",
                                v.id
                            ));
                        }
                    }
                }
            }
        }
    }
    for (tn, t) in &v.tables {
        for (cn, c) in &t.columns {
            if let Some(f) = &c.fk {
                let ok = f.split_once('.').is_some_and(|(tt, cc)| {
                    v.tables.get(tt).is_some_and(|x| x.columns.contains_key(cc))
                });
                if !ok {
                    errs.push(format!("v{}: {tn}.{cn} references missing {f}", v.id));
                }
            }
        }
        // Columns the version writes must cover NOT NULL columns without defaults.
        if let Some(w) = v.writes.get(tn) {
            for (cn, c) in &t.columns {
                if !c.nullable && c.default.is_none() && !c.pk && !w.contains(cn) {
                    errs.push(format!(
                        "v{} inserts into {tn} without NOT NULL column {cn} (no default)",
                        v.id
                    ));
                }
            }
        }
    }
    if let Err(e) = fk_order(&v.tables) {
        errs.push(format!("v{}: {e}", v.id));
    }
}

fn diff(old: &Version, new: &Version, allow_narrowing: bool) -> Transition {
    let mut t = Transition {
        from: old.id,
        to: new.id,
        ..Default::default()
    };
    let new_order = fk_order(&new.tables).unwrap_or_else(|_| new.tables.keys().cloned().collect());
    let old_order = fk_order(&old.tables).unwrap_or_else(|_| old.tables.keys().cloned().collect());
    // New tables in dependency order.
    for name in &new_order {
        if !old.tables.contains_key(name) {
            let cols: Vec<String> = new.tables[name]
                .columns
                .iter()
                .map(|(c, d)| format!("{c} {}{}", d.ty, if d.pk { " PRIMARY KEY" } else { "" }))
                .collect();
            t.expand
                .push(format!("CREATE TABLE {name} ({})", cols.join(", ")));
            for (cn, c) in &new.tables[name].columns {
                if let Some(f) = &c.fk {
                    t.expand.push(format!(
                        "ALTER TABLE {name} ADD FOREIGN KEY ({cn}) REFERENCES {f}"
                    ));
                }
                if c.index {
                    t.expand
                        .push(format!("CREATE INDEX ix_{name}_{cn} ON {name} ({cn})"));
                }
            }
        }
    }
    for name in &new_order {
        let Some(ot) = old.tables.get(name) else {
            continue;
        };
        let nt = &new.tables[name];
        let renamed: BTreeSet<&str> = nt
            .columns
            .values()
            .filter_map(|c| c.renamed_from.as_deref())
            .collect();
        let old_writes_table = old.writes.get(name);
        for (cn, c) in &nt.columns {
            match ot.columns.get(cn) {
                None => {
                    if let Some(src) = &c.renamed_from {
                        if !ot.columns.contains_key(src) {
                            t.errors.push(format!(
                                "{name}.{cn} renamed_from {src}, which does not exist in v{}",
                                old.id
                            ));
                            continue;
                        }
                        t.expand
                            .push(format!("ALTER TABLE {name} ADD COLUMN {cn} {} NULL", c.ty));
                        t.migrate.push(format!("dual-write {name}.{src} -> {name}.{cn}; backfill UPDATE {name} SET {cn} = {src} WHERE {cn} IS NULL"));
                        if !c.nullable {
                            t.contract
                                .push(format!("ALTER TABLE {name} ALTER COLUMN {cn} SET NOT NULL"));
                        }
                        t.contract
                            .push(format!("ALTER TABLE {name} DROP COLUMN {src}"));
                        if old.reads.get(name).is_some_and(|r| r.contains(src)) {
                            t.warnings.push(format!("v{} reads {name}.{src}: keep dual writes until every v{} instance is drained", old.id, old.id));
                        }
                    } else if !c.nullable && c.default.is_none() {
                        t.errors.push(format!("{name}.{cn} added NOT NULL without default: v{} inserts would fail during the rolling deploy", old.id));
                    } else {
                        let d = c
                            .default
                            .as_ref()
                            .map(|d| format!(" DEFAULT {d}"))
                            .unwrap_or_default();
                        t.expand.push(format!(
                            "ALTER TABLE {name} ADD COLUMN {cn} {}{}{d}",
                            c.ty,
                            if c.nullable { " NULL" } else { " NOT NULL" }
                        ));
                    }
                    if c.index {
                        t.expand.push(format!(
                            "CREATE INDEX CONCURRENTLY ix_{name}_{cn} ON {name} ({cn})"
                        ));
                    }
                    if let Some(f) = &c.fk {
                        t.expand.push(format!(
                            "ALTER TABLE {name} ADD FOREIGN KEY ({cn}) REFERENCES {f} NOT VALID"
                        ));
                        t.migrate.push(format!(
                            "ALTER TABLE {name} VALIDATE CONSTRAINT fk_{name}_{cn}"
                        ));
                    }
                }
                Some(oc) => {
                    if oc.pk != c.pk {
                        t.errors.push(format!(
                            "{name}.{cn}: primary key change is not online-safe"
                        ));
                    }
                    if oc.ty != c.ty {
                        if is_widening(&oc.ty, &c.ty) {
                            t.expand.push(format!(
                                "ALTER TABLE {name} ALTER COLUMN {cn} TYPE {} -- widening {}",
                                c.ty, oc.ty
                            ));
                        } else if allow_narrowing {
                            t.warnings.push(format!("{name}.{cn}: narrowing {} -> {} allowed by config; verify data fits", oc.ty, c.ty));
                            t.contract.push(format!(
                                "ALTER TABLE {name} ALTER COLUMN {cn} TYPE {}",
                                c.ty
                            ));
                        } else {
                            t.errors.push(format!("{name}.{cn}: narrowing type change {} -> {} can lose data and break v{} writes", oc.ty, c.ty, old.id));
                        }
                    }
                    if oc.nullable && !c.nullable {
                        t.migrate.push(format!(
                            "backfill NULLs in {name}.{cn}{}",
                            c.default
                                .as_ref()
                                .map(|d| format!(" with {d}"))
                                .unwrap_or_default()
                        ));
                        t.contract
                            .push(format!("ALTER TABLE {name} ALTER COLUMN {cn} SET NOT NULL"));
                    } else if !oc.nullable && c.nullable {
                        t.expand.push(format!(
                            "ALTER TABLE {name} ALTER COLUMN {cn} DROP NOT NULL"
                        ));
                    }
                    if !oc.index && c.index {
                        t.expand.push(format!(
                            "CREATE INDEX CONCURRENTLY ix_{name}_{cn} ON {name} ({cn})"
                        ));
                    } else if oc.index && !c.index {
                        t.contract.push(format!("DROP INDEX ix_{name}_{cn}"));
                    }
                }
            }
        }
        for (cn, oc) in &ot.columns {
            if nt.columns.contains_key(cn) || renamed.contains(cn.as_str()) {
                continue;
            }
            // The new app stops writing it; a NOT NULL column without default would reject its inserts.
            let new_writes = new.writes.contains_key(name);
            if !oc.nullable && oc.default.is_none() && !oc.pk && new_writes {
                t.expand.push(format!(
                    "ALTER TABLE {name} ALTER COLUMN {cn} DROP NOT NULL -- v{} no longer writes it",
                    new.id
                ));
            }
            if old_writes_table.is_some_and(|w| w.contains(cn))
                || old.reads.get(name).is_some_and(|r| r.contains(cn))
            {
                t.warnings.push(format!(
                    "{name}.{cn} still used by v{}: drop deferred to contract phase",
                    old.id
                ));
            }
            t.contract
                .push(format!("ALTER TABLE {name} DROP COLUMN {cn}"));
        }
    }
    // Dropped tables, dependents first.
    for name in old_order.iter().rev() {
        if !new.tables.contains_key(name) {
            if old.reads.contains_key(name) {
                t.warnings.push(format!(
                    "table {name} still read by v{}: drop deferred to contract phase",
                    old.id
                ));
            }
            t.contract.push(format!("DROP TABLE {name}"));
        }
    }
    // Contract steps must not break the version being deployed.
    for (table, cols) in &new.reads {
        for c in cols {
            let dropped = t.contract.iter().any(|s| {
                s == &format!("ALTER TABLE {table} DROP COLUMN {c}")
                    || s == &format!("DROP TABLE {table}")
            });
            if dropped {
                t.errors.push(format!(
                    "v{} reads {table}.{c}, which this transition drops",
                    new.id
                ));
            }
        }
    }
    t
}

pub fn plan(schema: &Schema) -> Result<Plan> {
    if schema.versions.is_empty() {
        return Err(invalid("no versions"));
    }
    if schema.versions.windows(2).any(|w| w[1].id <= w[0].id) {
        return Err(invalid("version ids must be strictly increasing"));
    }
    let mut version_errors = vec![];
    for v in &schema.versions {
        check_version(v, &mut version_errors);
    }
    let transitions = schema
        .versions
        .windows(2)
        .map(|w| diff(&w[0], &w[1], schema.allow_narrowing))
        .collect();
    Ok(Plan {
        version_errors,
        transitions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = r#"
[[versions]]
id = 1
[versions.tables.players.columns]
id = { type = "u64", pk = true }
name = { type = "string" }
gold = { type = "i32" }
[versions.reads]
players = ["id", "name", "gold"]
[versions.writes]
players = ["name", "gold"]

[[versions]]
id = 2
[versions.tables.players.columns]
id = { type = "u64", pk = true }
display_name = { type = "string", renamed_from = "name" }
gold = { type = "i64" }
gems = { type = "i32", default = "0" }
[versions.tables.items.columns]
id = { type = "u64", pk = true }
owner = { type = "u64", fk = "players.id", index = true }
[versions.reads]
players = ["id", "display_name", "gold", "gems"]
"#;

    #[test]
    fn rename_is_expand_contract() {
        let s: Schema = toml::from_str(OK).unwrap();
        let p = plan(&s).unwrap();
        assert_eq!(p.error_count(), 0, "{p:#?}");
        let t = &p.transitions[0];
        assert!(t
            .expand
            .iter()
            .any(|x| x.contains("ADD COLUMN display_name")));
        assert!(t.contract.iter().any(|x| x.ends_with("DROP COLUMN name")));
        assert!(t.expand.iter().any(|x| x.contains("widening")));
        assert!(t
            .expand
            .iter()
            .position(|x| x.starts_with("CREATE TABLE items"))
            .is_some());
    }

    #[test]
    fn unsafe_changes_are_errors() {
        let bad = OK
            .replace("gold = { type = \"i64\" }", "gold = { type = \"i16\" }")
            .replace(
                "gems = { type = \"i32\", default = \"0\" }",
                "gems = { type = \"i32\" }",
            );
        let s: Schema = toml::from_str(&bad).unwrap();
        let p = plan(&s).unwrap();
        assert_eq!(
            p.transitions[0].errors.len(),
            2,
            "{:#?}",
            p.transitions[0].errors
        );
    }

    #[test]
    fn fk_cycle_detected_and_order() {
        let s: Schema = toml::from_str(OK).unwrap();
        assert_eq!(
            fk_order(&s.versions[1].tables).unwrap(),
            vec!["players", "items"]
        );
        let mut t = s.versions[1].tables.clone();
        t.get_mut("players")
            .unwrap()
            .columns
            .get_mut("gold")
            .unwrap()
            .fk = Some("items.id".into());
        assert!(fk_order(&t).is_err());
        assert!(is_widening("u32", "i64") && !is_widening("i64", "i32"));
    }
}
