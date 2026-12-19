//! `replay-verifier` CLI.
//!
//! Exit codes: 0 = all replays verified, 1 = at least one replay failed,
//! 2 = usage/IO error.

use anyhow::{Context, Result};
use clap::Parser;
use rayon::prelude::*;
use rc_core::{Track, TuningFile};
use rc_proto::ghost::Ghost;
use rc_proto::Replay;
use replay_verifier::{verify, VerifyConfig};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "replay-verifier",
    version,
    about = "Re-simulate replays headlessly and verify every claim"
)]
struct Cli {
    /// Compiled track (.rctrk).
    #[arg(long)]
    track: PathBuf,
    /// Tuning file the run used.
    #[arg(long)]
    tuning: PathBuf,
    /// Replay files (.json) or ghosts (.rcgh), or directories containing them.
    #[arg(required = true)]
    replays: Vec<PathBuf>,
    #[arg(long, default_value_t = 1.01)]
    speed_tolerance: f64,
    #[arg(long, default_value_t = 0.05)]
    position_tolerance: f64,
    /// Fail replays that don't complete every lap.
    #[arg(long)]
    require_finish: bool,
    #[arg(long)]
    json: bool,
}

fn collect(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for p in paths {
        if p.is_dir() {
            let mut entries: Vec<PathBuf> = std::fs::read_dir(p)?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| {
                    matches!(
                        p.extension().and_then(|e| e.to_str()),
                        Some("json" | "rcgh")
                    )
                })
                .collect();
            entries.sort();
            out.extend(entries);
        } else {
            out.push(p.clone());
        }
    }
    Ok(out)
}

fn load_replay(p: &Path) -> Result<Replay> {
    if p.extension().is_some_and(|e| e == "rcgh") {
        let bytes = std::fs::read(p)?;
        let (g, _) = Ghost::decode(&bytes).with_context(|| format!("decoding {}", p.display()))?;
        Ok(g.to_replay())
    } else {
        Replay::load(p).map_err(anyhow::Error::msg)
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<bool> {
    let cli = Cli::parse();
    let bytes =
        std::fs::read(&cli.track).with_context(|| format!("reading {}", cli.track.display()))?;
    let track =
        Track::from_bytes(&bytes).with_context(|| format!("decoding {}", cli.track.display()))?;
    let tuning = TuningFile::load(&cli.tuning)?;
    let cfg = VerifyConfig {
        speed_tolerance: cli.speed_tolerance,
        position_tolerance_m: cli.position_tolerance,
        require_finish: cli.require_finish,
        ..VerifyConfig::default()
    };
    let files = collect(&cli.replays)?;
    // Each replay is independent: verify in parallel, report in input order.
    let verdicts: Vec<Result<replay_verifier::Verdict>> = files
        .par_iter()
        .map(|f| {
            let r = load_replay(f)?;
            Ok(verify(&f.display().to_string(), &track, &tuning, &r, &cfg))
        })
        .collect();
    let mut all_ok = true;
    let mut json = Vec::new();
    for (f, v) in files.iter().zip(verdicts) {
        match v {
            Err(e) => {
                all_ok = false;
                eprintln!("ERROR {}: {e:#}", f.display());
                json.push(serde_json::json!({ "replay": f, "error": format!("{e:#}") }));
            }
            Ok(v) => {
                all_ok &= v.passed;
                if !cli.json {
                    let laps: Vec<String> = v
                        .sim_lap_ticks
                        .iter()
                        .map(|t| format!("{:.3}s", *t as f64 / 60.0))
                        .collect();
                    println!(
                        "{} {}  ticks={} laps=[{}] vmax={:.1} m/s walls={} ({} µs)",
                        if v.passed { "PASS" } else { "FAIL" },
                        v.replay,
                        v.ticks,
                        laps.join(", "),
                        v.max_speed_seen,
                        v.wall_hits,
                        v.sim_micros
                    );
                    for i in &v.issues {
                        let tick = i
                            .tick
                            .map(|t| format!("tick {t:>6}"))
                            .unwrap_or_else(|| "         -  ".into());
                        println!("    {tick}  {:<18} {}", format!("{:?}", i.kind), i.detail);
                    }
                }
                json.push(serde_json::to_value(&v)?);
            }
        }
    }
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&json)?);
    }
    Ok(all_ok)
}
