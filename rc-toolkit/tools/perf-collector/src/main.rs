//! `perf-collector` CLI: `analyze` files, `serve` a live UDP ingest endpoint,
//! or `synth` a realistic session for testing.
//!
//! Exit codes: 0 = within thresholds, 3 = a `--fail-*` threshold tripped,
//! 2 = usage/IO error.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use perf_collector::{analyze_lines, synth, AnalyzeConfig, Analyzer, Summary};
use rc_proto::perf::PerfSample;
use std::collections::HashMap;
use std::io::{BufWriter, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "perf-collector",
    version,
    about = "Collect and analyze frame-time, stage timing, pool and memory telemetry"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Args, Clone)]
struct Thresholds {
    /// Frame budget in ms.
    #[arg(long, default_value_t = 1000.0 / 60.0)]
    budget_ms: f64,
    #[arg(long, default_value_t = 2.0)]
    spike_factor: f64,
    /// Fail if 1% low fps is below this.
    #[arg(long)]
    fail_under_low1: Option<f64>,
    /// Fail if more than this % of frames exceed the budget.
    #[arg(long)]
    fail_over_budget_pct: Option<f64>,
    /// Fail if any object pool ever hit capacity.
    #[arg(long)]
    fail_on_pool_exhaustion: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Analyze one or more JSONL telemetry files.
    Analyze {
        #[arg(required = true)]
        files: Vec<PathBuf>,
        #[command(flatten)]
        th: Thresholds,
        #[arg(long)]
        json: bool,
    },
    /// Receive JSONL datagrams over UDP, write per-session files, summarize on exit.
    Serve {
        #[arg(long, default_value = "127.0.0.1:7400")]
        udp: SocketAddr,
        #[arg(long, default_value = "out/perf")]
        out_dir: PathBuf,
        /// Print a rolling line every N seconds.
        #[arg(long, default_value_t = 5)]
        report_every: u64,
        /// Stop after N seconds (0 = until Ctrl-C).
        #[arg(long, default_value_t = 0)]
        duration_s: u64,
        #[command(flatten)]
        th: Thresholds,
    },
    /// Generate a synthetic session (JSONL) to stdout or a file.
    Synth {
        #[arg(long, default_value = "synthetic-midrange")]
        session: String,
        #[arg(long, default_value_t = 6000)]
        frames: u64,
        #[arg(long, default_value_t = 7)]
        seed: u64,
        #[arg(short, long)]
        out: Option<PathBuf>,
        /// Instead of writing, send the samples over UDP to a collector.
        #[arg(long)]
        send_udp: Option<SocketAddr>,
    },
}

fn cfg(th: &Thresholds) -> AnalyzeConfig {
    AnalyzeConfig {
        budget_ms: th.budget_ms,
        spike_factor: th.spike_factor,
        ..AnalyzeConfig::default()
    }
}

fn print_summary(s: &Summary, budget: f64) {
    println!(
        "== session {}  ({} frames, {:.1} s)",
        s.session, s.frames, s.duration_s
    );
    println!(
        "   fps avg {:.1} | 1% low {:.1} | 0.1% low {:.1} | frame p50 {:.2} p95 {:.2} p99 {:.2} max {:.2} ms",
        s.avg_fps, s.low_1pct_fps, s.low_01pct_fps, s.p50_ms, s.p95_ms, s.p99_ms, s.max_ms
    );
    println!(
        "   {:.1}% of frames over the {:.2} ms budget",
        s.over_budget_pct, budget
    );
    println!(
        "   stages avg: physics {:.2} | render {:.2} | net {:.2} | other {:.2} ms",
        s.stages.physics_ms, s.stages.render_ms, s.stages.net_ms, s.stages.other_ms
    );
    if let Some(m) = s.peak_mem_mb {
        println!("   peak memory {m:.0} MB");
    }
    println!(
        "   spikes: {} (worst {} listed)",
        s.spike_count,
        s.spikes.len()
    );
    for sp in &s.spikes {
        println!(
            "     frame {:>6} @ {:>8.1}s  {:>6.2} ms (median {:.2}) — {}",
            sp.frame,
            sp.t_ms / 1000.0,
            sp.frame_ms,
            sp.median_ms,
            sp.dominant
        );
    }
    for p in &s.pools {
        let flag = if p.exhausted_frames > 0 {
            "EXHAUSTED"
        } else {
            "ok"
        };
        println!(
            "   pool {:<14} peak {:>5}/{:<5} {flag}{}",
            p.pool,
            p.peak_used,
            p.cap,
            p.first_exhausted_frame
                .map(|f| format!(" ({} frames, first at {f})", p.exhausted_frames))
                .unwrap_or_default()
        );
    }
    for t in &s.tier_changes {
        println!(
            "   quality tier {} → {} at frame {} ({:.1}s)",
            t.from,
            t.to,
            t.frame,
            t.t_ms / 1000.0
        );
    }
    if s.bad_lines > 0 {
        println!("   ({} malformed lines skipped)", s.bad_lines);
    }
}

fn check(summaries: &[Summary], th: &Thresholds) -> bool {
    let mut ok = true;
    for s in summaries {
        if let Some(min) = th.fail_under_low1 {
            if s.low_1pct_fps < min {
                eprintln!(
                    "FAIL {}: 1% low {:.1} fps < {min}",
                    s.session, s.low_1pct_fps
                );
                ok = false;
            }
        }
        if let Some(max) = th.fail_over_budget_pct {
            if s.over_budget_pct > max {
                eprintln!(
                    "FAIL {}: {:.1}% frames over budget > {max}%",
                    s.session, s.over_budget_pct
                );
                ok = false;
            }
        }
        if th.fail_on_pool_exhaustion {
            for p in s.pools.iter().filter(|p| p.exhausted_frames > 0) {
                eprintln!(
                    "FAIL {}: pool '{}' exhausted for {} frames",
                    s.session, p.pool, p.exhausted_frames
                );
                ok = false;
            }
        }
    }
    ok
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(3),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<bool> {
    match Cli::parse().cmd {
        Cmd::Analyze { files, th, json } => {
            let c = cfg(&th);
            let mut all = Vec::new();
            for f in &files {
                let text = std::fs::read_to_string(f)
                    .with_context(|| format!("reading {}", f.display()))?;
                let stem = f
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                all.extend(analyze_lines(text.lines(), &c, &stem));
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&all)?);
            } else {
                for s in &all {
                    print_summary(s, th.budget_ms);
                }
            }
            Ok(check(&all, &th))
        }
        Cmd::Synth {
            session,
            frames,
            seed,
            out,
            send_udp,
        } => {
            let samples = synth(&session, frames, seed);
            if let Some(addr) = send_udp {
                let sock = std::net::UdpSocket::bind("0.0.0.0:0")?;
                for chunk in samples.chunks(8) {
                    let mut dgram = String::new();
                    for s in chunk {
                        dgram.push_str(&serde_json::to_string(s)?);
                        dgram.push('\n');
                    }
                    sock.send_to(dgram.as_bytes(), addr)?;
                    std::thread::sleep(Duration::from_micros(300));
                }
                eprintln!("sent {} samples to {addr}", samples.len());
                return Ok(true);
            }
            let mut w: Box<dyn Write> = match &out {
                Some(p) => Box::new(BufWriter::new(std::fs::File::create(p)?)),
                None => Box::new(BufWriter::new(std::io::stdout().lock())),
            };
            for s in &samples {
                serde_json::to_writer(&mut w, s)?;
                w.write_all(b"\n")?;
            }
            w.flush()?;
            Ok(true)
        }
        Cmd::Serve {
            udp,
            out_dir,
            report_every,
            duration_s,
            th,
        } => {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            rt.block_on(serve(udp, out_dir, report_every, duration_s, th))
        }
    }
}

struct Live {
    writer: BufWriter<std::fs::File>,
    analyzer: Analyzer,
    frames_since: u64,
    ms_since: f64,
}

async fn serve(
    addr: SocketAddr,
    out_dir: PathBuf,
    report_every: u64,
    duration_s: u64,
    th: Thresholds,
) -> Result<bool> {
    std::fs::create_dir_all(&out_dir)?;
    let sock = tokio::net::UdpSocket::bind(addr)
        .await
        .with_context(|| format!("binding {addr}"))?;
    eprintln!(
        "[perf-collector] listening on udp://{addr}, writing to {}",
        out_dir.display()
    );
    let c = cfg(&th);
    let mut sessions: HashMap<String, Live> = HashMap::new();
    let mut buf = vec![0u8; 65536];
    let mut ticker = tokio::time::interval(Duration::from_secs(report_every.max(1)));
    ticker.tick().await;
    let stop = async {
        if duration_s > 0 {
            tokio::time::sleep(Duration::from_secs(duration_s)).await
        } else {
            let _ = tokio::signal::ctrl_c().await;
        }
    };
    tokio::pin!(stop);
    let mut bad = 0u64;
    loop {
        tokio::select! {
            r = sock.recv_from(&mut buf) => {
                let (n, from) = r?;
                let Ok(text) = std::str::from_utf8(&buf[..n]) else { bad += 1; continue };
                for line in text.lines().filter(|l| !l.trim().is_empty()) {
                    let Ok(s) = serde_json::from_str::<PerfSample>(line) else { bad += 1; continue };
                    let key = if s.session.is_empty() { from.to_string() } else { s.session.clone() };
                    let live = match sessions.get_mut(&key) {
                        Some(l) => l,
                        None => {
                            let safe: String = key.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
                            let path = out_dir.join(format!("{safe}.jsonl"));
                            eprintln!("[perf-collector] new session '{key}' → {}", path.display());
                            let f = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
                            sessions.entry(key.clone()).or_insert(Live { writer: BufWriter::new(f), analyzer: Analyzer::new(c.clone(), key.clone()), frames_since: 0, ms_since: 0.0 })
                        }
                    };
                    live.writer.write_all(line.as_bytes())?;
                    live.writer.write_all(b"\n")?;
                    live.analyzer.push(&s);
                    live.frames_since += 1;
                    live.ms_since += s.frame_ms as f64;
                }
            }
            _ = ticker.tick() => {
                for (k, l) in sessions.iter_mut() {
                    if l.frames_since > 0 {
                        eprintln!("[perf-collector] {k}: {} frames, {:.1} fps avg (last {report_every}s)", l.frames_since, l.frames_since as f64 * 1000.0 / l.ms_since.max(1e-9));
                        l.frames_since = 0;
                        l.ms_since = 0.0;
                    }
                    l.writer.flush()?;
                }
            }
            _ = &mut stop => break,
        }
    }
    let mut summaries = Vec::new();
    for (_, mut l) in sessions {
        l.writer.flush()?;
        summaries.push(l.analyzer.finish());
    }
    summaries.sort_by(|a, b| a.session.cmp(&b.session));
    for s in &summaries {
        print_summary(s, th.budget_ms);
    }
    if bad > 0 {
        eprintln!("[perf-collector] {bad} malformed datagrams/lines skipped");
    }
    Ok(check(&summaries, &th))
}
