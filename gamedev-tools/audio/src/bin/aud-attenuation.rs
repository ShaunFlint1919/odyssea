use anyhow::Result;
use clap::Parser;
use gdt_audio::attenuation::{self, Config};
use gdt_audio::common::{fmt_db, lin_to_db, read_toml, write_file};
use std::path::PathBuf;
use std::process::ExitCode;

/// Design and sample 3D distance-attenuation curves (inverse, inverse-square, linear, log,
/// custom points), check them and estimate audible voices against a voice budget.
///
/// Exits 1 on invalid curves (bad ranges, rising custom gains), unknown curve references, or
/// when the expected number of audible voices exceeds `voice_budget`.
#[derive(Parser, Debug)]
#[command(name = "aud-attenuation", version)]
struct Cli {
    config: PathBuf,
    /// Write one lookup table per curve into this folder.
    #[arg(long)]
    lut_dir: Option<PathBuf>,
    /// Number of LUT samples from 0 to max distance.
    #[arg(long, default_value_t = 128)]
    samples: usize,
    #[arg(long, value_enum, default_value = "json")]
    lut_format: LutFormat,
    /// Print an ASCII plot of every curve.
    #[arg(long)]
    plot: bool,
    #[arg(long)]
    json: bool,
}

#[derive(clap::ValueEnum, Clone, Copy, Debug)]
enum LutFormat {
    Json,
    Csv,
    /// Little-endian f32 gains only (distance implied by index).
    Bin,
}

fn run(cli: Cli) -> Result<bool> {
    let cfg: Config = read_toml(&cli.config)?;
    let rep = attenuation::analyze(&cfg);
    if let Some(dir) = &cli.lut_dir {
        for c in &cfg.curves {
            let lut = c.lut(cli.samples);
            let (ext, bytes) = match cli.lut_format {
                LutFormat::Json => (
                    "json",
                    serde_json::to_vec_pretty(&serde_json::json!({
                        "curve": c, "samples": lut.len(),
                        "distance": lut.iter().map(|p| p.0).collect::<Vec<_>>(),
                        "gain": lut.iter().map(|p| p.1).collect::<Vec<_>>(),
                    }))?,
                ),
                LutFormat::Csv => (
                    "csv",
                    std::iter::once("distance_m,gain,gain_db\n".to_string())
                        .chain(
                            lut.iter()
                                .map(|(d, g)| format!("{d:.4},{g:.6},{}\n", fmt_db(lin_to_db(*g)))),
                        )
                        .collect::<String>()
                        .into_bytes(),
                ),
                LutFormat::Bin => (
                    "bin",
                    lut.iter()
                        .flat_map(|(_, g)| (*g as f32).to_le_bytes())
                        .collect(),
                ),
            };
            write_file(&dir.join(format!("{}.{ext}", c.name)), &bytes)?;
        }
    }
    let ok = rep.ok();
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({"ok": ok, "report": rep}))?
        );
        return Ok(ok);
    }
    if cli.plot {
        for c in &cfg.curves {
            println!(
                "{} ({:?}, {}..{} m)",
                c.name, c.model, c.min_distance, c.max_distance
            );
            for (d, g) in c.lut(16) {
                let bar = "#".repeat((g * 50.0).round() as usize);
                println!("  {d:>8.1} m {:>7} dB |{bar}", fmt_db(lin_to_db(g)));
            }
        }
    }
    println!("{:<24} {:>12} {:>10}", "emitter", "radius (m)", "voices");
    for e in &rep.emitters {
        println!(
            "{:<24} {:>12.1} {:>10.1}",
            e.emitter, e.audible_radius_m, e.expected_voices
        );
    }
    println!(
        "total expected voices {:.1} / budget {}",
        rep.total_voices, rep.voice_budget
    );
    for (err, msg) in &rep.problems {
        println!("{} {msg}", if *err { "ERROR" } else { "warn " });
    }
    println!("{}", if ok { "OK" } else { "FAIL" });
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
