use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_audio::adpcm;
use gdt_audio::common::{fmt_db, read_file, write_file, SampleFormat, Wav};
use std::path::PathBuf;
use std::process::ExitCode;

/// IMA-ADPCM (WAV format 0x11) encoder/decoder with a quality report.
///
/// `roundtrip` exits 1 when the signal-to-noise ratio falls below --min-snr.
#[derive(Parser, Debug)]
#[command(name = "aud-adpcm", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// PCM/float WAV -> IMA-ADPCM WAV.
    Encode {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Block size in bytes (default: 256 * channels * max(1, rate/11025)).
        #[arg(long)]
        block_align: Option<u16>,
    },
    /// IMA-ADPCM WAV -> 16-bit PCM WAV.
    Decode {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Encode + decode in memory and report SNR / compression.
    Roundtrip {
        inputs: Vec<PathBuf>,
        #[arg(long)]
        block_align: Option<u16>,
        /// Minimum acceptable SNR in dB.
        #[arg(long, default_value_t = 20.0)]
        min_snr: f64,
        /// Write the decoded audio of the (single) input here.
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Encode {
            input,
            output,
            block_align,
        } => {
            let wav = Wav::load(&input)?;
            let bytes = adpcm::encode_wav(&wav, block_align)?;
            write_file(&output, &bytes)?;
            println!(
                "{} -> {} ({} frames, {} bytes, {:.2}:1 vs 16-bit)",
                input.display(),
                output.display(),
                wav.frames(),
                bytes.len(),
                (wav.samples.len() * 2) as f64 / bytes.len() as f64
            );
            Ok(true)
        }
        Cmd::Decode { input, output } => {
            let wav = adpcm::decode_wav(&read_file(&input)?)
                .with_context(|| input.display().to_string())?;
            wav.save(&output, SampleFormat::Pcm16)?;
            println!(
                "{} -> {} ({} frames, {} ch, {} Hz)",
                input.display(),
                output.display(),
                wav.frames(),
                wav.channels,
                wav.sample_rate
            );
            Ok(true)
        }
        Cmd::Roundtrip {
            inputs,
            block_align,
            min_snr,
            output,
            json,
        } => {
            anyhow::ensure!(!inputs.is_empty(), "no input files");
            anyhow::ensure!(
                output.is_none() || inputs.len() == 1,
                "--output needs exactly one input"
            );
            let mut ok = true;
            let mut rows = Vec::new();
            for f in &inputs {
                let wav = Wav::load(f)?;
                let bytes = adpcm::encode_wav(&wav, block_align)?;
                let dec = adpcm::decode_wav(&bytes)?;
                let q = adpcm::quality(&wav.samples, &dec.samples, bytes.len());
                let pass = q.snr_db >= min_snr;
                ok &= pass;
                if let Some(o) = &output {
                    dec.save(o, SampleFormat::Pcm16)?;
                }
                if !json {
                    println!(
                        "{:<40} SNR {:>7} dB  max err {:.5}  ratio {:.2}:1  {}",
                        f.display(),
                        fmt_db(q.snr_db),
                        q.max_abs_error,
                        q.compression_ratio,
                        if pass {
                            "OK".to_string()
                        } else {
                            format!("FAIL: SNR below {min_snr} dB")
                        }
                    );
                }
                rows.push(serde_json::json!({
                    "file": f.display().to_string(), "ok": pass,
                    "snr_db": gdt_audio::common::finite(q.snr_db),
                    "max_abs_error": q.max_abs_error, "compression_ratio": q.compression_ratio,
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
