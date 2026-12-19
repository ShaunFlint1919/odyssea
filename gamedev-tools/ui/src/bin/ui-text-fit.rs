//! ui-text-fit: check localized text against widget boxes.
use anyhow::Context;
use clap::Parser;
use gdt_ui::common::{load_json, load_table, read_bytes, run_main, EXIT_FAIL, EXIT_OK};
use gdt_ui::font::Font;
use gdt_ui::text_fit::{check_all, Layout, Metrics};
use std::path::PathBuf;

/// Wrap every localized string into its widget box using real glyph advances
/// (from a TTF/OTF hmtx table or a JSON metrics file) and flag overflow.
/// Widgets with `min_font_size` are auto-fit by shrinking.
#[derive(Parser)]
#[command(name = "ui-text-fit", version)]
struct Cli {
    /// Layout JSON: { default_font_size, samples, widgets: [...] }
    #[arg(long)]
    layout: PathBuf,
    /// Font file providing advance widths
    #[arg(long, conflicts_with = "metrics", required_unless_present = "metrics")]
    font: Option<PathBuf>,
    /// JSON advance-width table
    #[arg(long)]
    metrics: Option<PathBuf>,
    /// String tables: lang=path or path (language from file stem)
    #[arg(required = true)]
    tables: Vec<String>,
    /// Also list widgets that fit
    #[arg(long, short)]
    verbose: bool,
    #[arg(long)]
    json: bool,
}

fn main() {
    run_main(|| {
        let cli = Cli::parse();
        let layout: Layout = load_json(&cli.layout)?;
        let metrics = match (&cli.font, &cli.metrics) {
            (Some(f), _) => Metrics::from_font(
                &Font::parse(&read_bytes(f)?).with_context(|| f.display().to_string())?,
            ),
            (None, Some(m)) => load_json(m)?,
            (None, None) => anyhow::bail!("--font or --metrics is required"),
        };
        let mut tables = Vec::new();
        for t in &cli.tables {
            let (lang, path) = match t.split_once('=') {
                Some((l, p)) => (l.to_string(), PathBuf::from(p)),
                None => {
                    let p = PathBuf::from(t);
                    (
                        p.file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("?")
                            .to_string(),
                        p,
                    )
                }
            };
            tables.push((lang, load_table(&path)?));
        }
        let results = check_all(&layout, &tables, &metrics);
        let failed = results.iter().filter(|r| !r.fits).count();
        if cli.json {
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &serde_json::json!({"ok": failed == 0, "overflows": failed, "results": results})
                )?
            );
        } else {
            for r in &results {
                if !r.fits {
                    println!(
                        "OVERFLOW {}:{} [{}] @{}px: {} | {}",
                        r.lang,
                        r.widget,
                        r.key,
                        r.font_size,
                        r.reason.as_deref().unwrap_or(""),
                        r.lines.join(" / ")
                    );
                } else if r.shrunk {
                    println!(
                        "shrunk   {}:{} [{}] to {}px",
                        r.lang, r.widget, r.key, r.font_size
                    );
                } else if cli.verbose {
                    println!(
                        "fits     {}:{} [{}] {} line(s)",
                        r.lang,
                        r.widget,
                        r.key,
                        r.lines.len()
                    );
                }
            }
            println!(
                "ui-text-fit: {} ({} checked, {} overflow(s))",
                if failed == 0 { "OK" } else { "FAIL" },
                results.len(),
                failed
            );
        }
        Ok(if failed == 0 { EXIT_OK } else { EXIT_FAIL })
    })
}
