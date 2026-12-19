use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_audio::bank::{self, Manifest, PackInput};
use gdt_audio::common::{par_map, read_file, read_toml, write_file, SampleFormat, Wav};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Pack WAVs into a sound bank (header + sorted TOC + optional deflate) and inspect,
/// extract or verify banks.
///
/// `pack` exits 1 (writing nothing) on manifest problems: duplicate ids, missing files,
/// wrong sample rate or over-long sounds. `verify` exits 1 on CRC / structure errors.
#[derive(Parser, Debug)]
#[command(name = "aud-bank", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Build a bank from a TOML manifest (paths are relative to the manifest).
    Pack {
        manifest: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Disable deflate compression regardless of the manifest.
        #[arg(long)]
        no_compress: bool,
        #[arg(long)]
        json: bool,
    },
    /// List the bank's contents.
    Inspect {
        bank: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Write sounds back out as WAV files.
    Extract {
        bank: PathBuf,
        #[arg(short, long)]
        out_dir: PathBuf,
        /// Only extract this id.
        #[arg(long)]
        id: Option<String>,
    },
    /// Check structure and per-sound CRCs.
    Verify {
        bank: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

fn safe_name(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn pack(manifest: &Path, output: &Path, no_compress: bool, json: bool) -> Result<bool> {
    let m: Manifest = read_toml(manifest)?;
    let base = manifest.parent().unwrap_or(Path::new("."));
    let mut problems = bank::manifest_problems(&m);
    let mut inputs = Vec::new();
    for s in &m.sounds {
        let path = base.join(&s.file);
        if !path.is_file() {
            problems.push(format!("'{}': file not found: {}", s.id, path.display()));
            continue;
        }
        let wav = match Wav::load(&path) {
            Ok(w) => w,
            Err(e) => {
                problems.push(format!("'{}': {e}", s.id));
                continue;
            }
        };
        if m.bank.sample_rate != 0 && wav.sample_rate != m.bank.sample_rate {
            problems.push(format!(
                "'{}': sample rate {} != bank rate {}",
                s.id, wav.sample_rate, m.bank.sample_rate
            ));
        }
        if m.bank.max_duration_s > 0.0 && wav.duration_s() > m.bank.max_duration_s {
            problems.push(format!(
                "'{}': {:.2}s exceeds max duration {}s",
                s.id,
                wav.duration_s(),
                m.bank.max_duration_s
            ));
        }
        inputs.push(PackInput {
            name: s.id.clone(),
            wav,
            volume_db: s.volume_db,
            looping: s.looping,
        });
    }
    if !problems.is_empty() {
        for p in &problems {
            println!("FAIL: {p}");
        }
        return Ok(false);
    }
    let (bytes, entries) = bank::pack(&inputs, m.bank.format, m.bank.compress && !no_compress)?;
    write_file(output, &bytes)?;
    let raw: u64 = entries.iter().map(|e| e.raw_size as u64).sum();
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "bank": m.bank.name, "output": output.display().to_string(),
                "bytes": bytes.len(), "raw_bytes": raw, "entries": entries,
            }))?
        );
    } else {
        println!(
            "packed {} sounds into {} ({} bytes, raw audio {} bytes)",
            entries.len(),
            output.display(),
            bytes.len(),
            raw
        );
    }
    Ok(true)
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Pack {
            manifest,
            output,
            no_compress,
            json,
        } => pack(&manifest, &output, no_compress, json),
        Cmd::Inspect { bank: path, json } => {
            let bytes = read_file(&path)?;
            let b = bank::parse(&bytes).with_context(|| path.display().to_string())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&b.entries)?);
            } else {
                println!(
                    "{:<28} {:>6} {:>3} {:>9} {:>9} {:>9} {:>4} {:>6}",
                    "id", "rate", "ch", "frames", "raw", "stored", "loop", "vol"
                );
                for e in &b.entries {
                    println!(
                        "{:<28} {:>6} {:>3} {:>9} {:>9} {:>9} {:>4} {:>6.1}",
                        e.name,
                        e.sample_rate,
                        e.channels,
                        e.frames,
                        e.raw_size,
                        e.stored_size,
                        if e.looping { "yes" } else { "no" },
                        e.volume_db
                    );
                }
            }
            Ok(true)
        }
        Cmd::Extract {
            bank: path,
            out_dir,
            id,
        } => {
            let bytes = read_file(&path)?;
            let b = bank::parse(&bytes)?;
            let selected: Vec<_> = match &id {
                Some(id) => vec![b
                    .find(id)
                    .with_context(|| format!("id '{id}' not in bank"))?],
                None => b.entries.iter().collect(),
            };
            // Decode + re-encode in parallel; files are written and reported in order,
            // stopping at the first failing entry exactly like a sequential loop.
            let encoded = par_map(&selected, |e| {
                b.wav(e).map(|w| {
                    let fmt = if e.codec == 1 {
                        SampleFormat::Float32
                    } else {
                        SampleFormat::Pcm16
                    };
                    w.to_bytes(fmt)
                })
            });
            for (e, wav_bytes) in selected.iter().zip(encoded) {
                let wav_bytes = wav_bytes?;
                let out = out_dir.join(format!("{}.wav", safe_name(&e.name)));
                write_file(&out, &wav_bytes)?;
                println!("extracted {} -> {}", e.name, out.display());
            }
            Ok(true)
        }
        Cmd::Verify { bank: path, json } => {
            let bytes = read_file(&path)?;
            let problems = match bank::parse(&bytes) {
                Ok(b) => b.verify(),
                Err(e) => vec![e.to_string()],
            };
            let ok = problems.is_empty();
            if json {
                println!(
                    "{}",
                    serde_json::json!({"bank": path.display().to_string(), "ok": ok, "problems": problems})
                );
            } else if ok {
                println!("{}: OK", path.display());
            } else {
                for p in &problems {
                    println!("FAIL: {p}");
                }
            }
            Ok(ok)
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
