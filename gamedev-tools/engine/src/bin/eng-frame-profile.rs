//! eng-frame-profile: Chrome-trace frame profile analyzer.

use clap::Parser;
use gdt_engine::common::{exit_with, measure, read_to_string, write_file, BenchOpts, Report};
use gdt_engine::profile::{Analyzer, Trace};

#[derive(Parser, Debug)]
#[command(
    name = "eng-frame-profile",
    about = "Analyze a Chrome-trace JSON of nested per-frame scopes: self/inclusive time per scope, hot paths, frames over budget, folded stacks"
)]
struct Cli {
    /// Chrome trace JSON ({"traceEvents":[...]} or a bare array). Omit to generate one.
    #[arg(long)]
    trace: Option<String>,
    /// Frames in the generated synthetic trace (when --trace is absent).
    #[arg(long, default_value_t = 2000)]
    n: usize,
    /// Write the generated synthetic trace to this path.
    #[arg(long)]
    write_trace: Option<String>,
    /// Name of the top-level per-frame scope.
    #[arg(long, default_value = "Frame")]
    frame_name: String,
    /// Frame budget in milliseconds.
    #[arg(long, default_value_t = 16.667)]
    budget_ms: f64,
    /// Number of hot paths / scopes to list.
    #[arg(long, default_value_t = 8)]
    top: usize,
    /// Write flamegraph folded stacks (self µs) to this path.
    #[arg(long)]
    folded: Option<String>,
    /// Fail (exit 1) if more than this many frames exceed the budget.
    #[arg(long)]
    max_over_budget: Option<usize>,
    #[command(flatten)]
    bench: BenchOpts,
}

fn run() -> anyhow::Result<i32> {
    let cli = Cli::parse();
    let o = &cli.bench;
    let trace = match &cli.trace {
        Some(p) => Trace::parse_json(&read_to_string(p)?)?,
        None => {
            let evs = Trace::synthetic(cli.n.max(1), o.seed);
            if let Some(p) = &cli.write_trace {
                let doc = serde_json::json!({ "traceEvents": evs });
                write_file(p, serde_json::to_string(&doc)?.as_bytes())?;
            }
            Trace::from_events(&evs)?
        }
    };
    let frame_id = trace
        .names
        .iter()
        .position(|n| *n == cli.frame_name)
        .map(|i| i as u32);
    let mut rep = Report::new(
        "eng-frame-profile",
        serde_json::json!({"trace": cli.trace, "spans": trace.spans.len(),
            "budget_ms": cli.budget_ms, "frame_name": cli.frame_name, "bench": o}),
    );
    let mut a = Analyzer::default();
    let spans = trace.spans.len().max(1) as u64;
    let r = measure(o, spans, || {
        a.analyze(&trace, frame_id);
        a.path_self.len() as u64
    });
    rep.bench("analyze/ns per span", spans, r);

    // Self times must partition the root scopes' inclusive time.
    let root_incl = a.root_us;
    let total_self: f64 = a.path_self.iter().sum();
    let tol = 1e-6 * root_incl.max(1.0);
    rep.check(
        "self-times-partition-roots",
        (total_self - root_incl).abs() <= tol,
        format!("sum(self)={total_self:.3}us roots={root_incl:.3}us"),
    );

    let mut scopes: Vec<(usize, _)> = a.by_name.iter().copied().enumerate().collect();
    scopes.sort_by(|x, y| y.1.self_us.total_cmp(&x.1.self_us));
    let top_scopes: Vec<_> = scopes
        .iter()
        .take(cli.top)
        .map(|(i, s)| {
            serde_json::json!({"scope": trace.names[*i], "calls": s.calls,
            "self_ms": round3(s.self_us / 1000.0), "inclusive_ms": round3(s.inclusive_us / 1000.0),
            "max_inclusive_ms": round3(s.max_inclusive_us / 1000.0)})
        })
        .collect();
    rep.info("top_scopes_by_self", top_scopes);
    let mut paths: Vec<u32> = (0..a.path_self.len() as u32).collect();
    paths.sort_by(|&x, &y| a.path_self[y as usize].total_cmp(&a.path_self[x as usize]));
    let hot: Vec<_> = paths
        .iter()
        .take(cli.top)
        .map(|&p| {
            serde_json::json!({"path": a.path_string(&trace, p),
            "self_ms": round3(a.path_self[p as usize] / 1000.0)})
        })
        .collect();
    rep.info("hot_paths", hot);

    let budget_us = cli.budget_ms * 1000.0;
    let over: Vec<_> = a
        .frames
        .iter()
        .enumerate()
        .filter(|(_, f)| f.1 > budget_us)
        .collect();
    let mut durs: Vec<f64> = a.frames.iter().map(|f| f.1 / 1000.0).collect();
    durs.sort_by(f64::total_cmp);
    rep.info("frames", a.frames.len());
    if !durs.is_empty() {
        rep.info(
            "frame_ms_median",
            round3(gdt_engine::common::percentile(&durs, 50.0)),
        );
        rep.info(
            "frame_ms_p95",
            round3(gdt_engine::common::percentile(&durs, 95.0)),
        );
        rep.info("frame_ms_max", round3(durs[durs.len() - 1]));
    }
    rep.info("frames_over_budget", over.len());
    let worst: Vec<_> = {
        let mut w = over.clone();
        w.sort_by(|x, y| y.1 .1.total_cmp(&x.1 .1));
        w.iter()
            .take(cli.top)
            .map(|(i, f)| serde_json::json!({"frame": i, "start_ms": round3(f.0 / 1000.0), "ms": round3(f.1 / 1000.0)}))
            .collect()
    };
    rep.info("worst_frames_over_budget", worst);
    if frame_id.is_none() {
        rep.info(
            "warning",
            format!("no '{}' scope found; frame stats empty", cli.frame_name),
        );
    }
    if let Some(max) = cli.max_over_budget {
        rep.check(
            "frames-over-budget",
            over.len() <= max,
            format!(
                "{} frames over {} ms (allowed {max})",
                over.len(),
                cli.budget_ms
            ),
        );
    }
    if let Some(p) = &cli.folded {
        write_file(p, a.folded(&trace).as_bytes())?;
        rep.info("folded_written", p);
    }
    Ok(rep.finish(o.max_ns_per_op, o.json))
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn main() {
    exit_with(run())
}
