//! sec-rate-limit: rate-limit policy simulator and tuner over request logs.
use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use gdt_security::common::{finish, read_json, read_toml, to_json, write_bytes, write_json};
use gdt_security::ratelimit::{
    classify, default_policy, generate, tune, Limit, Policy, RequestLog,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "sec-rate-limit",
    version,
    about = "Simulate per-endpoint rate limits (token bucket, sliding window, fixed window) over request logs; find abusive clients and tune limits for zero/low false positives"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate a labelled synthetic request log (deterministic for --seed)
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 30)]
        legit: usize,
        /// Comma-separated abuser kinds: stuffer, spammer, scraper, flooder (empty for none)
        #[arg(long, default_value = "")]
        abusers: String,
        #[arg(long, default_value_t = 120.0)]
        secs: f64,
        #[arg(long)]
        out: PathBuf,
    },
    /// Print the built-in default policy as TOML
    Policy,
    /// Replay a log through a policy; exit 1 if abusive clients are found
    Simulate {
        log: PathBuf,
        #[arg(long)]
        policy: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Grid-search token-bucket limits per endpoint and write a tuned policy TOML
    Tune {
        log: PathBuf,
        /// Max fraction of legitimate requests that may be rejected
        #[arg(long, default_value_t = 0.0)]
        max_fp: f64,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

fn run() -> Result<bool> {
    match Cli::parse().cmd {
        Cmd::Gen {
            seed,
            legit,
            abusers,
            secs,
            out,
        } => {
            let kinds: Vec<&str> = abusers
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            for k in &kinds {
                if !["stuffer", "spammer", "scraper", "flooder"].contains(k) {
                    bail!("unknown abuser kind '{k}'");
                }
            }
            if secs <= 0.0 {
                bail!("--secs must be positive");
            }
            let log = generate(seed, legit, &kinds, secs);
            write_json(&out, &log)?;
            println!(
                "wrote {} requests from {} clients to {}",
                log.requests.len(),
                log.labels.len(),
                out.display()
            );
            Ok(true)
        }
        Cmd::Policy => {
            print!("{}", toml::to_string(&default_policy())?);
            Ok(true)
        }
        Cmd::Simulate { log, policy, json } => {
            let p: Policy = match policy {
                Some(p) => read_toml(&p)?,
                None => default_policy(),
            };
            let l: RequestLog = read_json(&log)?;
            let mut rep = classify(&l, &p);
            rep.sort_by(|a, b| {
                b.worst_ratio
                    .total_cmp(&a.worst_ratio)
                    .then(a.client.cmp(&b.client))
            });
            let abusive: Vec<_> = rep.iter().filter(|r| r.abusive).collect();
            let legit_total: u64 = rep
                .iter()
                .filter(|r| r.label.as_deref() == Some("legit"))
                .map(|r| r.total)
                .sum();
            let legit_rej: u64 = rep
                .iter()
                .filter(|r| r.label.as_deref() == Some("legit"))
                .map(|r| r.rejected)
                .sum();
            let fp_clients = rep
                .iter()
                .filter(|r| r.abusive && r.label.as_deref() == Some("legit"))
                .count();
            let missed = rep
                .iter()
                .filter(|r| !r.abusive && r.label.as_deref() == Some("abuser"))
                .count();
            if json {
                println!(
                    "{}",
                    to_json(&serde_json::json!({
                        "clients": rep.len(), "abusive": abusive.len(), "legit_requests": legit_total,
                        "legit_rejected": legit_rej, "false_positive_clients": fp_clients, "missed_abusers": missed,
                        "reports": rep
                    }))
                );
            } else {
                println!("{} requests, {} clients", l.requests.len(), rep.len());
                for r in &abusive {
                    println!(
                        "ABUSIVE {:<6} {:>6} req {:>6} rejected  worst {} ({:.0}% rejected){}",
                        r.client,
                        r.total,
                        r.rejected,
                        r.worst_endpoint,
                        r.worst_ratio * 100.0,
                        r.label
                            .as_ref()
                            .map(|l| format!("  [label: {l}]"))
                            .unwrap_or_default()
                    );
                }
                if !l.labels.is_empty() {
                    println!(
                        "legit requests rejected: {legit_rej}/{legit_total}; false-positive clients: {fp_clients}; missed abusers: {missed}"
                    );
                }
                println!("{} abusive clients", abusive.len());
            }
            Ok(abusive.is_empty())
        }
        Cmd::Tune {
            log,
            max_fp,
            out,
            json,
        } => {
            if !(0.0..=1.0).contains(&max_fp) {
                bail!("--max-fp must be in [0,1]");
            }
            let l: RequestLog = read_json(&log)?;
            let res = tune(&l, max_fp)?;
            let endpoints: BTreeMap<String, Limit> =
                res.iter().map(|t| (t.endpoint.clone(), t.limit)).collect();
            let policy = Policy {
                endpoints,
                ..default_policy()
            };
            if let Some(o) = &out {
                write_bytes(o, toml::to_string(&policy)?.as_bytes())?;
            }
            if json {
                println!("{}", to_json(&res));
            } else {
                for t in &res {
                    println!(
                        "{:<8} {:?}  legit rejected {:.3}%  abuse rejected {:.1}%  ({} candidates)",
                        t.endpoint,
                        t.limit,
                        t.legit_reject_rate * 100.0,
                        t.abuse_reject_rate * 100.0,
                        t.candidates
                    );
                }
                if let Some(o) = &out {
                    println!("tuned policy written to {}", o.display());
                }
            }
            Ok(true)
        }
    }
}

fn main() -> ExitCode {
    finish(run())
}
