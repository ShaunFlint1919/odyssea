//! dev-vr-comfort: VR comfort analyser for artificial camera motion logs.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use gdt_devices::cli::{emit, exit_with, verdict, write_optional};
use gdt_devices::comfort::{self, Frame, Profile, Report};
use gdt_devices::io::{load_toml, Table};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "dev-vr-comfort",
    version,
    about = "VR comfort analyser: locomotion acceleration, turning, tilt, vection and frame misses"
)]
struct Cli {
    /// Emit JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum Style {
    Gentle,
    Harsh,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate a seeded camera log (t,px,py,pz,yaw,pitch,roll,frame_ms).
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, value_enum, default_value = "gentle")]
        style: Style,
        #[arg(long, default_value_t = 30.0)]
        seconds: f64,
        #[arg(long, default_value_t = 90.0)]
        hz: f64,
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Analyse a camera log and rate comfort.
    Analyze {
        #[arg(short, long)]
        input: PathBuf,
        /// Comfort profile TOML (defaults if omitted).
        #[arg(long)]
        profile: Option<PathBuf>,
        /// Override the minimum passing score.
        #[arg(long)]
        min_score: Option<f64>,
    },
}

fn load(path: &Path) -> Result<Vec<Frame>> {
    let t = Table::load(path).with_context(|| format!("loading {}", path.display()))?;
    let cols = ["t", "px", "py", "pz", "yaw", "pitch", "roll", "frame_ms"]
        .iter()
        .map(|c| t.f64_col(c))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok((0..t.len())
        .map(|i| Frame {
            t: cols[0][i],
            p: [cols[1][i], cols[2][i], cols[3][i]],
            yaw: cols[4][i],
            pitch: cols[5][i],
            roll: cols[6][i],
            frame_ms: cols[7][i],
        })
        .collect())
}

fn text(r: &Report) -> String {
    let mut s = format!(
        "{} frames over {:.1} s\n  speed max {:.2} m/s   accel max {:.2} m/s²   yaw rate max {:.1} °/s   tilt max {:.1}°\n  teleports {}   snap turns {}   vection index {:.3}\n  frame misses {} ({:.2}%), longest streak {}\n",
        r.frames,
        r.duration_s,
        r.max_speed,
        r.max_accel,
        r.max_yaw_rate,
        r.max_tilt_deg,
        r.teleports,
        r.snap_turns,
        r.vection_index,
        r.frame_misses,
        r.miss_pct,
        r.longest_miss_streak
    );
    for v in r.violations.iter().take(20) {
        let _ = writeln!(
            s,
            "  - {:<13} at {:>6.2} s for {:.2} s, peak {:.2} (limit {:.2})",
            v.kind, v.start_s, v.duration_s, v.peak, v.limit
        );
    }
    if r.violations.len() > 20 {
        let _ = writeln!(s, "  ... {} more", r.violations.len() - 20);
    }
    let _ = writeln!(
        s,
        "comfort score {:.1} → {}  {}",
        r.score,
        r.rating,
        verdict(r.pass)
    );
    s
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Gen {
            seed,
            style,
            seconds,
            hz,
            out,
        } => {
            let frames = comfort::generate(seed, seconds, hz, matches!(style, Style::Harsh));
            let mut s = String::from("t,px,py,pz,yaw,pitch,roll,frame_ms\n");
            for f in &frames {
                let _ = writeln!(
                    s,
                    "{:.4},{:.4},{:.4},{:.4},{:.3},{:.3},{:.3},{:.3}",
                    f.t, f.p[0], f.p[1], f.p[2], f.yaw, f.pitch, f.roll, f.frame_ms
                );
            }
            write_optional(Some(&out), &s)?;
            Ok(true)
        }
        Cmd::Analyze {
            input,
            profile,
            min_score,
        } => {
            let mut pr: Profile = match profile {
                Some(p) => load_toml(&p)?,
                None => Profile::default(),
            };
            if let Some(m) = min_score {
                pr.min_score = m;
            }
            let frames = load(&input)?;
            let r = comfort::analyze(&frames, &pr);
            emit(cli.json, &r, || text(&r))?;
            Ok(r.pass)
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()))
}
