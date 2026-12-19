//! be-loadtest: scenario-based load-test planner and runner against a local stub service.

use anyhow::Context;
use clap::{Parser, Subcommand};
use gdt_backend::cli::{emit, run, verdict};
use gdt_backend::common::load_toml;
use gdt_backend::loadtest::{self, Scenario};
use serde_json::json;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "be-loadtest",
    version,
    about = "Plan and run TOML load scenarios (login → inventory → play → score) with concurrency ramps and SLO checks against a 127.0.0.1 stub"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Offline capacity plan per stage (exit 1 if a stage is predicted to saturate)
    Plan {
        scenario: PathBuf,
        #[arg(long, default_value_t = 0.85)]
        max_util: f64,
        #[arg(long)]
        json: bool,
    },
    /// Start the stub on an ephemeral loopback port and run the scenario (exit 1 on SLO miss)
    Run {
        scenario: PathBuf,
        /// Cap total wall time (seconds); stages are scaled down proportionally
        #[arg(long)]
        duration: Option<f64>,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long)]
        json: bool,
    },
    /// Run only the stub service on 127.0.0.1
    Serve {
        scenario: PathBuf,
        #[arg(long, default_value_t = 7080)]
        port: u16,
        #[arg(long, default_value_t = 10.0)]
        duration: f64,
        #[arg(long, default_value_t = 1)]
        seed: u64,
    },
}

fn load(p: &std::path::Path) -> anyhow::Result<Scenario> {
    let sc: Scenario = load_toml(p)?;
    sc.validate()?;
    Ok(sc)
}

fn runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .worker_threads(3)
        .enable_all()
        .build()?)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    run(|| match cli.cmd {
        Cmd::Plan {
            scenario,
            max_util,
            json,
        } => {
            let sc = load(&scenario)?;
            let stages = loadtest::plan(&sc, max_util);
            let ok = stages.iter().all(|s| !s.saturated);
            emit(
                json,
                &json!({"ok": ok, "scenario": sc.name, "workers": sc.service.workers, "stages": stages}),
                || {
                    let mut s = format!(
                        "be-loadtest plan: {} ({} workers, max utilisation {max_util})\n",
                        sc.name, sc.service.workers
                    );
                    for (i, st) in stages.iter().enumerate() {
                        s += &format!("  stage {i}: {:>4} users  loop {:>7.1} ms  {:>8.0} req/s  offered load {:>7.1}%  {}\n", st.users, st.loop_ms, st.requests_per_s, st.utilization * 100.0, if st.saturated { "SATURATED" } else { "ok" });
                    }
                    s += &format!("{}\n", verdict(ok));
                    s
                },
            )?;
            Ok(ok)
        }
        Cmd::Run {
            scenario,
            duration,
            seed,
            json,
        } => {
            let sc = load(&scenario)?;
            let total: f64 = sc.stages.iter().map(|s| s.seconds).sum();
            let scale = match duration {
                Some(d) => {
                    anyhow::ensure!(d > 0.0, "--duration must be > 0");
                    (d / total).min(1.0)
                }
                None => 1.0,
            };
            let name = sc.name.clone();
            let svc = sc.service.clone();
            let rep = runtime()?.block_on(async move {
                let l = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
                let addr = l.local_addr()?;
                let srv = tokio::spawn(loadtest::serve_stub(
                    l,
                    svc,
                    seed,
                    Duration::from_secs_f64(total * scale + 5.0),
                ));
                let r = loadtest::run(addr, sc, seed, scale).await;
                srv.abort();
                r
            })?;
            let ok = rep.ok();
            emit(
                json,
                &json!({"ok": ok, "scenario": name, "report": &rep}),
                || {
                    let mut s = format!("be-loadtest run: {name}, {:.2}s, peak {} users, {} requests ({:.0} req/s)\n", rep.seconds, rep.peak_users, rep.requests, rep.rps);
                    for st in &rep.steps {
                        s += &format!(
                        "  {:<16} n={:>6} err {:>5.2}%  p50 {:>7.2}ms p95 {:>7.2}ms p99 {:>7.2}ms  slo {}  {}\n",
                        st.step,
                        st.count,
                        st.error_rate * 100.0,
                        st.p50_ms,
                        st.p95_ms,
                        st.p99_ms,
                        st.slo_p99_ms.map_or("-".to_string(), |v| format!("p99<={v}ms")),
                        if st.slo_ok { "ok" } else { "MISS" }
                    );
                    }
                    s += &format!("{}\n", verdict(ok));
                    s
                },
            )?;
            Ok(ok)
        }
        Cmd::Serve {
            scenario,
            port,
            duration,
            seed,
        } => {
            let sc = load(&scenario)?;
            anyhow::ensure!(
                duration > 0.0 && duration <= 3600.0,
                "--duration must be in (0, 3600]"
            );
            runtime()?.block_on(async {
                let l = tokio::net::TcpListener::bind(("127.0.0.1", port))
                    .await
                    .with_context(|| format!("bind 127.0.0.1:{port}"))?;
                println!(
                    "be-loadtest stub listening on {} for {duration}s",
                    l.local_addr()?
                );
                loadtest::serve_stub(l, sc.service, seed, Duration::from_secs_f64(duration))
                    .await?;
                Ok(true)
            })
        }
    })
}
