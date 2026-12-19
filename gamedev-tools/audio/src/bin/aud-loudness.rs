use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_audio::common::{fmt_db, Wav};
use gdt_audio::loudness;
use std::path::PathBuf;
use std::process::ExitCode;

/// BS.1770 loudness (K-weighted, gated) and true-peak meter / normalizer.
///
/// `measure` exits 1 when any file is outside target ± tolerance or above the true-peak ceiling.
#[derive(Parser, Debug)]
#[command(name = "aud-loudness", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Measure files and check them against a loudness target.
    Measure {
        files: Vec<PathBuf>,
        /// Target integrated loudness (LUFS). Omit to only report.
        #[arg(long, allow_hyphen_values = true)]
        target: Option<f64>,
        /// Allowed deviation from the target, in LU.
        #[arg(long, default_value_t = 1.0)]
        tolerance: f64,
        /// Maximum allowed true peak in dBTP.
        #[arg(long, allow_hyphen_values = true)]
        max_true_peak: Option<f64>,
        #[arg(long)]
        json: bool,
    },
    /// Apply gain so the file reaches the target loudness (peak-safe).
    Normalize {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, default_value_t = -16.0, allow_hyphen_values = true)]
        target: f64,
        /// True-peak ceiling in dBTP; gain is reduced to respect it.
        #[arg(long, default_value_t = -1.0, allow_hyphen_values = true)]
        ceiling: f64,
        #[arg(long)]
        json: bool,
    },
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Measure {
            files,
            target,
            tolerance,
            max_true_peak,
            json,
        } => {
            anyhow::ensure!(!files.is_empty(), "no input files");
            let mut ok = true;
            let mut rows = Vec::new();
            for f in &files {
                let wav = Wav::load(f)?;
                let rep = loudness::measure(&wav).with_context(|| f.display().to_string())?;
                let mut problems = Vec::new();
                if let Some(t) = target {
                    match rep.integrated_lufs {
                        Some(l) if (l - t).abs() <= tolerance => {}
                        Some(l) => problems.push(format!(
                            "loudness {l:.2} LUFS outside {t:.1}±{tolerance:.1}"
                        )),
                        None => problems.push("silent (fully gated)".to_string()),
                    }
                }
                if let (Some(max), Some(tp)) = (max_true_peak, rep.true_peak_dbtp) {
                    if tp > max {
                        problems.push(format!("true peak {tp:.2} dBTP above {max:.1}"));
                    }
                }
                ok &= problems.is_empty();
                if !json {
                    println!(
                        "{:<40} I={:>7} LUFS  M.max={:>7}  TP={:>6} dBTP  {}",
                        f.display(),
                        fmt_db(rep.integrated_lufs.unwrap_or(f64::NEG_INFINITY)),
                        fmt_db(rep.max_momentary_lufs.unwrap_or(f64::NEG_INFINITY)),
                        fmt_db(rep.true_peak_dbtp.unwrap_or(f64::NEG_INFINITY)),
                        if problems.is_empty() {
                            "OK".to_string()
                        } else {
                            format!("FAIL: {}", problems.join("; "))
                        }
                    );
                }
                rows.push(serde_json::json!({
                    "file": f.display().to_string(), "report": rep, "problems": problems
                }));
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({"ok": ok, "files": rows}))?
                );
            }
            Ok(ok)
        }
        Cmd::Normalize {
            input,
            output,
            target,
            ceiling,
            json,
        } => {
            let mut wav = Wav::load(&input)?;
            let rep = loudness::measure(&wav)?;
            let plan = loudness::plan_normalize(&rep, target, ceiling);
            loudness::apply_gain(&mut wav, plan.gain_db);
            wav.save(&output, wav.source_format)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({"before": rep, "plan": plan})
                    )?
                );
            } else {
                println!(
                    "{} -> {}: gain {:+.2} dB{}, expected {} LUFS / {} dBTP",
                    input.display(),
                    output.display(),
                    plan.gain_db,
                    if plan.peak_limited {
                        " (limited by true-peak ceiling)"
                    } else {
                        ""
                    },
                    fmt_db(plan.expected_lufs.unwrap_or(f64::NEG_INFINITY)),
                    fmt_db(plan.expected_true_peak_dbtp.unwrap_or(f64::NEG_INFINITY)),
                );
            }
            Ok(true)
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}
