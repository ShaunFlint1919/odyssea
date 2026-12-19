//! story-curves: XP/level and stat curve designer.

use clap::{Parser, ValueEnum};
use gdt_narrative::common::{
    check_exit, parse_toml, print_diags, read_text, run_main, table, write_output,
};
use gdt_narrative::curves::{evaluate, to_csv, CurveFile};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Table,
    Csv,
    Json,
}

/// Evaluate polynomial / exponential / piecewise curves from TOML into level
/// tables with time-to-level (XP-per-hour model).
///
/// Fails when a curve is not monotonic, not smooth (delta ratio outside
/// max_delta_ratio), or exceeds max_total_hours.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Curve definitions ([[curve]] tables and an optional [model]).
    input: PathBuf,
    /// Only this curve.
    #[arg(long)]
    curve: Option<String>,
    #[arg(long, value_enum, default_value_t = Format::Table)]
    format: Format,
    /// Shorthand for --format json.
    #[arg(long)]
    json: bool,
    #[arg(short, long)]
    output: Option<PathBuf>,
}

fn main() -> ExitCode {
    run_main(|| {
        let cli = Cli::parse();
        let file = cli.input.display().to_string();
        let text = read_text(&cli.input)?;
        let cf: CurveFile = parse_toml(&text, &file)?;
        let defs: Vec<_> = cf
            .curves
            .iter()
            .filter(|c| cli.curve.as_ref().is_none_or(|n| *n == c.name))
            .collect();
        if defs.is_empty() {
            anyhow::bail!("no matching curves in {file}");
        }
        let mut diags = Vec::new();
        let mut tables = Vec::new();
        for def in defs {
            let (t, d) = evaluate(def, &cf.model, &file, &text);
            diags.extend(d);
            tables.push(t);
        }
        let format = if cli.json { Format::Json } else { cli.format };
        let out = match format {
            Format::Json => {
                serde_json::to_string_pretty(
                    &serde_json::json!({ "curves": tables, "diagnostics": diags }),
                )? + "\n"
            }
            Format::Csv => tables.iter().map(to_csv).collect::<Vec<_>>().join(""),
            Format::Table => {
                let mut s = String::new();
                for t in &tables {
                    s += &format!("== {}\n", t.name);
                    let f = |o: Option<f64>| o.map_or("-".into(), |v| format!("{v:.2}"));
                    let rows: Vec<Vec<String>> = t
                        .rows
                        .iter()
                        .map(|r| {
                            vec![
                                r.level.to_string(),
                                format!("{}", r.value),
                                format!("{}", r.delta),
                                f(r.hours),
                                f(r.total_hours),
                            ]
                        })
                        .collect();
                    s += &table(&["level", "value", "delta", "hours", "total h"], &rows);
                    s.push('\n');
                }
                s
            }
        };
        if !matches!(format, Format::Json) {
            print_diags(&diags);
        }
        write_output(cli.output.as_deref(), &out)?;
        Ok(check_exit(&diags))
    })
}
