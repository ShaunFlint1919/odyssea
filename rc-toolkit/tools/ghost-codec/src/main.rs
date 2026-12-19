//! `ghost-codec` CLI — record, encode, decode, inspect and export ghosts.
//!
//! Exit codes: 0 = ok, 1 = verification/consistency failure, 2 = usage/IO error.

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use rc_core::{Track, TuningFile};
use rc_proto::ghost::{Ghost, GhostStats};
use rc_proto::replay::{record_bot_run, BotRunOptions};
use rc_proto::Replay;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "ghost-codec",
    version,
    about = "Record, compress and inspect time-trial / rival ghosts"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Args)]
struct World {
    /// Compiled track (.rctrk) — needed to build keyframes.
    #[arg(long)]
    track: PathBuf,
    #[arg(long)]
    tuning: PathBuf,
}

#[derive(Subcommand)]
enum Cmd {
    /// Drive the deterministic autopilot and save a ghost (and optional replay JSON).
    Record {
        #[command(flatten)]
        world: World,
        #[arg(long, default_value = "rc_buggy")]
        vehicle: String,
        /// Seeded input noise for varied rival ghosts (0 = perfect bot).
        #[arg(long, default_value_t = 0)]
        seed: u64,
        #[arg(short, long)]
        out: PathBuf,
        #[arg(long)]
        replay_out: Option<PathBuf>,
        #[arg(long, default_value_t = 6)]
        keyframe_interval: u16,
    },
    /// Replay JSON → .rcgh (re-simulates to capture keyframes).
    Encode {
        replay: PathBuf,
        #[command(flatten)]
        world: World,
        #[arg(short, long)]
        out: PathBuf,
        /// Ticks between keyframes (0 = inputs only).
        #[arg(long, default_value_t = 6)]
        keyframe_interval: u16,
        /// DEFLATE level 0-9.
        #[arg(long, default_value_t = 9)]
        level: u32,
    },
    /// .rcgh → replay JSON.
    Decode {
        ghost: PathBuf,
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Print duration, laps, best lap, sizes and compression ratio.
    Inspect {
        ghosts: Vec<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Export an interpolated playback stream for engines/tools.
    Export {
        ghost: PathBuf,
        /// Samples per second.
        #[arg(long, default_value_t = 30.0)]
        rate: f64,
        #[arg(long, value_enum, default_value_t = Format::Csv)]
        format: Format,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Re-simulate a ghost's inputs and check they reproduce its keyframes.
    Check {
        ghost: PathBuf,
        #[command(flatten)]
        world: World,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Csv,
    Jsonl,
}

fn load_world(w: &World) -> Result<(Track, TuningFile)> {
    let bytes =
        std::fs::read(&w.track).with_context(|| format!("reading {}", w.track.display()))?;
    let track =
        Track::from_bytes(&bytes).with_context(|| format!("decoding {}", w.track.display()))?;
    Ok((track, TuningFile::load(&w.tuning)?))
}

fn load_ghost(p: &Path) -> Result<(Ghost, GhostStats)> {
    let bytes = std::fs::read(p).with_context(|| format!("reading {}", p.display()))?;
    Ghost::decode(&bytes).with_context(|| format!("decoding {}", p.display()))
}

fn save(p: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(p, bytes).with_context(|| format!("writing {}", p.display()))
}

fn fmt_ticks(t: u32, rate: u16) -> String {
    let s = t as f64 / rate.max(1) as f64;
    format!("{}:{:06.3}", (s / 60.0) as u32, s % 60.0)
}

fn print_stats(path: &Path, g: &Ghost, s: &GhostStats) {
    println!("{}", path.display());
    println!(
        "  vehicle     {}  player {}",
        g.vehicle_id,
        if g.player.is_empty() { "-" } else { &g.player }
    );
    println!("  track hash  {:016x}", g.track_hash);
    println!(
        "  duration    {} ({} ticks @ {} Hz)",
        fmt_ticks(g.total_ticks(), g.tick_rate),
        g.total_ticks(),
        g.tick_rate
    );
    let laps: Vec<String> = g
        .lap_ticks
        .iter()
        .map(|t| fmt_ticks(*t, g.tick_rate))
        .collect();
    println!("  laps        [{}]", laps.join(", "));
    if let Some(b) = g.best_lap() {
        println!("  best lap    {}", fmt_ticks(b, g.tick_rate));
    }
    println!("  input runs  {} (from {} ticks)", s.input_runs, s.ticks);
    println!(
        "  keyframes   {} every {} ticks",
        s.keyframes, g.keyframe_interval
    );
    println!(
        "  size        raw {} B → packed {} B → file {} B  (ratio {:.1}x)",
        s.raw_bytes,
        s.packed_bytes,
        s.file_bytes,
        s.ratio()
    );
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
    match Cli::parse().cmd {
        Cmd::Record {
            world,
            vehicle,
            seed,
            out,
            replay_out,
            keyframe_interval,
        } => {
            let (track, tuning) = load_world(&world)?;
            let opts = BotRunOptions {
                noise_seed: seed,
                ..BotRunOptions::default()
            };
            let replay =
                record_bot_run(&track, &tuning, &vehicle, &opts).map_err(anyhow::Error::msg)?;
            let ghost = Ghost::from_replay(&replay, &track, &tuning, keyframe_interval)?;
            let (bytes, stats) = ghost.encode(9);
            save(&out, &bytes)?;
            if let Some(r) = replay_out {
                save(&r, serde_json::to_string(&replay)?.as_bytes())?;
            }
            print_stats(&out, &ghost, &stats);
            Ok(true)
        }
        Cmd::Encode {
            replay,
            world,
            out,
            keyframe_interval,
            level,
        } => {
            let (track, tuning) = load_world(&world)?;
            let r = Replay::load(&replay).map_err(anyhow::Error::msg)?;
            let ghost = Ghost::from_replay(&r, &track, &tuning, keyframe_interval)?;
            let (bytes, stats) = ghost.encode(level);
            save(&out, &bytes)?;
            print_stats(&out, &ghost, &stats);
            Ok(true)
        }
        Cmd::Decode { ghost, out } => {
            let (g, _) = load_ghost(&ghost)?;
            save(
                &out,
                serde_json::to_string_pretty(&g.to_replay())?.as_bytes(),
            )?;
            println!("wrote {} ({} ticks)", out.display(), g.total_ticks());
            Ok(true)
        }
        Cmd::Inspect { ghosts, json } => {
            if ghosts.is_empty() {
                bail!("no ghost files given");
            }
            let mut rows = Vec::new();
            for p in &ghosts {
                let (g, s) = load_ghost(p)?;
                if json {
                    rows.push(serde_json::json!({
                        "file": p, "vehicle": g.vehicle_id, "player": g.player,
                        "track_hash": format!("{:016x}", g.track_hash), "ticks": g.total_ticks(),
                        "duration_s": g.duration_s(), "lap_ticks": g.lap_ticks, "best_lap_ticks": g.best_lap(),
                        "stats": s, "ratio": s.ratio(),
                    }));
                } else {
                    print_stats(p, &g, &s);
                }
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&rows)?);
            }
            Ok(true)
        }
        Cmd::Export {
            ghost,
            rate,
            format,
            out,
        } => {
            let (g, _) = load_ghost(&ghost)?;
            anyhow::ensure!(
                !g.keyframes.is_empty(),
                "ghost has no keyframes; re-encode with --keyframe-interval > 0"
            );
            anyhow::ensure!(rate > 0.0 && rate <= 1000.0, "rate must be in (0, 1000]");
            let mut w: Box<dyn Write> = match &out {
                Some(p) => Box::new(std::io::BufWriter::new(std::fs::File::create(p)?)),
                None => Box::new(std::io::BufWriter::new(std::io::stdout().lock())),
            };
            if matches!(format, Format::Csv) {
                writeln!(w, "t,x,y,heading_deg,speed")?;
            }
            let step = g.tick_rate as f64 / rate;
            let end = g.keyframes.last().map_or(0, |k| k.tick) as f64;
            let mut t = 0.0;
            let mut n = 0u64;
            while t <= end + 1e-9 {
                let p = g.sample(t).expect("keyframes present");
                match format {
                    Format::Csv => writeln!(
                        w,
                        "{:.4},{:.4},{:.4},{:.2},{:.3}",
                        p.t, p.x, p.y, p.heading_deg, p.speed
                    )?,
                    Format::Jsonl => writeln!(w, "{}", serde_json::to_string(&p)?)?,
                }
                n += 1;
                t += step;
            }
            w.flush()?;
            eprintln!("exported {n} samples at {rate} Hz");
            Ok(true)
        }
        Cmd::Check { ghost, world } => {
            let (track, tuning) = load_world(&world)?;
            let (g, _) = load_ghost(&ghost)?;
            let rebuilt = Ghost::from_replay(&g.to_replay(), &track, &tuning, g.keyframe_interval)?;
            let mismatch = g
                .keyframes
                .iter()
                .zip(&rebuilt.keyframes)
                .position(|(a, b)| a != b);
            match mismatch {
                None if g.keyframes.len() == rebuilt.keyframes.len() => {
                    println!(
                        "OK: {} keyframes reproduce exactly from inputs",
                        g.keyframes.len()
                    );
                    Ok(true)
                }
                None => {
                    println!(
                        "FAIL: keyframe count {} vs re-simulated {}",
                        g.keyframes.len(),
                        rebuilt.keyframes.len()
                    );
                    Ok(false)
                }
                Some(i) => {
                    println!(
                        "FAIL: keyframe {i} (tick {}) diverges from re-simulation",
                        g.keyframes[i].tick
                    );
                    Ok(false)
                }
            }
        }
    }
}
