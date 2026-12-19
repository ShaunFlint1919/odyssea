//! scr-formula: evaluate, verify and sweep designer formulas.

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use gdt_scripting::cli::{self, EXIT_CHECK, EXIT_OK};
use gdt_scripting::diag::{line_col, Diagnostic, Severity};
use gdt_scripting::formula::{grid, parse_range, Fault, Formula};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "scr-formula",
    about = "Safe designer formula evaluator, verifier and sweeper"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Evaluate one expression: scr-formula eval "base * 2" --set base=10
    Eval {
        expr: String,
        #[arg(long = "set")]
        sets: Vec<String>,
    },
    /// Verify every formula in a TOML sheet over its declared variable ranges.
    Check {
        file: PathBuf,
        /// Results with a larger magnitude count as overflow.
        #[arg(long, default_value_t = 1e12)]
        max_abs: f64,
        /// Maximum grid points per variable.
        #[arg(long, default_value_t = 200)]
        max_points: usize,
    },
    /// Tabulate one formula over a variable grid (CSV).
    Sweep {
        file: PathBuf,
        #[arg(long)]
        formula: String,
        /// Override a range: name=lo..hi:step
        #[arg(long = "var")]
        vars: Vec<String>,
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(Deserialize)]
struct VarSpec {
    min: f64,
    max: f64,
    step: Option<f64>,
}

#[derive(Deserialize)]
struct Sheet {
    #[serde(default)]
    vars: BTreeMap<String, VarSpec>,
    formulas: BTreeMap<String, toml::Spanned<String>>,
}

struct Grid {
    names: Vec<String>,
    points: Vec<Vec<f64>>,
}

/// Iterate the Cartesian product of the grid for `f`'s variables, calling
/// `visit` with the bound values. Allocation-free per point.
fn for_each_point(f: &Formula, g: &Grid, mut visit: impl FnMut(&[f64]) -> bool) -> Result<u64> {
    let axes: Vec<&Vec<f64>> = f
        .vars
        .iter()
        .map(|v| {
            g.names
                .iter()
                .position(|n| n == v)
                .map(|i| &g.points[i])
                .ok_or_else(|| anyhow::anyhow!("variable '{v}' has no declared range"))
        })
        .collect::<Result<_>>()?;
    let mut idx = vec![0usize; axes.len()];
    let mut vals: Vec<f64> = axes.iter().map(|a| a[0]).collect();
    let mut n = 0u64;
    loop {
        n += 1;
        if !visit(&vals) {
            return Ok(n);
        }
        let mut k = 0;
        loop {
            if k == axes.len() {
                return Ok(n);
            }
            idx[k] += 1;
            if idx[k] < axes[k].len() {
                vals[k] = axes[k][idx[k]];
                break;
            }
            idx[k] = 0;
            vals[k] = axes[k][0];
            k += 1;
        }
    }
}

fn load(file: &Path, max_points: usize) -> Result<(String, Sheet, Grid)> {
    let src = cli::read(file)?;
    let sheet: Sheet = toml::from_str(&src)
        .with_context(|| format!("{}: invalid formula sheet", file.display()))?;
    let mut g = Grid {
        names: vec![],
        points: vec![],
    };
    for (name, v) in &sheet.vars {
        if v.max < v.min {
            bail!("variable '{name}': max < min");
        }
        let step = v.step.unwrap_or(((v.max - v.min) / 20.0).max(1e-9));
        g.names.push(name.clone());
        g.points.push(grid(v.min, v.max, step, max_points));
    }
    Ok((src, sheet, g))
}

fn main() {
    cli::run_main(real_main)
}

fn real_main() -> Result<i32> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Eval { expr, sets } => {
            let f = Formula::parse(&expr)
                .map_err(|e| anyhow::anyhow!("<expr>:1:{}: {}", e.col, e.msg))?;
            let mut binds = BTreeMap::new();
            for s in &sets {
                let (n, lo, _, _) = parse_range(s).map_err(anyhow::Error::msg)?;
                binds.insert(n, lo);
            }
            let r = f.eval_named(|n| binds.get(n).copied());
            if cli.json {
                cli::print_json(
                    &json!({"expr": expr, "vars": f.vars, "value": r.as_ref().ok(), "error": r.as_ref().err()}),
                );
            } else {
                match &r {
                    Ok(v) => println!("{v}"),
                    Err(e) => eprintln!("error: {e}"),
                }
            }
            Ok(if r.is_ok() { EXIT_OK } else { EXIT_CHECK })
        }
        Cmd::Check {
            file,
            max_abs,
            max_points,
        } => {
            let (src, sheet, g) = load(&file, max_points)?;
            let fname = file.display().to_string();
            let mut diags = Vec::new();
            let mut reports = Vec::new();
            for (name, spanned) in &sheet.formulas {
                let text = spanned.get_ref();
                let (line, col0) = line_col(&src, spanned.span().start + 1);
                let at = |c: u32| (line, col0 + c - 1);
                let f = match Formula::parse(text) {
                    Ok(f) => f,
                    Err(e) => {
                        let (l, c) = at(e.col);
                        diags.push(Diagnostic::error(
                            &fname,
                            l,
                            c,
                            "parse",
                            format!("{name}: {}", e.msg),
                        ));
                        continue;
                    }
                };
                let missing: Vec<&String> =
                    f.vars.iter().filter(|v| !g.names.contains(v)).collect();
                if !missing.is_empty() {
                    let (l, c) = at(1);
                    diags.push(Diagnostic::error(
                        &fname,
                        l,
                        c,
                        "unbound",
                        format!("{name}: variables without a declared range: {missing:?}"),
                    ));
                    continue;
                }
                let ranges: Vec<(f64, f64)> = f
                    .vars
                    .iter()
                    .map(|v| (sheet.vars[v].min, sheet.vars[v].max))
                    .collect();
                let (bounds, warns) = f.bounds(&ranges);
                // Concrete sweep: find witnesses for each fault class.
                let mut stack = Vec::with_capacity(16);
                let mut witness: BTreeMap<&str, (String, Vec<f64>, u32)> = BTreeMap::new();
                let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
                let start = Instant::now();
                let evals = for_each_point(&f, &g, |vals| {
                    match f.eval_with(vals, &mut stack) {
                        Ok(v) if v.abs() > max_abs => {
                            witness.entry("overflow").or_insert_with(|| {
                                (format!("|result| {v} exceeds {max_abs}"), vals.to_vec(), 1)
                            });
                        }
                        Ok(v) => {
                            lo = lo.min(v);
                            hi = hi.max(v);
                        }
                        Err(fault) => {
                            let (key, col) = match fault {
                                Fault::DivByZero { col } => ("div-by-zero", col),
                                Fault::NaN => ("nan", 1),
                                Fault::Overflow => ("overflow", 1),
                            };
                            witness
                                .entry(key)
                                .or_insert_with(|| (fault.to_string(), vals.to_vec(), col));
                        }
                    }
                    true
                })?;
                let ns = start.elapsed().as_nanos() as f64 / evals.max(1) as f64;
                for (code, (msg, vals, col)) in &witness {
                    let (l, c) = at(*col);
                    let binding: Vec<String> = f
                        .vars
                        .iter()
                        .zip(vals)
                        .map(|(n, v)| format!("{n}={v}"))
                        .collect();
                    diags.push(Diagnostic::error(
                        &fname,
                        l,
                        c,
                        code,
                        format!("{name}: {msg} when {}", binding.join(", ")),
                    ));
                }
                if witness.is_empty() {
                    for w in &warns {
                        let (l, c) = at(1);
                        diags.push(Diagnostic::warning(
                            &fname,
                            l,
                            c,
                            "maybe",
                            format!("{name}: {w} (no grid point triggers it)"),
                        ));
                    }
                }
                reports.push(json!({
                    "formula": name, "vars": f.vars, "evaluations": evals, "ns_per_eval": ns,
                    "observed": [lo, hi], "proven_bounds": [bounds.lo, bounds.hi],
                    "faults": witness.keys().collect::<Vec<_>>(),
                }));
            }
            diags.sort_by_key(|d| (d.line, d.col));
            if cli.json {
                cli::print_json(&json!({"file": fname, "formulas": reports, "diagnostics": diags}));
            } else {
                for r in &reports {
                    println!(
                        "{:<16} observed [{:.4}, {:.4}] over {} points ({:.1} ns/eval)",
                        r["formula"].as_str().unwrap_or(""),
                        r["observed"][0].as_f64().unwrap_or(f64::NAN),
                        r["observed"][1].as_f64().unwrap_or(f64::NAN),
                        r["evaluations"],
                        r["ns_per_eval"].as_f64().unwrap_or(0.0)
                    );
                }
                cli::print_diags(&diags, false);
                let errs = diags
                    .iter()
                    .filter(|d| d.severity == Severity::Error)
                    .count();
                println!("{} formula(s), {errs} error(s)", sheet.formulas.len());
            }
            Ok(cli::diag_exit(&diags, false))
        }
        Cmd::Sweep {
            file,
            formula,
            vars,
            out,
        } => {
            let (_, sheet, mut g) = load(&file, 10_000)?;
            for spec in &vars {
                let (n, lo, hi, step) = parse_range(spec).map_err(anyhow::Error::msg)?;
                let pts = grid(lo, hi, step, 10_000);
                match g.names.iter().position(|x| *x == n) {
                    Some(i) => g.points[i] = pts,
                    None => {
                        g.names.push(n);
                        g.points.push(pts);
                    }
                }
            }
            let text = sheet
                .formulas
                .get(&formula)
                .ok_or_else(|| anyhow::anyhow!("no formula named '{formula}'"))?;
            let f =
                Formula::parse(text.get_ref()).map_err(|e| anyhow::anyhow!("{formula}: {e}"))?;
            let mut csv = f.vars.join(",");
            csv.push_str(&format!(",{formula}\n"));
            let mut faults = 0u64;
            let mut stack = Vec::new();
            let mut rows = 0u64;
            for_each_point(&f, &g, |vals| {
                for v in vals {
                    csv.push_str(&format!("{v},"));
                }
                match f.eval_with(vals, &mut stack) {
                    Ok(v) => csv.push_str(&format!("{v}\n")),
                    Err(e) => {
                        faults += 1;
                        csv.push_str(&format!("ERROR: {e}\n"));
                    }
                }
                rows += 1;
                rows < 1_000_000
            })?;
            match &out {
                Some(p) => cli::write(p, csv.as_bytes())?,
                None if !cli.json => print!("{csv}"),
                None => {}
            }
            if cli.json {
                cli::print_json(
                    &json!({"formula": formula, "rows": rows, "faults": faults, "out": out}),
                );
            } else if out.is_some() {
                println!("{rows} rows, {faults} fault(s)");
            }
            Ok(if faults > 0 { EXIT_CHECK } else { EXIT_OK })
        }
    }
}
