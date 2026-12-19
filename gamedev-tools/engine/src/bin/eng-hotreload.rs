//! eng-hotreload: file-watch-free hot-reload planner.

use clap::Parser;
use gdt_engine::common::{exit_with, measure, read_to_string, write_file, BenchOpts, Report, Rng};
use gdt_engine::hash::{fnv1a64, xxh64};
use gdt_engine::hotreload::{parse_asset_graph, scan, synthetic_graph, Change, Manifest, Planner};

#[derive(Parser, Debug)]
#[command(
    name = "eng-hotreload",
    about = "Plan a minimal hot-reload: content-hash a directory against a manifest, expand changes through the dependency graph (TOML), order deps-first"
)]
struct Cli {
    /// Asset root directory (paths in the graph are relative to it).
    #[arg(long)]
    root: Option<String>,
    /// Asset dependency graph TOML ([[asset]] path/deps).
    #[arg(long)]
    graph: Option<String>,
    /// Previous manifest JSON ({"version":1,"hashes":{path:hex}}); absent = everything is new.
    #[arg(long)]
    manifest: Option<String>,
    /// Write the current manifest here (to commit as the new baseline).
    #[arg(long)]
    write_manifest: Option<String>,
    /// Fail (exit 1) if anything needs reloading (CI "assets are baked" check).
    #[arg(long)]
    fail_on_change: bool,
    /// Assets in the synthetic planning benchmark.
    #[arg(long, default_value_t = 100_000)]
    n: usize,
    /// Fraction of synthetic assets marked changed per plan.
    #[arg(long, default_value_t = 0.001)]
    change_rate: f64,
    #[command(flatten)]
    bench: BenchOpts,
}

fn run() -> anyhow::Result<i32> {
    let cli = Cli::parse();
    let o = &cli.bench;
    let mut rep = Report::new(
        "eng-hotreload",
        serde_json::json!({"root": cli.root, "graph": cli.graph, "manifest": cli.manifest,
            "n": cli.n, "change_rate": cli.change_rate, "bench": o}),
    );

    if let Some(gpath) = &cli.graph {
        let g = parse_asset_graph(&read_to_string(gpath)?)?;
        let root = cli.root.clone().unwrap_or_else(|| ".".into());
        if let Err(cycle) = g.topo_order() {
            rep.check(
                "acyclic",
                false,
                format!("dependency cycle: {}", cycle.join(" -> ")),
            );
            return Ok(rep.finish(None, o.json));
        }
        rep.check("acyclic", true, format!("{} assets", g.len()));
        let old = match &cli.manifest {
            Some(m) => Manifest::load(m)?,
            None => Manifest::default(),
        };
        let (cur, changes) = scan(&g, &root, &old);
        let changed: Vec<u32> = changes.iter().map(|c| c.0).collect();
        let mut p = Planner::new(g.len());
        p.plan(&g, &changed);
        let ch: Vec<_> = changes
            .iter()
            .map(|(i, c)| serde_json::json!({"asset": g.names[*i as usize], "change": c}))
            .collect();
        rep.info("changed", ch);
        let order: Vec<&str> = p
            .order
            .iter()
            .map(|&i| g.names[i as usize].as_str())
            .collect();
        rep.info("reload_order", &order);
        rep.info("reload_count", order.len());
        rep.info("total_assets", g.len());
        let deleted: Vec<&str> = changes
            .iter()
            .filter(|c| c.1 == Change::Deleted)
            .map(|c| g.names[c.0 as usize].as_str())
            .collect();
        rep.check(
            "all-assets-present",
            deleted.is_empty(),
            if deleted.is_empty() {
                "ok".to_string()
            } else {
                format!("missing: {}", deleted.join(", "))
            },
        );
        if cli.fail_on_change {
            rep.check(
                "no-changes",
                order.is_empty(),
                format!("{} assets need reload", order.len()),
            );
        }
        if let Some(w) = &cli.write_manifest {
            write_file(w, serde_json::to_string_pretty(&cur)?.as_bytes())?;
            rep.info("manifest_written", w);
        }
    }

    // --- synthetic planning benchmark (allocation-free planner)
    if cli.n > 0 {
        let g = synthetic_graph(cli.n, o.seed);
        let mut r = Rng::new(o.seed ^ 0xF11E);
        let k = ((cli.n as f64 * cli.change_rate).ceil() as usize).clamp(1, cli.n);
        let changed: Vec<u32> = (0..k).map(|_| r.below(cli.n as u32)).collect();
        let mut p = Planner::new(g.len());
        let mut ok = true;
        let s = measure(o, cli.n as u64, || {
            ok &= p.plan(&g, &changed);
            p.order.len() as u64
        });
        rep.bench("plan/ns per graph node", cli.n as u64, s);
        rep.check(
            "synthetic-plan-acyclic",
            ok,
            format!("{} changed -> {} reloads", k, p.reload_set_len()),
        );
        rep.info(
            "synthetic_reload_fraction",
            (p.reload_set_len() as f64 / cli.n as f64 * 1e4).round() / 1e4,
        );
        let s = measure(o, k as u64, || {
            ok &= p.plan(&g, &changed);
            p.order.len() as u64
        });
        rep.bench("plan/ns per changed asset", k as u64, s);

        let data: Vec<u8> = (0..1usize << 20).map(|_| r.next_u64() as u8).collect();
        let bytes = data.len() as u64;
        rep.bench(
            "hash/xxh64 ns per byte",
            bytes,
            measure(o, bytes, || xxh64(&data, 0)),
        );
        rep.bench(
            "hash/fnv1a64 ns per byte",
            bytes,
            measure(o, bytes, || fnv1a64(&data)),
        );
    }
    Ok(rep.finish(o.max_ns_per_op, o.json))
}

fn main() {
    exit_with(run())
}
