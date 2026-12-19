use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_qa::common::finish;
use gdt_qa::screenshot_diff::{self, DiffConfig, Rect};
use std::path::PathBuf;
use std::process::ExitCode;

/// Perceptual screenshot regression (YIQ delta, anti-alias tolerance, ignore masks).
#[derive(Parser)]
#[command(name = "qa-screenshot-diff", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Compare a baseline and candidate PNG. Exit 1 if mismatch % exceeds --max-mismatch.
    Compare {
        baseline: PathBuf,
        candidate: PathBuf,
        /// Per-pixel color sensitivity in [0,1] (smaller = stricter).
        #[arg(long, default_value_t = 0.1)]
        threshold: f64,
        /// Allowed mismatch percentage.
        #[arg(long, default_value_t = 0.5)]
        max_mismatch: f64,
        /// Count anti-aliased pixels as differences too.
        #[arg(long)]
        include_aa: bool,
        /// Ignore region x,y,w,h (repeatable).
        #[arg(long = "ignore")]
        ignore: Vec<String>,
        /// Write a diff visualization PNG.
        #[arg(long)]
        diff_out: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Generate deterministic sample screenshots (baseline, aa-shift, hud-change, regression).
    Gen {
        #[arg(long)]
        out_dir: PathBuf,
        #[arg(long, default_value_t = 320)]
        width: u32,
        #[arg(long, default_value_t = 180)]
        height: u32,
    },
}

fn run() -> Result<bool> {
    match Cli::parse().cmd {
        Cmd::Gen {
            out_dir,
            width,
            height,
        } => {
            std::fs::create_dir_all(&out_dir)?;
            for (name, variant, shift) in [
                ("baseline", 0, 0.0),
                ("aa_shift", 0, 0.35),
                ("hud_change", 1, 0.0),
                ("regression", 2, 0.0),
            ] {
                let p = out_dir.join(format!("{name}.png"));
                screenshot_diff::synth(width, height, variant, shift)
                    .save(&p)
                    .with_context(|| format!("writing {}", p.display()))?;
                println!("wrote {}", p.display());
            }
            Ok(true)
        }
        Cmd::Compare {
            baseline,
            candidate,
            threshold,
            max_mismatch,
            include_aa,
            ignore,
            diff_out,
            json,
        } => {
            if !(0.0..=1.0).contains(&threshold) {
                anyhow::bail!("--threshold must be in [0,1]");
            }
            let ignore = ignore
                .iter()
                .map(|s| Rect::parse(s))
                .collect::<Result<Vec<_>, _>>()?;
            let a = screenshot_diff::load(&baseline)?;
            let b = screenshot_diff::load(&candidate)?;
            let cfg = DiffConfig {
                threshold,
                ignore_aa: !include_aa,
                ignore,
            };
            let (r, img) = screenshot_diff::diff(&a, &b, &cfg)?;
            if let Some(p) = &diff_out {
                if let Some(d) = p.parent() {
                    std::fs::create_dir_all(d).ok();
                }
                img.save(p)
                    .with_context(|| format!("writing {}", p.display()))?;
            }
            let pass = r.mismatch_pct <= max_mismatch;
            if json {
                let v = serde_json::json!({"result": r, "max_mismatch_pct": max_mismatch, "pass": pass});
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                println!(
                    "{}x{}: {} differing px, {} anti-aliased px, {} ignored px",
                    r.width, r.height, r.diff_pixels, r.aa_pixels, r.ignored_pixels
                );
                println!(
                    "mismatch {:.3}% (max {max_mismatch}%) -> {}",
                    r.mismatch_pct,
                    if pass { "PASS" } else { "FAIL" }
                );
            }
            Ok(pass)
        }
    }
}

fn main() -> ExitCode {
    finish(run())
}
