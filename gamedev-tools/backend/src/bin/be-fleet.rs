//! be-fleet: game-server fleet autoscaling simulator and buffer optimizer.

use clap::{Parser, Subcommand};
use gdt_backend::cli::{emit, run, verdict, write_file};
use gdt_backend::common::load_toml;
use gdt_backend::fleet::{self, Config, PolicyKind, RegionResult};
use serde_json::json;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "be-fleet",
    version,
    about = "Simulate regional CCU against server boot time and buffer policies; find the cheapest buffer that meets the queueing SLA"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Simulate one policy and buffer (exit 1 if any region misses the SLA)
    Sim {
        config: PathBuf,
        #[arg(long, value_enum, default_value = "reactive")]
        policy: PolicyKind,
        /// Headroom over demand, e.g. 0.15 = 15%
        #[arg(long, default_value_t = 0.15)]
        buffer: f64,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Write the per-minute demand of each region as CSV
        #[arg(long)]
        demand_csv: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Sweep buffers for both policies; report the cheapest SLA-meeting setup per region
    Optimize {
        config: PathBuf,
        #[arg(long, default_value_t = 1.0)]
        max_buffer: f64,
        #[arg(long, default_value_t = 0.01)]
        step: f64,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long)]
        json: bool,
    },
}

fn row(r: &RegionResult) -> String {
    format!(
        "  {:<8} {:<10} buffer {:>4.2}  cost ${:>9.2}  peak {:>4} srv  util {:>5.1}%  queued {:.4}%  max wait {:>3} min  {}\n",
        r.region,
        format!("{:?}", r.policy).to_lowercase(),
        r.buffer,
        r.cost,
        r.peak_servers,
        r.utilization * 100.0,
        r.queued_fraction * 100.0,
        r.max_wait_minutes,
        if r.meets_sla { "ok" } else { "SLA MISS" }
    )
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    run(|| match cli.cmd {
        Cmd::Sim {
            config,
            policy,
            buffer,
            seed,
            demand_csv,
            json,
        } => {
            let cfg: Config = load_toml(&config)?;
            fleet::validate(&cfg)?;
            anyhow::ensure!(
                (0.0..=10.0).contains(&buffer),
                "--buffer must be in [0, 10]"
            );
            let mut results = vec![];
            let mut csv = String::from("region,minute,demand\n");
            for r in &cfg.regions {
                let d = fleet::demand_curve(r, cfg.days, seed);
                if demand_csv.is_some() {
                    for (t, v) in d.iter().enumerate() {
                        csv += &format!("{},{t},{v:.0}\n", r.name);
                    }
                }
                results.push(fleet::simulate(&cfg, r, &d, policy, buffer));
            }
            if let Some(p) = &demand_csv {
                write_file(p, &csv)?;
            }
            let ok = results.iter().all(|r| r.meets_sla);
            let total: f64 = results.iter().map(|r| r.cost).sum();
            emit(
                json,
                &json!({"ok": ok, "total_cost": total, "regions": results}),
                || {
                    let mut s = format!(
                        "be-fleet sim: {} days, SLA queued <= {:.3}% and wait <= {} min\n",
                        cfg.days,
                        cfg.sla.max_queued_fraction * 100.0,
                        cfg.sla.max_wait_minutes
                    );
                    for r in &results {
                        s += &row(r);
                    }
                    s += &format!("total cost ${total:.2}\n{}\n", verdict(ok));
                    s
                },
            )?;
            Ok(ok)
        }
        Cmd::Optimize {
            config,
            max_buffer,
            step,
            seed,
            json,
        } => {
            let cfg: Config = load_toml(&config)?;
            fleet::validate(&cfg)?;
            anyhow::ensure!(
                step > 0.0 && max_buffer >= 0.0 && max_buffer / step <= 10_000.0,
                "bad sweep range"
            );
            let res = fleet::optimize(&cfg, seed, max_buffer, step);
            let ok = res.iter().all(|(_, b, _)| b.is_some());
            let out: Vec<_> = res
                .iter()
                .map(|(n, b, p)| json!({"region": n, "best": b, "per_policy": p}))
                .collect();
            emit(json, &json!({"ok": ok, "regions": out}), || {
                let mut s = format!(
                    "be-fleet optimize: buffers 0..={max_buffer} step {step}, both policies\n"
                );
                for (name, best, per) in &res {
                    s += &format!("{name}:\n");
                    for p in per {
                        s += &row(p);
                    }
                    match best {
                        Some(b) => {
                            s += &format!(
                                "  -> cheapest: {:?} buffer {:.2} at ${:.2}\n",
                                b.policy, b.buffer, b.cost
                            )
                        }
                        None => s += "  -> no policy/buffer meets the SLA\n",
                    }
                }
                s += &format!("{}\n", verdict(ok));
                s
            })?;
            Ok(ok)
        }
    })
}
