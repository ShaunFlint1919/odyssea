//! anim-tween: easing curves -> LUTs and plots.

use clap::{Parser, Subcommand, ValueEnum};
use gdt_animation::common::{load_structured, to_json_pretty, write_text};
use gdt_animation::tween::{self, Easing, Lut};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "anim-tween",
    version,
    about = "Easing library (Penner set, cubic-bezier, spring, steps): bake LUTs (JSON/CSV), verify LUTs, plot as ASCII or SVG"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Json,
    Csv,
}

#[derive(Subcommand)]
enum Cmd {
    /// List easing names.
    List,
    /// Bake an easing into a lookup table.
    Bake {
        easing: String,
        #[arg(long, default_value_t = 64)]
        samples: usize,
        #[arg(long, value_enum, default_value_t = Format::Json)]
        format: Format,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Plot an easing (ASCII to stdout, or SVG with --svg).
    Plot {
        easing: String,
        #[arg(long, default_value_t = 60)]
        width: usize,
        #[arg(long, default_value_t = 16)]
        height: usize,
        #[arg(long)]
        svg: Option<PathBuf>,
    },
    /// Recompute a baked JSON LUT; exit 1 if any sample deviates > tolerance.
    Verify {
        lut: PathBuf,
        #[arg(long, default_value_t = 1e-4)]
        tolerance: f64,
    },
}

fn run(cli: Cli) -> anyhow::Result<u8> {
    match cli.cmd {
        Cmd::List => {
            for n in tween::names() {
                println!("{n}");
            }
            Ok(0)
        }
        Cmd::Bake {
            easing,
            samples,
            format,
            output,
        } => {
            let e = Easing::parse(&easing)?;
            let lut = tween::bake(&easing, &e, samples);
            let st = tween::stats(&lut);
            let text = match format {
                Format::Json => to_json_pretty(&lut),
                Format::Csv => tween::to_csv(&lut),
            };
            match output {
                Some(o) => {
                    write_text(&o, &text)?;
                    println!(
                        "wrote {} ({} samples, range [{:.4}, {:.4}], overshoot={}, monotonic={})",
                        o.display(),
                        lut.samples.len(),
                        st.min,
                        st.max,
                        st.overshoot,
                        st.monotonic
                    );
                }
                None => print!("{text}"),
            }
            Ok(0)
        }
        Cmd::Plot {
            easing,
            width,
            height,
            svg,
        } => {
            let e = Easing::parse(&easing)?;
            match svg {
                Some(p) => {
                    write_text(&p, &tween::svg_plot(&easing, &e, 320.0))?;
                    println!("wrote {}", p.display());
                }
                None => {
                    println!("{easing}");
                    print!("{}", tween::ascii_plot(&e, width, height));
                }
            }
            Ok(0)
        }
        Cmd::Verify { lut, tolerance } => {
            let l: Lut = load_structured(&lut)?;
            let (err, at) = tween::verify(&l)?;
            let ok = err <= tolerance;
            println!(
                "{}: '{}' {} samples, max deviation {:.3e} at t={:.4} -> {}",
                lut.display(),
                l.easing,
                l.samples.len(),
                err,
                at,
                if ok { "OK" } else { "MISMATCH" }
            );
            Ok(if ok { 0 } else { 1 })
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(c) => ExitCode::from(c),
        Err(e) => {
            eprintln!("anim-tween: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
