//! dev-safe-area: UI safe-area / notch / rounded-corner checker across devices.

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use gdt_devices::cli::{emit, exit_with, verdict};
use gdt_devices::io::load_toml;
use gdt_devices::safearea::{self, DeviceDb, Issue, Layout, Screen, Severity};
use serde::Serialize;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "dev-safe-area",
    version,
    about = "UI safe-area / notch checker: layout rectangles vs device profiles"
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
    /// Check a layout TOML on every device in a device database TOML.
    Check {
        #[arg(short, long)]
        layout: PathBuf,
        #[arg(short, long)]
        devices: PathBuf,
        /// Only this device.
        #[arg(long)]
        device: Option<String>,
        /// Treat warnings (touch-target size) as failures.
        #[arg(long)]
        strict: bool,
        /// ASCII preview per device.
        #[arg(long)]
        ascii: bool,
    },
}

#[derive(Serialize)]
struct DeviceResult {
    device: String,
    width: f64,
    height: f64,
    aspect: f64,
    errors: usize,
    warnings: usize,
    issues: Vec<Issue>,
    pass: bool,
}

fn run(cli: Cli) -> Result<bool> {
    let Cmd::Check {
        layout,
        devices,
        device,
        strict,
        ascii,
    } = cli.cmd;
    let l: Layout = load_toml(&layout).with_context(|| format!("loading {}", layout.display()))?;
    let db: DeviceDb =
        load_toml(&devices).with_context(|| format!("loading {}", devices.display()))?;
    let list: Vec<_> = db
        .devices
        .iter()
        .filter(|d| device.as_deref().is_none_or(|n| n == d.name))
        .collect();
    if list.is_empty() {
        bail!("no device matches {device:?}");
    }
    let mut results = Vec::new();
    let mut previews = Vec::new();
    for d in list {
        let s = Screen::new(d, l.orientation);
        let issues = safearea::check(&l, &s);
        let errors = issues
            .iter()
            .filter(|i| i.severity == Severity::Error)
            .count();
        let warnings = issues.len() - errors;
        if ascii {
            previews.push(safearea::ascii(&l, &s, 64));
        }
        results.push(DeviceResult {
            device: d.name.clone(),
            width: s.w,
            height: s.h,
            aspect: s.w.max(s.h) / s.w.min(s.h),
            errors,
            warnings,
            pass: errors == 0 && (!strict || warnings == 0),
            issues,
        });
    }
    let pass = results.iter().all(|r| r.pass);
    emit(cli.json, &results, || {
        let mut s = format!(
            "layout '{}' ({:?}), {} elements\n",
            l.name,
            l.orientation,
            l.elements.len()
        );
        for (i, r) in results.iter().enumerate() {
            let _ = writeln!(
                s,
                "{:<18} {:>4.0}x{:<4.0} {:.2}:1  errors {:>2} warnings {:>2}  {}",
                r.device,
                r.width,
                r.height,
                r.aspect,
                r.errors,
                r.warnings,
                verdict(r.pass)
            );
            for is in &r.issues {
                let sev = if is.severity == Severity::Error {
                    "E"
                } else {
                    "W"
                };
                let _ = writeln!(
                    s,
                    "  [{sev}] {:<14} {:<10} {}",
                    is.element, is.kind, is.detail
                );
            }
            if let Some(p) = previews.get(i) {
                s.push_str(p);
            }
        }
        if ascii {
            s.push_str("legend: letters = elements in order, # = outside safe area, X = cutout\n");
        }
        let _ = writeln!(s, "{}", verdict(pass));
        s
    })?;
    Ok(pass)
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()))
}
