use anyhow::{ensure, Result};
use clap::Parser;
use gdt_audio::common::Wav;
use gdt_audio::tempo::{self, TempoConfig};
use std::path::PathBuf;
use std::process::ExitCode;

/// Onset detection (spectral flux) and BPM / beat-grid estimation.
///
/// Exits 1 when --expect-bpm is given and the estimate is outside the tolerance, or the
/// confidence is below --min-confidence.
#[derive(Parser, Debug)]
#[command(name = "aud-tempo", version)]
struct Cli {
    input: PathBuf,
    #[arg(long, default_value_t = 60.0)]
    min_bpm: f64,
    #[arg(long, default_value_t = 200.0)]
    max_bpm: f64,
    /// Centre of the tempo prior in BPM (0 disables it).
    #[arg(long, default_value_t = 120.0)]
    prior_bpm: f64,
    /// Onset peak-picking sensitivity (higher = fewer onsets).
    #[arg(long, default_value_t = 1.0)]
    delta: f32,
    /// Expected tempo; enables pass/fail checking.
    #[arg(long)]
    expect_bpm: Option<f64>,
    /// Allowed BPM deviation for --expect-bpm.
    #[arg(long, default_value_t = 2.0)]
    tolerance: f64,
    /// Accept half or double the expected tempo.
    #[arg(long)]
    allow_octave: bool,
    #[arg(long, default_value_t = 0.0)]
    min_confidence: f64,
    /// Write the beat grid / onsets JSON to this path.
    #[arg(long)]
    grid: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> Result<bool> {
    ensure!(
        cli.min_bpm > 0.0 && cli.min_bpm < cli.max_bpm,
        "need 0 < --min-bpm < --max-bpm"
    );
    let wav = Wav::load(&cli.input)?;
    let cfg = TempoConfig {
        min_bpm: cli.min_bpm,
        max_bpm: cli.max_bpm,
        prior_bpm: cli.prior_bpm,
        delta: cli.delta,
        ..TempoConfig::default()
    };
    let rep = tempo::analyze(&wav.mono(), wav.sample_rate, &cfg)?;
    let mut problems = Vec::new();
    if let Some(e) = cli.expect_bpm {
        if !tempo::bpm_matches(rep.bpm, e, cli.tolerance, cli.allow_octave) {
            problems.push(format!(
                "tempo {:.2} BPM differs from expected {e} (±{})",
                rep.bpm, cli.tolerance
            ));
        }
    }
    if rep.confidence < cli.min_confidence {
        problems.push(format!(
            "confidence {:.3} below {}",
            rep.confidence, cli.min_confidence
        ));
    }
    let ok = problems.is_empty();
    let doc = serde_json::json!({"file": cli.input.display().to_string(), "ok": ok, "problems": problems, "tempo": rep});
    if let Some(g) = &cli.grid {
        gdt_audio::common::write_file(g, serde_json::to_string_pretty(&doc)?.as_bytes())?;
    }
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&doc)?);
    } else {
        println!(
            "{}: {:.2} BPM (confidence {:.3}), {} onsets, {} beats, first beat at {:.3}s",
            cli.input.display(),
            rep.bpm,
            rep.confidence,
            rep.onsets_s.len(),
            rep.beats_s.len(),
            rep.beat_offset_s
        );
        for p in &problems {
            println!("FAIL: {p}");
        }
    }
    Ok(ok)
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
