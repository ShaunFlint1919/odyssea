//! Generate, apply and validate colour-grading 3D LUTs (.cube).

use clap::{Parser, Subcommand};
use gdt_graphics::common::{finish, load_png, read_text, save_png, write_text};
use gdt_graphics::lut::{apply, generate, inspect, parse_cube, to_cube, Grade};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Generate colour-grading 3D LUTs (.cube) from parameters, apply them to PNGs, or validate .cube files",
    long_about = "gen: grade parameters from a TOML file and/or flags (exposure, contrast, pivot, \
saturation, lift/gamma/gain, temperature/tint white balance via Bradford adaptation) -> .cube.\n\
apply: tetrahedral LUT lookup on every pixel of a PNG.\n\
check: validates header, entry count, finiteness and range of a .cube file.\n\n\
Exit codes: 0 ok, 1 check found an invalid LUT, 2 usage/IO/parse error."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate a .cube LUT.
    Gen {
        #[arg(short, long)]
        output: PathBuf,
        /// TOML file with grade parameters (flags override it).
        #[arg(long)]
        params: Option<PathBuf>,
        #[arg(long, default_value_t = 33)]
        size: usize,
        #[arg(long)]
        exposure: Option<f32>,
        #[arg(long)]
        contrast: Option<f32>,
        #[arg(long)]
        saturation: Option<f32>,
        #[arg(long)]
        temperature: Option<f32>,
        #[arg(long, allow_hyphen_values = true)]
        tint: Option<f32>,
        #[arg(long, default_value = "graded")]
        title: String,
    },
    /// Apply a .cube LUT to a PNG.
    Apply {
        lut: PathBuf,
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Validate a .cube file.
    Check {
        lut: PathBuf,
        /// Also fail if output values leave the domain.
        #[arg(long)]
        strict_range: bool,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    match cli.cmd {
        Cmd::Gen {
            output,
            params,
            size,
            exposure,
            contrast,
            saturation,
            temperature,
            tint,
            title,
        } => {
            let mut g: Grade = match &params {
                Some(p) => toml::from_str(&read_text(p)?)
                    .map_err(|e| anyhow::anyhow!("parse error in {}: {e}", p.display()))?,
                None => Grade::default(),
            };
            if let Some(v) = exposure {
                g.exposure = v;
            }
            if let Some(v) = contrast {
                g.contrast = v;
            }
            if let Some(v) = saturation {
                g.saturation = v;
            }
            if let Some(v) = temperature {
                g.temperature = v;
            }
            if let Some(v) = tint {
                g.tint = v;
            }
            let lut = generate(&g, size, &title)?;
            write_text(&output, &to_cube(&lut))?;
            let c = inspect(&lut);
            println!(
                "wrote {} ({}^3, max deviation from identity {:.4})",
                output.display(),
                size,
                c.max_identity_delta
            );
            Ok(true)
        }
        Cmd::Apply { lut, input, output } => {
            let l = parse_cube(&read_text(&lut)?, &lut.display().to_string())?;
            let mut img = load_png(&input)?;
            apply(&l, &mut img);
            save_png(&output, &img)?;
            println!(
                "applied {} ({}^3) to {} -> {}",
                lut.display(),
                l.size,
                input.display(),
                output.display()
            );
            Ok(true)
        }
        Cmd::Check {
            lut,
            strict_range,
            json,
        } => {
            let text = read_text(&lut)?;
            let (ok, report) = match parse_cube(&text, &lut.display().to_string()) {
                Ok(l) => {
                    let c = inspect(&l);
                    let ok = !strict_range || c.out_of_range == 0;
                    (
                        ok,
                        serde_json::json!({"valid": true, "ok": ok, "title": l.title, "info": c}),
                    )
                }
                Err(e) => (
                    false,
                    serde_json::json!({"valid": false, "ok": false, "error": e.to_string()}),
                ),
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else if let Some(e) = report.get("error") {
                println!("{}: FAIL: {}", lut.display(), e.as_str().unwrap_or(""));
            } else {
                let i = &report["info"];
                println!(
                    "{}: size {}, {} entries, {} values out of domain, max identity delta {:.4} -> {}",
                    lut.display(),
                    i["size"],
                    i["entries"],
                    i["out_of_range"],
                    i["max_identity_delta"].as_f64().unwrap_or(0.0),
                    if ok { "PASS" } else { "FAIL" }
                );
            }
            Ok(ok)
        }
    }
}
