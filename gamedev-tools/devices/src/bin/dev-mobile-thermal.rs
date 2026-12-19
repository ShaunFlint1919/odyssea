//! dev-mobile-thermal: mobile performance / thermal / battery budget planner.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_devices::cli::{emit, exit_with, verdict};
use gdt_devices::io::load_toml;
use gdt_devices::thermal::{self, Plan, TierReport};
use serde::Serialize;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "dev-mobile-thermal",
    version,
    about = "Mobile thermal/battery budget planner: throttling time, sustained fps and drain per quality tier"
)]
struct Cli {
    /// Emit JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Simulate every [[tier]] of a plan TOML on its [device].
    Plan {
        #[arg(short, long)]
        plan: PathBuf,
        /// Override session length (minutes).
        #[arg(long)]
        session_min: Option<f64>,
        /// Override ambient temperature (°C), e.g. for a hot-day scenario.
        #[arg(long)]
        ambient: Option<f64>,
    },
}

#[derive(Serialize)]
struct Out {
    device: String,
    tiers: Vec<TierReport>,
    recommended: Option<String>,
    pass: bool,
}

fn run(cli: Cli) -> Result<bool> {
    let Cmd::Plan {
        plan,
        session_min,
        ambient,
    } = cli.cmd;
    let mut p: Plan = load_toml(&plan).with_context(|| format!("loading {}", plan.display()))?;
    if let Some(s) = session_min {
        p.targets.session_min = s;
    }
    if let Some(a) = ambient {
        p.device.ambient_c = a;
    }
    let (tiers, recommended) = thermal::plan(&p)?;
    let pass = recommended.is_some() && tiers.iter().all(|t| t.pass || !t.required);
    let out = Out {
        device: p.device.name.clone(),
        tiers,
        recommended,
        pass,
    };
    emit(cli.json, &out, || {
        let mut s = format!(
            "device {} ({:.1} Wh, ambient {:.0}°C, throttle {:.0}°C), session {:.0} min\n{:<10} {:>5} {:>5} {:>7} {:>8} {:>9} {:>8} {:>7} {:>8}  verdict\n",
            p.device.name,
            p.device.battery_wh,
            p.device.ambient_c,
            p.device.throttle_c,
            p.targets.session_min,
            "tier",
            "cpu%",
            "gpu%",
            "power",
            "steadyC",
            "throttle",
            "sus.fps",
            "%/h",
            "hours"
        );
        for t in &out.tiers {
            let _ = writeln!(
                s,
                "{:<10} {:>5.0} {:>5.0} {:>6.2}W {:>8.1} {:>9} {:>8.1} {:>7.1} {:>8.2}  {}{}",
                t.name,
                t.cpu_util * 100.0,
                t.gpu_util * 100.0,
                t.initial_power_w,
                t.steady_temp_c,
                t.time_to_throttle_min
                    .map_or("never".into(), |m| format!("{m:.1}m")),
                t.sustained_fps,
                t.drain_pct_per_h,
                t.hours_to_empty,
                verdict(t.pass),
                if t.required { " (required)" } else { "" }
            );
            for f in &t.failures {
                let _ = writeln!(s, "    - {f}");
            }
        }
        let _ = writeln!(
            s,
            "recommended tier: {}\n{}",
            out.recommended.as_deref().unwrap_or("none"),
            verdict(out.pass)
        );
        s
    })?;
    Ok(out.pass)
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()))
}
