//! Generate a mip chain from a PNG and report GPU memory per format.

use anyhow::Context;
use clap::Parser;
use gdt_graphics::common::{finish, load_png, save_png};
use gdt_graphics::mipgen::{
    alpha_coverage, chain_bytes, find_format, generate, memory_table, Filter, MipOptions,
};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Build an sRGB-correct mip chain from a PNG and report memory per GPU format",
    long_about = "Downsamples in linear light with premultiplied alpha using a box or Kaiser-windowed \
sinc filter, optionally preserving alpha-test coverage, writes <stem>_mip<N>.png files and prints \
RGBA8 / RGBA16F / BC1 / BC3 / BC7 / ASTC memory estimates.\n\n\
Exit codes: 0 ok, 1 check failed (--require-pow2 or --budget-kb exceeded), 2 usage/IO error."
)]
struct Cli {
    /// Input PNG.
    input: PathBuf,
    /// Output directory for mip levels (omit to only report).
    #[arg(short, long)]
    out_dir: Option<PathBuf>,
    #[arg(long, value_enum, default_value = "kaiser")]
    filter: Filter,
    /// Treat the texture as linear data (normal maps, masks) instead of sRGB colour.
    #[arg(long)]
    linear: bool,
    /// Preserve alpha-test coverage at this cutoff (e.g. 0.5 for foliage).
    #[arg(long)]
    coverage: Option<f32>,
    /// Fail if either dimension is not a power of two.
    #[arg(long)]
    require_pow2: bool,
    /// Format used for the --budget-kb check.
    #[arg(long, default_value = "BC7")]
    format: String,
    /// Fail if the full chain in --format exceeds this many KiB.
    #[arg(long)]
    budget_kb: Option<u64>,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let img = load_png(&cli.input)?;
    let fmt = find_format(&cli.format).with_context(|| format!("unknown format {}", cli.format))?;
    let opt = MipOptions {
        filter: cli.filter,
        srgb: !cli.linear,
        coverage_cutoff: cli.coverage,
        ..Default::default()
    };
    let chain = generate(&img, &opt)?;
    let mut problems = Vec::new();
    if cli.require_pow2 && !(img.width.is_power_of_two() && img.height.is_power_of_two()) {
        problems.push(format!(
            "{}x{} is not a power of two",
            img.width, img.height
        ));
    }
    let bytes = chain_bytes(&fmt, img.width, img.height, true);
    if let Some(b) = cli.budget_kb {
        if bytes > b * 1024 {
            problems.push(format!(
                "{} chain is {} KiB, budget {} KiB",
                fmt.name,
                bytes.div_ceil(1024),
                b
            ));
        }
    }
    let mut files = Vec::new();
    if let Some(dir) = &cli.out_dir {
        let stem = cli
            .input
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("tex");
        for (i, level) in chain.iter().enumerate() {
            let p = dir.join(format!("{stem}_mip{i}.png"));
            save_png(&p, level)?;
            files.push(p.display().to_string());
        }
    }
    let table = memory_table(img.width, img.height);
    if cli.json {
        let v = serde_json::json!({
            "width": img.width, "height": img.height, "levels": chain.len(),
            "filter": cli.filter, "files": files, "memory": table, "problems": problems,
        });
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        println!(
            "{}: {}x{}, {} mip levels ({:?} filter)",
            cli.input.display(),
            img.width,
            img.height,
            chain.len(),
            cli.filter
        );
        for (i, l) in chain.iter().enumerate() {
            match cli.coverage {
                Some(c) => println!(
                    "  mip{i:<2} {}x{}  alpha-test coverage {:.1}%",
                    l.width,
                    l.height,
                    alpha_coverage(l, c) * 100.0
                ),
                None => println!("  mip{i:<2} {}x{}", l.width, l.height),
            }
        }
        println!("  {:<8} {:>12} {:>12}", "format", "level0 KiB", "chain KiB");
        for r in &table {
            println!(
                "  {:<8} {:>12.1} {:>12.1}",
                r.format,
                r.level0_bytes as f64 / 1024.0,
                r.chain_bytes as f64 / 1024.0
            );
        }
        for f in &files {
            println!("  wrote {f}");
        }
        for p in &problems {
            println!("  FAIL: {p}");
        }
    }
    Ok(problems.is_empty())
}
