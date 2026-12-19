//! Chip-style SFX tables: validate, render to WAV, export compact data.

use clap::Parser;
use gdt_retro::common::{emit, finish, read_text, write_bytes, write_text, write_wav};
use gdt_retro::sfx::{export_asm, export_bin, load, render, validate};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Validate chip-style SFX tables (per-frame pitch/volume/duty envelopes), render WAVs and export packed data",
    long_about = "Reads a TOML table of effects. Validation covers ranges, frame and byte budgets, duplicate names \
and clicks (not ending silent). --wav-dir renders every effect; --bin and --asm export the RLE-packed table.\n\n\
Exit codes: 0 valid, 1 validation errors, 2 usage/IO/parse error."
)]
struct Cli {
    table: PathBuf,
    /// Render each effect to <dir>/<name>.wav.
    #[arg(long)]
    wav_dir: Option<PathBuf>,
    /// Export the packed binary table.
    #[arg(long)]
    bin: Option<PathBuf>,
    /// Export a generic assembler `.byte` listing.
    #[arg(long)]
    asm: Option<PathBuf>,
    #[arg(long, default_value_t = 22050)]
    rate: u32,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    finish(real(Cli::parse()))
}

fn real(cli: Cli) -> anyhow::Result<bool> {
    anyhow::ensure!(
        (4000..=96000).contains(&cli.rate),
        "rate must be 4000..=96000"
    );
    let t = load(&read_text(&cli.table)?, &cli.table.display().to_string())?;
    let issues = validate(&t);
    let ok = !issues.iter().any(|i| i.error);
    let bin = export_bin(&t);
    if ok {
        if let Some(d) = &cli.wav_dir {
            for (i, s) in t.sfx.iter().enumerate() {
                let w = render(
                    s,
                    cli.rate,
                    t.limits.frame_rate,
                    cli.seed.wrapping_add(i as u64),
                );
                write_wav(&d.join(format!("{}.wav", s.name)), &w, cli.rate)?;
            }
        }
        if let Some(p) = &cli.bin {
            write_bytes(p, &bin)?;
        }
        if let Some(p) = &cli.asm {
            write_text(p, &export_asm(&t))?;
        }
    }
    let rows: Vec<_> = t
        .sfx
        .iter()
        .map(|s| {
            serde_json::json!({"name": s.name, "wave": s.wave, "frames": s.len(),
            "ms": s.len() as f32 * 1000.0 / t.limits.frame_rate as f32})
        })
        .collect();
    let v = serde_json::json!({"effects": rows, "table_bytes": bin.len(),
        "budget": t.limits.max_table_bytes, "issues": issues, "ok": ok});
    emit(cli.json, &v, || {
        let mut s = String::new();
        for x in &t.sfx {
            s.push_str(&format!(
                "{:<12} {:<8} {:>3} frames ({:>4.0} ms)\n",
                x.name,
                format!("{:?}", x.wave).to_lowercase(),
                x.len(),
                x.len() as f32 * 1000.0 / t.limits.frame_rate as f32
            ));
        }
        s.push_str(&format!(
            "table: {} bytes (budget {})\n",
            bin.len(),
            t.limits.max_table_bytes
        ));
        for i in &issues {
            s.push_str(&format!(
                "{}: {}: {}\n",
                if i.error { "error" } else { "warning" },
                i.sfx,
                i.msg
            ));
        }
        s.push_str(if ok { "OK\n" } else { "FAIL\n" });
        s
    });
    Ok(ok)
}
