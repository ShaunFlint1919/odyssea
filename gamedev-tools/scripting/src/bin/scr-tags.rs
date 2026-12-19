//! scr-tags: validate gameplay tag registries, find unknown/unused tags in
//! data, and run hierarchical container queries over records.

use anyhow::Result;
use clap::{Parser, Subcommand};
use gdt_scripting::cli::{self, EXIT_OK};
use gdt_scripting::diag::{json_array_element_positions, Diagnostic, Severity};
use gdt_scripting::tags::{BitSet, Query, Registry};
use serde_json::{json, Value as Json};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "scr-tags",
    about = "Hierarchical gameplay tag registry checker and query engine"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Validate the registry and (optionally) tag usage in a data directory.
    Check {
        #[arg(long)]
        registry: PathBuf,
        #[arg(long)]
        data: Option<PathBuf>,
        /// Record fields holding tag lists.
        #[arg(long, value_delimiter = ',', default_value = "tags")]
        fields: Vec<String>,
        /// Allow undeclared parent tags.
        #[arg(long)]
        implicit_parents: bool,
        /// Fail on warnings (unused tags, implicit parents).
        #[arg(long)]
        strict: bool,
    },
    /// List records whose tags satisfy a hierarchical query.
    Query {
        #[arg(long)]
        registry: PathBuf,
        #[arg(long)]
        data: PathBuf,
        #[arg(long, value_delimiter = ',', default_value = "tags")]
        fields: Vec<String>,
        /// Records must match all of these (descendants count).
        #[arg(long, value_delimiter = ',')]
        all: Vec<String>,
        /// ...and at least one of these.
        #[arg(long, value_delimiter = ',')]
        any: Vec<String>,
        /// ...and none of these.
        #[arg(long, value_delimiter = ',')]
        none: Vec<String>,
        /// Re-run the query this many times to report throughput.
        #[arg(long, default_value_t = 1)]
        repeat: u32,
    },
}

struct Rec {
    file: String,
    line: u32,
    col: u32,
    id: String,
    tags: Vec<String>,
}

fn scan(dir: &Path, fields: &[String]) -> Result<Vec<Rec>> {
    let mut out = Vec::new();
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    paths.sort();
    for p in paths {
        let src = cli::read(&p)?;
        let Ok(Json::Array(rows)) = serde_json::from_str::<Json>(&src) else {
            continue;
        };
        let pos = json_array_element_positions(&src);
        for (i, row) in rows.iter().enumerate() {
            let mut tags = Vec::new();
            for f in fields {
                if let Some(Json::Array(a)) = row.get(f) {
                    tags.extend(a.iter().filter_map(|t| t.as_str().map(String::from)));
                }
            }
            let (line, col) = pos.get(i).copied().unwrap_or((1, 1));
            let id = row
                .get("id")
                .map(|v| {
                    v.as_str()
                        .map(String::from)
                        .unwrap_or_else(|| v.to_string())
                })
                .unwrap_or_else(|| format!("#{i}"));
            out.push(Rec {
                file: p.display().to_string(),
                line,
                col,
                id,
                tags,
            });
        }
    }
    Ok(out)
}

fn ids(r: &Registry, names: &[String]) -> Result<Vec<u32>> {
    names
        .iter()
        .map(|n| {
            r.id(n).ok_or_else(|| {
                let hint = r
                    .suggest(n)
                    .map(|s| format!(" (did you mean '{s}'?)"))
                    .unwrap_or_default();
                anyhow::anyhow!("unknown tag '{n}' in query{hint}")
            })
        })
        .collect()
}

fn main() {
    cli::run_main(real_main)
}

fn real_main() -> Result<i32> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Check {
            registry,
            data,
            fields,
            implicit_parents,
            strict,
        } => {
            let file = registry.display().to_string();
            let (reg, mut diags) = Registry::parse(&file, &cli::read(&registry)?, implicit_parents);
            let mut records = 0;
            if let Some(dir) = &data {
                let recs = scan(dir, &fields)?;
                records = recs.len();
                let mut used = BitSet::with_capacity(reg.names.len());
                for r in &recs {
                    for t in &r.tags {
                        match reg.id(t) {
                            Some(id) => used.union_with(&reg.ancestors[id as usize]),
                            None => {
                                let hint = reg
                                    .suggest(t)
                                    .map(|s| format!(" (did you mean '{s}'?)"))
                                    .unwrap_or_default();
                                diags.push(Diagnostic::error(
                                    &r.file,
                                    r.line,
                                    r.col,
                                    "unknown-tag",
                                    format!("record '{}': tag '{t}' is not registered{hint}", r.id),
                                ));
                            }
                        }
                    }
                }
                for (i, name) in reg.names.iter().enumerate() {
                    if !used.contains(i as u32) && reg.line[i] != 0 {
                        diags.push(Diagnostic::warning(
                            &file,
                            reg.line[i],
                            1,
                            "unused-tag",
                            format!("tag '{name}' is never used by any record"),
                        ));
                    }
                }
            }
            if cli.json {
                cli::print_json(
                    &json!({"tags": reg.names.len(), "records": records, "diagnostics": diags}),
                );
            } else {
                for d in &diags {
                    println!("{d}");
                }
                let errs = diags
                    .iter()
                    .filter(|d| d.severity == Severity::Error)
                    .count();
                println!(
                    "{} tag(s), {records} record(s), {errs} error(s), {} warning(s)",
                    reg.names.len(),
                    diags.len() - errs
                );
            }
            Ok(cli::diag_exit(&diags, strict))
        }
        Cmd::Query {
            registry,
            data,
            fields,
            all,
            any,
            none,
            repeat,
        } => {
            let file = registry.display().to_string();
            let (reg, _) = Registry::parse(&file, &cli::read(&registry)?, true);
            let q = Query {
                all: reg.query_set(&ids(&reg, &all)?),
                any: (!any.is_empty())
                    .then(|| ids(&reg, &any))
                    .transpose()?
                    .map(|v| reg.query_set(&v)),
                none: reg.query_set(&ids(&reg, &none)?),
            };
            let recs = scan(&data, &fields)?;
            // Unknown tags are skipped here; `check` reports them.
            let containers: Vec<BitSet> = recs
                .iter()
                .map(|r| {
                    let v: Vec<u32> = r.tags.iter().filter_map(|t| reg.id(t)).collect();
                    reg.container(&v)
                })
                .collect();
            let start = Instant::now();
            let mut hits = Vec::new();
            for k in 0..repeat.max(1) {
                let mut h = Vec::new();
                for (i, c) in containers.iter().enumerate() {
                    if q.eval(c) {
                        h.push(i);
                    }
                }
                if k == 0 {
                    hits = h;
                }
            }
            let evals = containers.len() as f64 * repeat.max(1) as f64;
            let ns = start.elapsed().as_nanos() as f64 / evals.max(1.0);
            if cli.json {
                let m: Vec<_> = hits.iter().map(|&i| json!({"id": recs[i].id, "file": recs[i].file, "line": recs[i].line, "tags": recs[i].tags})).collect();
                cli::print_json(&json!({"matches": m, "records": recs.len(), "ns_per_record": ns}));
            } else {
                for &i in &hits {
                    let r = &recs[i];
                    println!(
                        "{}:{}:{}: {} [{}]",
                        r.file,
                        r.line,
                        r.col,
                        r.id,
                        r.tags.join(", ")
                    );
                }
                println!(
                    "{} of {} record(s) match ({ns:.1} ns/record)",
                    hits.len(),
                    recs.len()
                );
            }
            Ok(EXIT_OK)
        }
    }
}
