//! ui-contrast: WCAG contrast and color-vision-deficiency checks.
use anyhow::Context;
use clap::{Parser, Subcommand};
use gdt_ui::common::{load_json, load_toml, report, run_main, EXIT_OK};
use gdt_ui::contrast::{
    check_theme, contrast_ratio, simulate, simulate_image, Cvd, Level, Rgba, Theme,
};
use std::path::{Path, PathBuf};

/// WCAG 2.x contrast checker for theme color pairs, plus protanopia /
/// deuteranopia / tritanopia / achromatopsia simulation of palettes and PNGs.
#[derive(Parser)]
#[command(name = "ui-contrast", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Check a theme (TOML or JSON): pairs must meet the level, distinct groups
    /// must stay distinguishable under every CVD type
    Check {
        theme: PathBuf,
        #[arg(long, value_enum, default_value_t = Level::AA)]
        level: Level,
        #[arg(long)]
        json: bool,
    },
    /// Contrast ratio of two colors
    Ratio { fg: String, bg: String },
    /// Print the theme palette as seen with each CVD type
    Palette { theme: PathBuf },
    /// Simulate a CVD type on a PNG screenshot
    Simulate {
        input: PathBuf,
        #[arg(long = "type", value_enum)]
        cvd: Vec<Cvd>,
        /// Output directory (one PNG per type)
        #[arg(short, long)]
        out: PathBuf,
    },
}

fn load_theme(p: &Path) -> anyhow::Result<Theme> {
    Ok(if p.extension().and_then(|e| e.to_str()) == Some("json") {
        load_json(p)?
    } else {
        load_toml(p)?
    })
}

fn main() {
    run_main(|| match Cli::parse().cmd {
        Cmd::Check { theme, level, json } => {
            let t = load_theme(&theme)?;
            let (results, issues) = check_theme(&t, level)?;
            if !json {
                for r in &results {
                    println!(
                        "{} {:<28} {:>6.2}:1 (need {}:1)",
                        if r.pass { "pass" } else { "FAIL" },
                        r.name,
                        r.ratio,
                        r.required
                    );
                }
            }
            Ok(report("ui-contrast", &issues, json, false))
        }
        Cmd::Ratio { fg, bg } => {
            let (f, b) = (Rgba::parse(&fg)?, Rgba::parse(&bg)?);
            let r = contrast_ratio(f.over(b), b);
            println!(
                "{r:.2}:1  AA normal {}  AA large {}  AAA normal {}",
                if r >= 4.5 { "pass" } else { "fail" },
                if r >= 3.0 { "pass" } else { "fail" },
                if r >= 7.0 { "pass" } else { "fail" }
            );
            Ok(EXIT_OK)
        }
        Cmd::Palette { theme } => {
            let t = load_theme(&theme)?;
            println!(
                "{:<20} {:<8} {:<8} {:<8} {:<8} {:<8}",
                "color", "normal", "protan", "deutan", "tritan", "achrom"
            );
            for (name, raw) in &t.colors {
                let c = Rgba::parse(raw)?;
                let sims: Vec<String> = Cvd::ALL.iter().map(|v| simulate(c, *v).hex()).collect();
                println!("{name:<20} {:<8} {}", c.hex(), sims.join(" "));
            }
            Ok(EXIT_OK)
        }
        Cmd::Simulate { input, cvd, out } => {
            let img = image::open(&input)
                .with_context(|| input.display().to_string())?
                .into_rgba8();
            std::fs::create_dir_all(&out).with_context(|| out.display().to_string())?;
            let types = if cvd.is_empty() {
                Cvd::ALL.to_vec()
            } else {
                cvd
            };
            let stem = input
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("image");
            // Simulate + PNG-encode every type in parallel (scoped threads); files are
            // written and reported in order, stopping at the first error as before.
            let encoded: Vec<image::ImageResult<Vec<u8>>> = std::thread::scope(|s| {
                let handles: Vec<_> = types
                    .iter()
                    .map(|&t| {
                        let img = &img;
                        s.spawn(move || {
                            let mut copy = img.clone();
                            simulate_image(&mut copy, t);
                            let mut png = std::io::Cursor::new(Vec::new());
                            copy.write_to(&mut png, image::ImageFormat::Png)
                                .map(|_| png.into_inner())
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|h| h.join().expect("simulation thread panicked"))
                    .collect()
            });
            for (t, png) in types.iter().zip(encoded) {
                let p = out.join(format!("{stem}.{}.png", t.name()));
                let bytes = png.with_context(|| p.display().to_string())?;
                std::fs::write(&p, bytes).with_context(|| p.display().to_string())?;
                println!("wrote {}", p.display());
            }
            Ok(EXIT_OK)
        }
    })
}
