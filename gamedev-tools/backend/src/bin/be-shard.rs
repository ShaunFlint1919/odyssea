//! be-shard: player sharding planner (consistent hashing vs jump vs rendezvous
//! vs modulo vs range) with balance, movement and hotspot checks.

use clap::{Parser, Subcommand};
use gdt_backend::cli::{emit, run, verdict};
use gdt_backend::common::load_toml;
use gdt_backend::shard::{self, Placement, ShardSpec, Strategy, StrategyReport, ALL};
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "be-shard",
    version,
    about = "Compare player sharding strategies on balance, data movement when resizing, and hotspots under skewed traffic"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Plan {
    keys: Option<u64>,
    skew: Option<f64>,
    vnodes: Option<u32>,
    hot_factor: Option<f64>,
    max_imbalance: Option<f64>,
    max_move_factor: Option<f64>,
    strategies: Option<Vec<Strategy>>,
    shards: Vec<ShardSpec>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Analyse strategies (exit 1 if any analysed strategy breaks a gate)
    Analyze {
        /// TOML plan with [[shards]] (name, capacity) and optional knobs
        #[arg(long)]
        config: Option<PathBuf>,
        /// Number of uniform shards when no config is given
        #[arg(long, default_value_t = 16)]
        shards: usize,
        #[arg(long)]
        keys: Option<u64>,
        /// Zipf exponent of player activity
        #[arg(long)]
        skew: Option<f64>,
        #[arg(long)]
        vnodes: Option<u32>,
        /// Comma list: ring,jump,rendezvous,modulo,range (default ring,jump,rendezvous)
        #[arg(long, value_delimiter = ',')]
        strategy: Vec<Strategy>,
        /// Gate: max key imbalance (max/mean of keys per capacity)
        #[arg(long)]
        max_imbalance: Option<f64>,
        /// Gate: moved fraction must stay below factor × ideal on add/remove
        #[arg(long)]
        max_move_factor: Option<f64>,
        /// A shard is hot if its traffic per capacity exceeds factor × mean
        #[arg(long)]
        hot_factor: Option<f64>,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long)]
        json: bool,
    },
    /// Lookup throughput per strategy
    Bench {
        #[arg(long, default_value_t = 64)]
        shards: usize,
        #[arg(long, default_value_t = 160)]
        vnodes: u32,
        #[arg(long, default_value_t = 5_000_000)]
        lookups: u64,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    run(|| match cli.cmd {
        Cmd::Analyze {
            config,
            shards,
            keys,
            skew,
            vnodes,
            strategy,
            max_imbalance,
            max_move_factor,
            hot_factor,
            seed,
            json,
        } => {
            let plan: Plan = match &config {
                Some(p) => load_toml(p)?,
                None => Plan::default(),
            };
            let specs = if plan.shards.is_empty() {
                shard::uniform_shards(shards)
            } else {
                plan.shards.clone()
            };
            anyhow::ensure!(
                specs.iter().all(|s| s.capacity > 0.0),
                "shard capacities must be > 0"
            );
            let keys = keys.or(plan.keys).unwrap_or(200_000);
            anyhow::ensure!(
                (1000..=50_000_000).contains(&keys),
                "--keys must be in 1000..=50M"
            );
            let skew = skew.or(plan.skew).unwrap_or(1.0);
            let vnodes = vnodes.or(plan.vnodes).unwrap_or(160).max(1);
            let hot = hot_factor.or(plan.hot_factor).unwrap_or(1.5);
            let max_imb = max_imbalance.or(plan.max_imbalance).unwrap_or(1.25);
            let max_mv = max_move_factor.or(plan.max_move_factor).unwrap_or(2.0);
            let strategies = if !strategy.is_empty() {
                strategy
            } else {
                plan.strategies.clone().unwrap_or(vec![
                    Strategy::Ring,
                    Strategy::Jump,
                    Strategy::Rendezvous,
                ])
            };
            let weights = shard::population(keys, skew, seed);
            let mut rows: Vec<(StrategyReport, Vec<String>)> = vec![];
            for s in strategies {
                let r = shard::analyze(s, &specs, vnodes, &weights, hot)?;
                let mut fails = vec![];
                if r.key_imbalance > max_imb {
                    fails.push(format!("key imbalance {:.3} > {max_imb}", r.key_imbalance));
                }
                if !r.hot_shards.is_empty() {
                    fails.push(format!("hot shards {}", r.hot_shards.join(",")));
                }
                if r.add_moved > max_mv * r.add_ideal {
                    fails.push(format!(
                        "adding a shard moves {:.1}% of keys (ideal {:.1}%)",
                        r.add_moved * 100.0,
                        r.add_ideal * 100.0
                    ));
                }
                if r.remove_moved > max_mv * r.remove_ideal + 1e-9 {
                    fails.push(format!(
                        "removing a shard moves {:.1}% of keys (ideal {:.1}%)",
                        r.remove_moved * 100.0,
                        r.remove_ideal * 100.0
                    ));
                }
                rows.push((r, fails));
            }
            let ok = rows.iter().all(|(_, f)| f.is_empty());
            let out: Vec<_> = rows
                .iter()
                .map(|(r, f)| json!({"report": r, "failures": f}))
                .collect();
            emit(
                json,
                &json!({"ok": ok, "keys": keys, "shards": specs.len(), "results": out}),
                || {
                    let mut s = format!("be-shard analyze: {keys} players, {} shards, zipf {skew}, {vnodes} vnodes\n", specs.len());
                    s += "  strategy     key-imb traffic-imb hot-keys  add-moved(ideal)   remove-moved(ideal)\n";
                    for (r, f) in &rows {
                        s += &format!(
                        "  {:<12} {:>7.3} {:>11.3} {:>8}  {:>6.2}% ({:>5.2}%)  {:>7.2}% ({:>5.2}%)  {}\n",
                        format!("{:?}", r.strategy).to_lowercase(),
                        r.key_imbalance,
                        r.traffic_imbalance,
                        r.hot_keys,
                        r.add_moved * 100.0,
                        r.add_ideal * 100.0,
                        r.remove_moved * 100.0,
                        r.remove_ideal * 100.0,
                        if f.is_empty() { "ok".to_string() } else { f.join("; ") }
                    );
                        for n in &r.notes {
                            s += &format!("      note: {n}\n");
                        }
                    }
                    s += &format!("{}\n", verdict(ok));
                    s
                },
            )?;
            Ok(ok)
        }
        Cmd::Bench {
            shards,
            vnodes,
            lookups,
            json,
        } => {
            let specs = shard::uniform_shards(shards.max(2));
            let mut rows = vec![];
            for s in ALL {
                let t = Instant::now();
                let p = Placement::build(s, &specs, vnodes, lookups);
                let build = t.elapsed().as_secs_f64();
                let t = Instant::now();
                let sum = shard::lookup_checksum(&p, lookups);
                let secs = t.elapsed().as_secs_f64();
                rows.push(json!({"strategy": s, "build_ms": build * 1e3, "ns_per_lookup": secs * 1e9 / lookups as f64, "checksum": format!("{sum:016x}")}));
            }
            emit(
                json,
                &json!({"shards": shards, "vnodes": vnodes, "lookups": lookups, "results": rows}),
                || {
                    let mut s = format!(
                        "be-shard bench: {shards} shards, {vnodes} vnodes, {lookups} lookups\n"
                    );
                    for r in &rows {
                        s += &format!(
                            "  {:<11} build {:>7.3} ms  {:>7.2} ns/lookup  checksum {}\n",
                            r["strategy"].as_str().unwrap_or(""),
                            r["build_ms"].as_f64().unwrap_or(0.0),
                            r["ns_per_lookup"].as_f64().unwrap_or(0.0),
                            r["checksum"].as_str().unwrap_or("")
                        );
                    }
                    s
                },
            )?;
            Ok(true)
        }
    })
}
