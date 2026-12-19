//! anim-retarget-check: validate bone-mapping files between skeletons.

use anyhow::Context;
use clap::Parser;
use gdt_animation::common::{load_structured, to_json_pretty};
use gdt_animation::retarget::{self, MappingFile};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "anim-retarget-check",
    version,
    about = "Validate a bone map (TOML/JSON) between two skeletons: unknown/duplicate/missing mappings, hierarchy-order mismatches, L/R swaps, scale-ratio outliers"
)]
struct Cli {
    /// Mapping file; skeleton paths inside resolve relative to it.
    mapping: PathBuf,
    #[arg(long)]
    strict: bool,
    /// Print every mapped segment with its scale ratio.
    #[arg(long)]
    segments: bool,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<u8> {
    let m: MappingFile = load_structured(&cli.mapping)?;
    let base = cli.mapping.parent().map(PathBuf::from).unwrap_or_default();
    let src = retarget::load_skeleton(&base.join(&m.source)).context("loading source skeleton")?;
    let tgt = retarget::load_skeleton(&base.join(&m.target)).context("loading target skeleton")?;
    let rep = retarget::check(&m, &src, &tgt);
    if cli.json {
        println!("{}", to_json_pretty(&rep));
    } else {
        println!(
            "{}: {} -> {}: {} mapped ({} source / {} target bones), median scale {:.4}",
            cli.mapping.display(),
            m.source,
            m.target,
            rep.mapped,
            rep.source_bones,
            rep.target_bones,
            rep.median_scale
        );
        if cli.segments {
            for s in &rep.segments {
                println!(
                    "  {:<14} -> {:<14} {:>8.3} -> {:>8.3}  x{:.4}",
                    s.source, s.target, s.source_length, s.target_length, s.ratio
                );
            }
        }
        print!("{}", rep.report.render());
    }
    Ok(rep.report.exit_code(cli.strict))
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(c) => ExitCode::from(c),
        Err(e) => {
            eprintln!("anim-retarget-check: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
