//! eng-jobs: work-stealing job-graph scheduler and DAG analyzer.

use clap::Parser;
use gdt_engine::common::{exit_with, measure, read_to_string, BenchOpts, Report};
use gdt_engine::jobs::{run_serial, Executor, Graph, UNIT_ITERS};

#[derive(Parser, Debug)]
#[command(
    name = "eng-jobs",
    about = "Run a task DAG (TOML) on a work-stealing thread pool: cycle detection, critical path, predicted vs measured speedup"
)]
struct Cli {
    /// TOML task graph ([[task]] name/cost/deps). Omit to use --n random tasks.
    #[arg(long)]
    graph: Option<String>,
    /// Number of tasks in the generated random DAG (when --graph is absent).
    #[arg(long, default_value_t = 2000)]
    n: usize,
    /// Max cost per generated task, in work units.
    #[arg(long, default_value_t = 32)]
    max_cost: u32,
    /// Worker threads (default: available parallelism).
    #[arg(long)]
    threads: Option<usize>,
    /// Fail (exit 1) if measured speedup over serial is below this.
    #[arg(long)]
    min_speedup: Option<f64>,
    #[command(flatten)]
    bench: BenchOpts,
}

fn run() -> anyhow::Result<i32> {
    let cli = Cli::parse();
    let o = &cli.bench;
    let g = match &cli.graph {
        Some(p) => Graph::parse_toml(&read_to_string(p)?)?,
        None => {
            anyhow::ensure!(cli.n > 0, "--n must be > 0");
            Graph::random(cli.n, cli.max_cost, o.seed)
        }
    };
    let threads = cli
        .threads
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map_or(4, |n| n.get())
                .min(8)
        })
        .max(1);
    let mut rep = Report::new(
        "eng-jobs",
        serde_json::json!({"graph": cli.graph, "tasks": g.len(), "threads": threads,
            "unit_iters": UNIT_ITERS, "bench": o}),
    );
    let order = match g.topo_order() {
        Ok(o) => o,
        Err(cycle) => {
            rep.check("acyclic", false, format!("cycle: {}", cycle.join(" -> ")));
            rep.info("cycle", &cycle);
            return Ok(rep.finish(None, o.json));
        }
    };
    rep.check(
        "acyclic",
        true,
        format!("{} tasks, {} edges", g.len(), g.preds.len()),
    );
    let (cp, path, bl) = g.critical_path(&order);
    let total: u64 = g.cost.iter().map(|&c| c as u64).sum();
    let predicted = g.list_schedule(threads, &bl);
    rep.info("total_work_units", total);
    rep.info("critical_path_units", cp);
    if path.len() <= 32 {
        rep.info("critical_path", &path);
    } else {
        rep.info("critical_path_len_tasks", path.len());
    }
    let bound = if cp == 0 {
        1.0
    } else {
        total as f64 / cp as f64
    };
    rep.info("max_parallelism(work/cp)", round2(bound));
    rep.info(
        "predicted_speedup(list-schedule)",
        round2(total as f64 / predicted.max(1) as f64),
    );

    let n = g.len().max(1) as u64;
    let mut serial_sum = 0;
    let r = measure(o, n, || {
        serial_sum = run_serial(&g, &order);
        serial_sum
    });
    rep.bench("serial/ns per task", n, r);
    let ex = Executor::new(&g, threads);
    let mut par_sum = 0;
    let r = ex.with_pool(&g, |run| {
        measure(o, n, || {
            par_sum = run();
            par_sum
        })
    });
    rep.bench(&format!("work-stealing x{threads}/ns per task"), n, r);
    let verdict = ex.verify(&g);
    rep.check(
        "dependency-order+exactly-once",
        verdict.is_ok(),
        verdict
            .err()
            .unwrap_or_else(|| "all tasks ran once after their deps".into()),
    );
    rep.check(
        "same-result-as-serial",
        par_sum == serial_sum,
        format!("{par_sum:x} vs {serial_sum:x}"),
    );
    rep.info(
        "steals_last_run",
        ex.steals.load(std::sync::atomic::Ordering::Relaxed),
    );

    // Scheduling overhead: same graph shape, zero-cost tasks.
    let mut g0 = g.clone();
    g0.cost.iter_mut().for_each(|c| *c = 0);
    let ex0 = Executor::new(&g0, threads);
    let r = ex0.with_pool(&g0, |run| measure(o, n, run));
    rep.bench(&format!("overhead x{threads}/empty task"), n, r);

    let s = rep.median_of("serial/ns per task").unwrap_or(0.0);
    let p = rep
        .median_of(&format!("work-stealing x{threads}/ns per task"))
        .unwrap_or(1.0);
    let speedup = s / p.max(1e-9);
    rep.info("measured_speedup", round2(speedup));
    if let Some(min) = cli.min_speedup {
        rep.check(
            "min-speedup",
            speedup >= min,
            format!("{speedup:.2}x vs required {min}x"),
        );
    }
    Ok(rep.finish(o.max_ns_per_op, o.json))
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn main() {
    exit_with(run())
}
