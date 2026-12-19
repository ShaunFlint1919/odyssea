//! be-ratelimit-server: loopback API gateway with per-key token buckets, a
//! load generator, and an offline algorithm comparison on a virtual clock.

use anyhow::Context;
use clap::{Parser, Subcommand};
use gdt_backend::cli::{emit, run, verdict};
use gdt_backend::ratelimit::{self, Algo, Gateway, LoadReport};
use serde_json::json;
use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "be-ratelimit-server",
    version,
    about = "Token-bucket API gateway on 127.0.0.1 with a load generator reporting p50/p99 and rejections"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Args, Clone, Copy)]
struct Limits {
    /// Tokens per second per key
    #[arg(long, default_value_t = 200.0)]
    rate: f64,
    /// Bucket capacity per key
    #[arg(long, default_value_t = 50.0)]
    burst: f64,
}

#[derive(clap::Args, Clone)]
struct LoadArgs {
    #[arg(long, default_value_t = 8)]
    conns: usize,
    #[arg(long, default_value_t = 32)]
    keys: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Fail if p99 latency exceeds this many milliseconds
    #[arg(long)]
    slo_p99_ms: Option<f64>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the gateway on 127.0.0.1 for --duration seconds
    Serve {
        #[arg(long, default_value_t = 7070)]
        port: u16,
        #[arg(long, default_value_t = 10.0)]
        duration: f64,
        #[command(flatten)]
        limits: Limits,
    },
    /// Drive an already-running gateway (closed loop)
    Load {
        #[arg(long, default_value = "127.0.0.1:7070")]
        addr: SocketAddr,
        #[arg(long, default_value_t = 2.0)]
        duration: f64,
        #[command(flatten)]
        limits: Limits,
        #[command(flatten)]
        load: LoadArgs,
        #[arg(long)]
        json: bool,
    },
    /// Start the gateway in-process on an ephemeral port and load it
    Bench {
        #[arg(long, default_value_t = 2.0)]
        duration: f64,
        #[command(flatten)]
        limits: Limits,
        #[command(flatten)]
        load: LoadArgs,
        #[arg(long)]
        json: bool,
    },
    /// Compare limiter algorithms offline (exit 1 if the chosen one lets bursts exceed its bound)
    Sim {
        #[arg(long, value_enum, default_value = "token-bucket")]
        algo: Algo,
        #[arg(long, default_value_t = 50)]
        keys: usize,
        #[arg(long, default_value_t = 60)]
        seconds: u64,
        /// Mean request arrivals per second per key (bursty)
        #[arg(long, default_value_t = 30.0)]
        arrival_rate: f64,
        #[command(flatten)]
        limits: Limits,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long)]
        json: bool,
    },
}

fn runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?)
}

fn secs(d: f64) -> anyhow::Result<Duration> {
    anyhow::ensure!(
        d > 0.0 && d <= 3600.0,
        "--duration must be in (0, 3600] seconds"
    );
    Ok(Duration::from_secs_f64(d))
}

fn report(json: bool, r: &LoadReport, slo: Option<f64>, title: &str) -> anyhow::Result<bool> {
    let slo_ok = slo.is_none_or(|s| r.p99_us / 1000.0 <= s);
    let ok = slo_ok && r.bound_violations == 0 && r.errors == 0;
    emit(
        json,
        &json!({"ok": ok, "slo_p99_ms": slo, "report": r}),
        || {
            format!(
            "{title}\n  requests {} ({:.0} req/s), accepted {}, rejected {}, errors {}\n  latency p50 {:.1}us p99 {:.1}us max {:.1}us\n  hottest key accepted {} (bound {:.0}), bound violations {}\n{}\n",
            r.requests, r.rps, r.accepted, r.rejected, r.errors, r.p50_us, r.p99_us, r.max_us, r.max_key_accepted, r.key_bound, r.bound_violations,
            verdict(ok)
        )
        },
    )?;
    Ok(ok)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    run(|| match cli.cmd {
        Cmd::Serve {
            port,
            duration,
            limits,
        } => {
            let d = secs(duration)?;
            runtime()?.block_on(async {
                let l = ratelimit::bind_loopback(port)
                    .await
                    .with_context(|| format!("bind 127.0.0.1:{port}"))?;
                println!(
                    "be-ratelimit-server listening on {} for {duration}s (rate {} burst {})",
                    l.local_addr()?,
                    limits.rate,
                    limits.burst
                );
                let gw = Arc::new(Gateway::new(limits.rate, limits.burst));
                ratelimit::serve(l, gw.clone(), d).await?;
                println!(
                    "accepted {} rejected {}",
                    gw.accepted.load(Ordering::Relaxed),
                    gw.rejected.load(Ordering::Relaxed)
                );
                Ok(true)
            })
        }
        Cmd::Load {
            addr,
            duration,
            limits,
            load,
            json,
        } => {
            anyhow::ensure!(
                addr.ip().is_loopback(),
                "load generator only targets loopback addresses"
            );
            let d = secs(duration)?;
            let r = runtime()?
                .block_on(ratelimit::load(
                    addr,
                    load.conns,
                    load.keys,
                    d,
                    load.seed,
                    limits.rate,
                    limits.burst,
                ))
                .with_context(|| format!("load {addr}"))?;
            report(
                json,
                &r,
                load.slo_p99_ms,
                &format!("be-ratelimit-server load -> {addr}"),
            )
        }
        Cmd::Bench {
            duration,
            limits,
            load,
            json,
        } => {
            let d = secs(duration)?;
            let r = runtime()?.block_on(async {
                let l = ratelimit::bind_loopback(0).await?;
                let addr = l.local_addr()?;
                let gw = Arc::new(Gateway::new(limits.rate, limits.burst));
                let srv = tokio::spawn(ratelimit::serve(l, gw, d + Duration::from_millis(500)));
                let r = ratelimit::load(
                    addr,
                    load.conns,
                    load.keys,
                    d,
                    load.seed,
                    limits.rate,
                    limits.burst,
                )
                .await?;
                srv.abort();
                Ok::<_, anyhow::Error>(r)
            })?;
            report(
                json,
                &r,
                load.slo_p99_ms,
                &format!(
                    "be-ratelimit-server bench: {} conns, {} keys, {duration}s",
                    load.conns, load.keys
                ),
            )
        }
        Cmd::Sim {
            algo,
            keys,
            seconds,
            arrival_rate,
            limits,
            seed,
            json,
        } => {
            let r = ratelimit::simulate(
                algo,
                keys,
                seconds,
                arrival_rate,
                limits.rate,
                limits.burst,
                seed,
            )?;
            let ok = r.violations == 0;
            emit(json, &json!({"ok": ok, "report": &r}), || {
                format!(
                    "be-ratelimit-server sim: {:?}, {keys} keys x {seconds}s\n  requests {} accepted {} ({:.1}%)\n  worst 1s window {} (bound {:.0}), violations {}\n{}\n",
                    r.algo, r.requests, r.accepted, 100.0 * r.accepted as f64 / r.requests.max(1) as f64, r.worst_window, r.bound, r.violations, verdict(ok)
                )
            })?;
            Ok(ok)
        }
    })
}
