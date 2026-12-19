//! pcg-music: procedural chiptune → MIDI (SMF 0) + WAV, and a MIDI checker.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_procgen::cli::{exit_with, write_file, Outcome};
use gdt_procgen::music::{generate, inspect_midi, key, scale, to_midi, to_wav, SongParams};
use std::path::PathBuf;
use std::process::ExitCode;

/// Procedural melody generator: Markov chord progression, AABA rhythm motifs,
/// chord-aware Markov melody, bass and drums.
///
/// Exit codes: 0 ok, 1 MIDI check found problems, 2 usage/IO error.
#[derive(Parser, Debug)]
#[command(name = "pcg-music", version)]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Generate a song.
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Key root: C, C#, Db, D, ... B.
        #[arg(long, default_value = "C")]
        key: String,
        /// major | minor | dorian | harmonic | pentatonic | blues.
        #[arg(long, default_value = "minor")]
        scale: String,
        #[arg(long, default_value_t = 8)]
        bars: usize,
        #[arg(long, default_value_t = 120)]
        tempo: u32,
        #[arg(long)]
        no_drums: bool,
        /// MIDI output path.
        #[arg(long, default_value = "out/song.mid")]
        mid: PathBuf,
        /// Optional WAV output path.
        #[arg(long)]
        wav: Option<PathBuf>,
        #[arg(long, default_value_t = 22050)]
        rate: u32,
        #[arg(long)]
        json: bool,
    },
    /// Validate a MIDI file.
    Check {
        file: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

fn run(a: Args) -> Result<Outcome> {
    match a.cmd {
        Cmd::Gen {
            seed,
            key: k,
            scale: sc,
            bars,
            tempo,
            no_drums,
            mid,
            wav,
            rate,
            json,
        } => {
            anyhow::ensure!(
                bars >= 1 && (20..=400).contains(&tempo),
                "need --bars >= 1 and 20 <= --tempo <= 400"
            );
            anyhow::ensure!(
                (4000..=96000).contains(&rate),
                "--rate must be 4000..=96000"
            );
            let p = SongParams {
                key: key(&k)?,
                scale: scale(&sc)?,
                bars,
                tempo,
                drums: !no_drums,
            };
            let song = generate(&p, seed);
            let bytes = to_midi(&song);
            write_file(&mid, &bytes).with_context(|| format!("writing {}", mid.display()))?;
            if let Some(w) = &wav {
                write_file(w, &to_wav(&song, rate))
                    .with_context(|| format!("writing {}", w.display()))?;
            }
            const ROMAN: [&str; 7] = ["I", "II", "III", "IV", "V", "VI", "VII"];
            let prog: Vec<&str> = song.progression.iter().map(|&d| ROMAN[d % 7]).collect();
            let secs = bars as f64 * 4.0 * 60.0 / tempo as f64;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "tool": "pcg-music", "seed": seed, "key": k, "scale": sc, "tempo": tempo, "bars": bars,
                        "progression": prog, "notes": song.notes.len(), "seconds": secs,
                        "midi": mid, "midi_bytes": bytes.len(), "wav": wav
                    }))?
                );
            } else {
                println!(
                    "{} {} | {} | {} notes, {:.1}s -> {}",
                    k,
                    sc,
                    prog.join(" "),
                    song.notes.len(),
                    secs,
                    mid.display()
                );
            }
            Ok(Outcome::Pass)
        }
        Cmd::Check { file, json } => {
            let b = std::fs::read(&file).with_context(|| format!("reading {}", file.display()))?;
            let info = inspect_midi(&b);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({"tool": "pcg-music", "ok": info.problems.is_empty(), "info": info})
                    )?
                );
            } else {
                println!(
                    "format {} tracks {} division {} notes {} ticks {}",
                    info.format, info.tracks, info.division, info.notes, info.length_ticks
                );
                for p in &info.problems {
                    println!("problem: {p}");
                }
                println!(
                    "{}",
                    if info.problems.is_empty() {
                        "OK"
                    } else {
                        "FAIL"
                    }
                );
            }
            Ok(Outcome::from_ok(info.problems.is_empty()))
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Args::parse()))
}
