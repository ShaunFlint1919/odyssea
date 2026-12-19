//! vfx-gradient: bake colour gradients and float curves into LUTs (PNG +
//! JSON) and check gamut, value ranges and monotonicity.

use anyhow::Result;
use clap::Parser;
use gdt_vfx::error::{load_toml, write_file};
use gdt_vfx::gradient::{bake_all, gradients_rgba8, GradientFile};
use gdt_vfx::img::save_rgba;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "vfx-gradient",
    version,
    about = "Bake gradients/curves to LUT PNG/JSON and check gamut & monotonicity"
)]
struct Cli {
    /// Gradient file (TOML with [[gradient]] / [[curve]]).
    input: PathBuf,
    /// LUT PNG (one strip per gradient).
    #[arg(long)]
    png: Option<PathBuf>,
    /// Pixel height of each gradient strip.
    #[arg(long, default_value_t = 4)]
    row_height: u32,
    /// JSON with every baked sample.
    #[arg(long)]
    lut_json: Option<PathBuf>,
    /// Override the file's lut_width.
    #[arg(long)]
    width: Option<u32>,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    match run_cli(Cli::parse()) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("vfx-gradient: error: {e:#}");
            ExitCode::from(gdt_vfx::EXIT_USAGE)
        }
    }
}

fn run_cli(cli: Cli) -> Result<u8> {
    let mut file: GradientFile = load_toml(&cli.input)?;
    if let Some(w) = cli.width {
        file.lut_width = w;
    }
    anyhow::ensure!(
        file.lut_width >= 2 && file.lut_width <= 8192,
        "lut_width must be 2..=8192"
    );
    anyhow::ensure!(
        !file.gradients.is_empty() || !file.curves.is_empty(),
        "no [[gradient]] or [[curve]] defined"
    );
    let (baked, issues) = bake_all(&file)?;
    if let Some(p) = &cli.png {
        anyhow::ensure!(
            !baked.gradients.is_empty(),
            "--png needs at least one gradient"
        );
        let (w, h, px) = gradients_rgba8(&baked, cli.row_height.max(1));
        save_rgba(p, w, h, &px)?;
    }
    if let Some(p) = &cli.lut_json {
        write_file(p, serde_json::to_string(&baked)?.as_bytes())?;
    }
    let pass = issues.is_empty();
    if cli.json {
        let names: Vec<&str> = baked
            .gradients
            .iter()
            .map(|g| g.0.as_str())
            .chain(baked.curves.iter().map(|c| c.0.as_str()))
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({ "baked": names, "lut_width": file.lut_width, "issues": issues, "pass": pass })
            )?
        );
    } else {
        println!(
            "baked {} gradients, {} curves at {} samples",
            baked.gradients.len(),
            baked.curves.len(),
            file.lut_width
        );
        for i in &issues {
            println!("FAIL [{}] {}: {}", i.rule, i.name, i.message);
        }
        println!("{}", if pass { "PASS" } else { "FAIL" });
    }
    Ok(if pass {
        gdt_vfx::EXIT_OK
    } else {
        gdt_vfx::EXIT_CHECK_FAILED
    })
}
