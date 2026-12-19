use anyhow::{ensure, Result};
use clap::Parser;
use gdt_audio::common::{LoopRegion, SampleFormat, Wav};
use gdt_audio::loop_finder::{self, LoopSearch};
use std::path::PathBuf;
use std::process::ExitCode;

/// Find seamless loop points (zero-crossing candidates scored by boundary cross-correlation).
///
/// Writes loop metadata as JSON and/or a WAV with an `smpl` chunk. Exits 1 when the best
/// loop scores below --min-score.
#[derive(Parser, Debug)]
#[command(name = "aud-loop-finder", version)]
struct Cli {
    input: PathBuf,
    /// Minimum loop length in seconds.
    #[arg(long, default_value_t = 0.5)]
    min_len: f64,
    /// Maximum loop length in seconds (default: whole file).
    #[arg(long)]
    max_len: Option<f64>,
    /// Half-window around each boundary used for matching, in milliseconds.
    #[arg(long, default_value_t = 10.0)]
    window_ms: f64,
    /// Maximum number of zero-crossing candidates considered.
    #[arg(long, default_value_t = 600)]
    max_candidates: usize,
    /// Number of best candidates to report.
    #[arg(long, default_value_t = 3)]
    top: usize,
    /// Minimum acceptable score (0..1) for the best loop.
    #[arg(long, default_value_t = 0.9)]
    min_score: f32,
    /// Write a copy of the input with an `smpl` loop chunk.
    #[arg(long)]
    write: Option<PathBuf>,
    /// Crossfade length (ms) applied at the loop seam in the written copy.
    #[arg(long, default_value_t = 0.0)]
    crossfade_ms: f64,
    /// Drop audio after the loop end in the written copy.
    #[arg(long)]
    crop: bool,
    /// Write loop metadata JSON to this path.
    #[arg(long)]
    meta: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> Result<bool> {
    ensure!(cli.top >= 1, "--top must be >= 1");
    let mut wav = Wav::load(&cli.input)?;
    let sr = wav.sample_rate as f64;
    let frames = wav.frames();
    let cfg = LoopSearch {
        min_len: ((cli.min_len * sr) as usize).max(1),
        max_len: cli.max_len.map_or(frames, |m| (m * sr) as usize),
        window: ((cli.window_ms / 1000.0 * sr) as usize).max(8),
        max_candidates: cli.max_candidates.max(2),
        top: cli.top,
    };
    let mono = wav.mono();
    let best = loop_finder::find_loops(&mono, &cfg)?;
    let ok = best.first().is_some_and(|b| b.score >= cli.min_score);
    let rows: Vec<_> = best
        .iter()
        .map(|c| {
            serde_json::json!({
                "start": c.start, "end": c.end, "length_frames": c.end - c.start,
                "start_s": c.start as f64 / sr, "end_s": c.end as f64 / sr,
                "score": c.score, "correlation": c.correlation, "rms_match": c.rms_match,
            })
        })
        .collect();
    let doc = serde_json::json!({
        "file": cli.input.display().to_string(), "sample_rate": wav.sample_rate,
        "ok": ok, "min_score": cli.min_score, "loops": rows,
    });
    if let Some(m) = &cli.meta {
        gdt_audio::common::write_file(m, serde_json::to_string_pretty(&doc)?.as_bytes())?;
    }
    if let (Some(out), Some(b)) = (&cli.write, best.first()) {
        let ch = wav.channels as usize;
        let fade = (cli.crossfade_ms / 1000.0 * sr) as usize;
        if fade > 0 {
            loop_finder::crossfade_loop(&mut wav.samples, ch, b.start, b.end, fade);
        }
        if cli.crop {
            wav.samples.truncate(b.end * ch);
        }
        wav.loops = vec![LoopRegion {
            start: b.start as u32,
            end: (b.end - 1) as u32,
        }];
        let fmt = if wav.source_format == SampleFormat::Float32 {
            SampleFormat::Float32
        } else {
            SampleFormat::Pcm16
        };
        wav.save(out, fmt)?;
    }
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&doc)?);
    } else {
        println!("{}: {} candidates", cli.input.display(), best.len());
        for (i, c) in best.iter().enumerate() {
            println!(
                "  #{i} start {:>8} ({:.3}s)  end {:>8} ({:.3}s)  score {:.4} (corr {:.4}, rms {:.3})",
                c.start,
                c.start as f64 / sr,
                c.end,
                c.end as f64 / sr,
                c.score,
                c.correlation,
                c.rms_match
            );
        }
        println!(
            "{}",
            if ok {
                "OK".to_string()
            } else {
                format!("FAIL: no loop with score >= {}", cli.min_score)
            }
        );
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
