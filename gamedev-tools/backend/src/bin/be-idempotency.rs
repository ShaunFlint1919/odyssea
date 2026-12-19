//! be-idempotency: exactly-once purchase-grant pipeline simulator.

use clap::{Parser, Subcommand};
use gdt_backend::cli::{emit, run, verdict};
use gdt_backend::common::load_toml;
use gdt_backend::idempotency::{self, Outcome, Params, Strategy, ALL};
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "be-idempotency",
    version,
    about = "Simulate purchase grants over an unreliable queue with crashes; verify no lost or duplicated grants per strategy"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Args, Clone, Deserialize)]
struct Knobs {
    /// TOML scenario overriding the knobs below (keys: purchases, consumers, dup_rate, ...)
    #[arg(long)]
    #[serde(skip)]
    config: Option<PathBuf>,
    #[arg(long, default_value_t = 20000)]
    purchases: usize,
    #[arg(long, default_value_t = 4)]
    consumers: usize,
    #[arg(long, default_value_t = 0.03)]
    dup_rate: f64,
    #[arg(long, default_value_t = 0.005)]
    producer_crash: f64,
    #[arg(long, default_value_t = 0.005)]
    consumer_crash: f64,
    #[arg(long, default_value_t = 25.0)]
    mean_delay_ms: f64,
    #[arg(long, default_value_t = 250)]
    visibility_timeout_ms: u64,
    #[arg(long, default_value_t = 3)]
    step_ms: u64,
    #[arg(long, default_value_t = 1)]
    seed: u64,
}

#[derive(Deserialize)]
struct Scenario {
    strategy: Option<Strategy>,
    #[serde(flatten)]
    knobs: toml::Table,
}

#[derive(Subcommand)]
enum Cmd {
    /// Simulate one strategy (exit 1 on any lost or duplicated grant)
    Sim {
        #[arg(long, value_enum, default_value = "outbox")]
        strategy: Strategy,
        #[command(flatten)]
        knobs: Knobs,
        #[arg(long)]
        json: bool,
    },
    /// Run every strategy on the same scenario (exit 1 if the outbox pipeline is not exactly-once)
    Compare {
        #[command(flatten)]
        knobs: Knobs,
        #[arg(long)]
        json: bool,
    },
}

fn resolve(
    k: &Knobs,
    strategy: Option<Strategy>,
) -> anyhow::Result<(Params, u64, Option<Strategy>)> {
    let mut p = Params {
        purchases: k.purchases,
        consumers: k.consumers,
        dup_rate: k.dup_rate,
        producer_crash: k.producer_crash,
        consumer_crash: k.consumer_crash,
        mean_delay_ms: k.mean_delay_ms,
        visibility_timeout_ms: k.visibility_timeout_ms,
        step_ms: k.step_ms,
    };
    let mut seed = k.seed;
    let mut strat = strategy;
    if let Some(path) = &k.config {
        let sc: Scenario = load_toml(path)?;
        let get_f = |n: &str| {
            sc.knobs
                .get(n)
                .and_then(|v| v.as_float().or(v.as_integer().map(|i| i as f64)))
        };
        let get_u = |n: &str| {
            sc.knobs
                .get(n)
                .and_then(|v| v.as_integer())
                .map(|i| i.max(0) as u64)
        };
        p.purchases = get_u("purchases").map_or(p.purchases, |v| v as usize);
        p.consumers = get_u("consumers").map_or(p.consumers, |v| v as usize);
        p.dup_rate = get_f("dup_rate").unwrap_or(p.dup_rate);
        p.producer_crash = get_f("producer_crash").unwrap_or(p.producer_crash);
        p.consumer_crash = get_f("consumer_crash").unwrap_or(p.consumer_crash);
        p.mean_delay_ms = get_f("mean_delay_ms").unwrap_or(p.mean_delay_ms);
        p.visibility_timeout_ms = get_u("visibility_timeout_ms").unwrap_or(p.visibility_timeout_ms);
        p.step_ms = get_u("step_ms").unwrap_or(p.step_ms);
        seed = get_u("seed").unwrap_or(seed);
        strat = sc.strategy.or(strat);
    }
    for (n, v) in [
        ("dup_rate", p.dup_rate),
        ("producer_crash", p.producer_crash),
        ("consumer_crash", p.consumer_crash),
    ] {
        anyhow::ensure!((0.0..=0.5).contains(&v), "{n} must be in [0, 0.5]");
    }
    anyhow::ensure!(
        p.purchases <= 5_000_000 && p.consumers <= 1024,
        "scenario too large"
    );
    Ok((p, seed, strat))
}

fn line(s: Strategy, o: &Outcome) -> String {
    format!(
        "  {:<12} committed {:>6} granted {:>6} lost {:>5} duplicated {:>5}  msgs {:>6} redeliveries {:>5} crashes p{}/c{}  {}\n",
        serde_json::to_value(s).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default(),
        o.committed,
        o.granted,
        o.lost,
        o.duplicated,
        o.messages_published,
        o.redeliveries,
        o.producer_crashes,
        o.consumer_crashes,
        if o.exactly_once() { "exactly-once" } else { "BROKEN" }
    )
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    run(|| match cli.cmd {
        Cmd::Sim {
            strategy,
            knobs,
            json,
        } => {
            let (p, seed, s) = resolve(&knobs, Some(strategy))?;
            let s = s.unwrap_or(strategy);
            let o = idempotency::simulate(s, &p, seed)?;
            let ok = o.exactly_once();
            emit(
                json,
                &json!({"ok": ok, "strategy": s, "params": p, "outcome": &o}),
                || {
                    format!(
                        "be-idempotency sim (seed {seed})\n{}{}\n",
                        line(s, &o),
                        verdict(ok)
                    )
                },
            )?;
            Ok(ok)
        }
        Cmd::Compare { knobs, json } => {
            let (p, seed, _) = resolve(&knobs, None)?;
            let mut rows = vec![];
            for s in ALL {
                rows.push((s, idempotency::simulate(s, &p, seed)?));
            }
            let ok = rows
                .iter()
                .any(|(s, o)| *s == Strategy::Outbox && o.exactly_once());
            let out: Vec<_> = rows
                .iter()
                .map(
                    |(s, o)| json!({"strategy": s, "exactly_once": o.exactly_once(), "outcome": o}),
                )
                .collect();
            emit(
                json,
                &json!({"ok": ok, "params": p, "results": out}),
                || {
                    let mut s = format!("be-idempotency compare: {} purchases, {} consumers, dup {:.1}%, crash p{:.2}%/c{:.2}%\n", p.purchases, p.consumers, p.dup_rate * 100.0, p.producer_crash * 100.0, p.consumer_crash * 100.0);
                    for (st, o) in &rows {
                        s += &line(*st, o);
                    }
                    s += &format!("{}\n", verdict(ok));
                    s
                },
            )?;
            Ok(ok)
        }
    })
}
