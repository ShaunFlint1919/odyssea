use anyhow::{bail, Result};
use clap::Parser;
use gdt_audio::common::{fmt_db, lin_to_db, Wav};
use gdt_audio::trim::{self, DcMode, FadeCurve, TrimOptions};
use std::path::PathBuf;
use std::process::ExitCode;

/// Trim leading/trailing silence, apply fades and remove DC offset.
///
/// With --check, nothing is written: files are validated and the tool exits 1 when leading or
/// trailing silence or DC offset exceed the given limits.
#[derive(Parser, Debug)]
#[command(name = "aud-trim", version)]
struct Cli {
    /// Input WAV file(s). Processing mode takes exactly one.
    inputs: Vec<PathBuf>,
    /// Output WAV (processing mode).
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Silence threshold in dBFS.
    #[arg(long, default_value_t = -50.0, allow_hyphen_values = true)]
    threshold_db: f64,
    /// Keep this much audio before the first sound.
    #[arg(long, default_value_t = 0.0)]
    pad_start_ms: f64,
    /// Keep this much audio after the last sound.
    #[arg(long, default_value_t = 20.0)]
    pad_end_ms: f64,
    #[arg(long, default_value_t = 2.0)]
    fade_in_ms: f64,
    #[arg(long, default_value_t = 10.0)]
    fade_out_ms: f64,
    #[arg(long, value_enum, default_value = "equal-power")]
    curve: FadeCurve,
    #[arg(long, value_enum, default_value = "mean")]
    dc: DcMode,
    /// Validate only; exit 1 on violations.
    #[arg(long)]
    check: bool,
    /// --check: maximum leading silence in ms.
    #[arg(long, default_value_t = 50.0)]
    max_leading_ms: f64,
    /// --check: maximum trailing silence in ms.
    #[arg(long, default_value_t = 250.0)]
    max_trailing_ms: f64,
    /// --check: maximum absolute DC offset (linear).
    #[arg(long, default_value_t = 0.01)]
    max_dc: f32,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> Result<bool> {
    if cli.inputs.is_empty() {
        bail!("no input files");
    }
    if cli.check {
        let mut ok = true;
        let mut rows = Vec::new();
        for f in &cli.inputs {
            let wav = Wav::load(f)?;
            let a = trim::analyze(&wav, cli.threshold_db);
            let mut problems = Vec::new();
            if a.first_sound.is_none() {
                problems.push("file is silent".to_string());
            } else {
                if a.leading_silence_ms > cli.max_leading_ms {
                    problems.push(format!(
                        "leading silence {:.1} ms > {}",
                        a.leading_silence_ms, cli.max_leading_ms
                    ));
                }
                if a.trailing_silence_ms > cli.max_trailing_ms {
                    problems.push(format!(
                        "trailing silence {:.1} ms > {}",
                        a.trailing_silence_ms, cli.max_trailing_ms
                    ));
                }
            }
            for (c, d) in a.dc_offset.iter().enumerate() {
                if d.abs() > cli.max_dc {
                    problems.push(format!("channel {c} DC offset {d:.4} > {}", cli.max_dc));
                }
            }
            ok &= problems.is_empty();
            if !cli.json {
                println!(
                    "{:<40} lead {:>8.1} ms  trail {:>8.1} ms  peak {:>7} dBFS  {}",
                    f.display(),
                    a.leading_silence_ms,
                    a.trailing_silence_ms,
                    fmt_db(lin_to_db(a.peak as f64)),
                    if problems.is_empty() {
                        "OK".into()
                    } else {
                        format!("FAIL: {}", problems.join("; "))
                    }
                );
            }
            rows.push(serde_json::json!({"file": f.display().to_string(), "analysis": a, "problems": problems}));
        }
        if cli.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({"ok": ok, "files": rows}))?
            );
        }
        return Ok(ok);
    }
    let [input] = cli.inputs.as_slice() else {
        bail!("processing mode takes exactly one input (use --check for many)");
    };
    let Some(output) = &cli.output else {
        bail!("--output is required unless --check is given");
    };
    let mut wav = Wav::load(input)?;
    let before = wav.duration_s();
    let opt = TrimOptions {
        threshold_db: cli.threshold_db,
        pad_start_ms: cli.pad_start_ms,
        pad_end_ms: cli.pad_end_ms,
        fade_in_ms: cli.fade_in_ms,
        fade_out_ms: cli.fade_out_ms,
        curve: cli.curve,
        dc: cli.dc,
    };
    let a = trim::process(&mut wav, &opt);
    if a.first_sound.is_none() {
        eprintln!("warning: input is entirely below the threshold; output is empty");
    }
    wav.save(output, wav.source_format)?;
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "input": input.display().to_string(), "output": output.display().to_string(),
                "before_s": before, "after_s": wav.duration_s(), "analysis": a,
            }))?
        );
    } else {
        println!(
            "{} -> {}: {:.3}s -> {:.3}s (removed {:.1} ms lead, {:.1} ms tail, DC {:?})",
            input.display(),
            output.display(),
            before,
            wav.duration_s(),
            a.leading_silence_ms,
            a.trailing_silence_ms,
            a.dc_offset
        );
    }
    Ok(true)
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
