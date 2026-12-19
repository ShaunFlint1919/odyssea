//! scr-bench: benchmark suite for the scr VM and the formula evaluator,
//! reporting ns/op (per VM instruction) and instructions/s, with a gate.

use anyhow::{bail, Result};
use clap::Parser;
use gdt_scripting::cli::{self, EXIT_CHECK, EXIT_OK};
use gdt_scripting::formula::Formula;
use gdt_scripting::lang::{self, host::DemoHost, Limits, Value, Vm};
use serde::Serialize;
use serde_json::json;
use std::hint::black_box;
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "scr-bench",
    about = "Benchmark the scr VM (fib, loops, lists, host calls, strings) and formulas"
)]
struct Cli {
    /// Workload multiplier (use < 1 for quick smoke runs).
    #[arg(long, default_value_t = 1.0)]
    scale: f64,
    /// Repetitions per benchmark; the fastest run is reported.
    #[arg(long, default_value_t = 3)]
    runs: u32,
    /// Fail (exit 1) if any VM benchmark exceeds this many ns per instruction.
    #[arg(long)]
    max_ns_per_op: Option<f64>,
    /// Only run benchmarks whose name contains this text.
    #[arg(long)]
    filter: Option<String>,
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct Row {
    name: String,
    ops: u64,
    ns_total: u64,
    ns_per_op: f64,
    mops_per_s: f64,
    result: String,
}

const BENCHES: &[(&str, &str, &str, f64)] = &[
    (
        "fib",
        "fn fib(n) { if n < 2 { return n; } return fib(n - 1) + fib(n - 2); }",
        "fib",
        25.0,
    ),
    (
        "loop_arith",
        "fn run(n) { let s = 0; let i = 0; while i < n { s = s + i * 2 % 7; i = i + 1; } return s; }",
        "run",
        3_000_000.0,
    ),
    (
        "for_range",
        "fn run(n) { let s = 0; for i in 0..n { if i % 3 == 0 { s += i; } } return s; }",
        "run",
        3_000_000.0,
    ),
    (
        "list_ops",
        "fn run(n) { let l = []; for i in 0..n { push(l, i); } let s = 0; for i in 0..len(l) { s += l[i]; l[i] = s; } while len(l) > 0 { pop(l); } return s; }",
        "run",
        300_000.0,
    ),
    (
        "host_calls",
        "fn run(n) { let s = 0; for i in 0..n { s += host.rand(100); host.noop(); } return s; }",
        "run",
        500_000.0,
    ),
    (
        "strings",
        "fn run(n) { let c = 0; for i in 0..n { let s = \"hp:\" + i; c += len(s); } return c; }",
        "run",
        200_000.0,
    ),
];

fn fib_native(n: u64) -> u64 {
    if n < 2 {
        n
    } else {
        fib_native(n - 1) + fib_native(n - 2)
    }
}

fn main() {
    cli::run_main(real_main)
}

fn real_main() -> Result<i32> {
    let cli = Cli::parse();
    if cli.scale <= 0.0 {
        bail!("--scale must be positive");
    }
    let limits = Limits {
        max_instructions: u64::MAX,
        max_memory: 1 << 30,
        ..Limits::default()
    };
    let mut rows = Vec::new();
    let wanted = |n: &str| cli.filter.as_ref().is_none_or(|f| n.contains(f.as_str()));
    for &(name, src, entry, base_n) in BENCHES {
        if !wanted(name) {
            continue;
        }
        let n = if name == "fib" {
            // fib cost grows exponentially: scale the argument logarithmically
            (base_n + cli.scale.log(1.618)).round().clamp(5.0, 32.0)
        } else {
            (base_n * cli.scale).round().max(10.0)
        };
        let (_, m) = lang::build(name, src).map_err(|d| anyhow::anyhow!("{}", d[0]))?;
        let mut best: Option<(u64, u64, Value)> = None;
        for _ in 0..cli.runs.max(1) {
            let mut vm = Vm::new(&m, limits);
            let mut host = DemoHost::new(42);
            let t = Instant::now();
            let v = vm
                .call_function(&m, entry, &[Value::Num(n)], &mut host)
                .map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
            let ns = t.elapsed().as_nanos() as u64;
            if best.as_ref().is_none_or(|b| ns < b.0) {
                best = Some((ns, vm.instructions, v));
            }
        }
        let (ns, ops, v) = best.unwrap();
        rows.push(Row {
            name: format!("{name}({n})"),
            ops,
            ns_total: ns,
            ns_per_op: ns as f64 / ops.max(1) as f64,
            mops_per_s: ops as f64 / (ns.max(1) as f64 / 1e9) / 1e6,
            result: v.to_string(),
        });
    }
    // Formula evaluator: parse once, evaluate many.
    if wanted("formula") {
        let f = Formula::parse(
            "clamp(base * (1 + level * 0.1) - armor / (armor + 100) * 50, 1, 9999)",
        )?;
        let iters = (2_000_000.0 * cli.scale).max(10.0) as u64;
        let mut best = u64::MAX;
        let mut acc = 0.0;
        let mut stack = Vec::with_capacity(16);
        for _ in 0..cli.runs.max(1) {
            let t = Instant::now();
            let mut vals = [10.0, 1.0, 50.0];
            acc = 0.0;
            for i in 0..iters {
                vals[1] = (i % 60) as f64;
                acc += f.eval_with(black_box(&vals), &mut stack).unwrap_or(0.0);
            }
            best = best.min(t.elapsed().as_nanos() as u64);
        }
        rows.push(Row {
            name: format!("formula_eval({iters})"),
            ops: iters,
            ns_total: best,
            ns_per_op: best as f64 / iters as f64,
            mops_per_s: iters as f64 / (best.max(1) as f64 / 1e9) / 1e6,
            result: format!("{acc:.0}"),
        });
    }
    // Native reference to put the VM numbers in context.
    let native = if wanted("fib") {
        let t = Instant::now();
        let r = fib_native(black_box(25));
        Some((t.elapsed().as_nanos() as u64, r))
    } else {
        None
    };
    let mut failed = Vec::new();
    if let Some(limit) = cli.max_ns_per_op {
        for r in &rows {
            if !r.name.starts_with("formula") && r.ns_per_op > limit {
                failed.push(format!(
                    "{} at {:.2} ns/op exceeds {limit}",
                    r.name, r.ns_per_op
                ));
            }
        }
    }
    let total_ops: u64 = rows
        .iter()
        .filter(|r| !r.name.starts_with("formula"))
        .map(|r| r.ops)
        .sum();
    let total_ns: u64 = rows
        .iter()
        .filter(|r| !r.name.starts_with("formula"))
        .map(|r| r.ns_total)
        .sum();
    if cli.json {
        cli::print_json(&json!({
            "benchmarks": rows,
            "vm_total_instructions": total_ops,
            "vm_mips": total_ops as f64 / (total_ns.max(1) as f64 / 1e9) / 1e6,
            "native_fib25_ns": native.map(|n| n.0),
            "gate_failures": failed,
        }));
    } else {
        println!(
            "{:<26} {:>12} {:>12} {:>9} {:>9}  result",
            "benchmark", "ops", "time(ms)", "ns/op", "Mops/s"
        );
        for r in &rows {
            println!(
                "{:<26} {:>12} {:>12.3} {:>9.2} {:>9.1}  {}",
                r.name,
                r.ops,
                r.ns_total as f64 / 1e6,
                r.ns_per_op,
                r.mops_per_s,
                r.result
            );
        }
        if total_ns > 0 {
            println!(
                "VM aggregate: {:.1} M instructions/s",
                total_ops as f64 / (total_ns as f64 / 1e9) / 1e6
            );
        }
        if let Some((ns, r)) = native {
            println!(
                "native fib(25) = {r} in {:.3} ms (reference)",
                ns as f64 / 1e6
            );
        }
        for f in &failed {
            eprintln!("gate failed: {f}");
        }
    }
    Ok(if failed.is_empty() {
        EXIT_OK
    } else {
        EXIT_CHECK
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(name: &str, n: f64) -> Value {
        let &(_, src, entry, _) = BENCHES.iter().find(|b| b.0 == name).unwrap();
        let (_, m) = lang::build(name, src).unwrap();
        let mut vm = Vm::new(&m, Limits::default());
        vm.call_function(&m, entry, &[Value::Num(n)], &mut DemoHost::new(1))
            .unwrap()
    }

    #[test]
    fn benchmarks_compute_correct_results() {
        assert_eq!(run("fib", 15.0), Value::Num(fib_native(15) as f64));
        // sum of multiples of 3 below 30
        assert_eq!(run("for_range", 30.0), Value::Num(135.0));
        assert_eq!(run("strings", 10.0), Value::Num(40.0));
    }

    #[test]
    fn every_benchmark_compiles_and_runs() {
        for &(name, ..) in BENCHES {
            assert!(!matches!(run(name, 12.0), Value::Nil), "{name}");
        }
    }
}
