//! scr-csv2data: convert designer CSV sheets into typed JSON tables (and an
//! optional compact binary container) using the gameplay data schema.

use anyhow::{Context, Result};
use clap::Parser;
use gdt_scripting::cli::{self};
use gdt_scripting::csvdata::{convert, decode_binary, encode_binary, parse_csv};
use gdt_scripting::diag::Diagnostic;
use gdt_scripting::schema::{load_dir, validate, LoadedTable, Schema};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "scr-csv2data",
    about = "Convert designer CSV sheets to typed JSON/binary tables"
)]
struct Cli {
    /// CSV sheets; the file stem names the schema table (items.csv -> items).
    #[arg(required = true)]
    sheets: Vec<PathBuf>,
    #[arg(long)]
    schema: PathBuf,
    /// Directory for <table>.json outputs.
    #[arg(long)]
    out_dir: Option<PathBuf>,
    /// Also write all tables into one binary GDTB container.
    #[arg(long)]
    binary: Option<PathBuf>,
    /// Write extracted localization strings (key -> text) here.
    #[arg(long)]
    loc_out: Option<PathBuf>,
    /// Existing data directory providing tables referenced but not converted.
    #[arg(long)]
    data: Option<PathBuf>,
    /// Separator for list cells.
    #[arg(long, default_value_t = '|')]
    list_sep: char,
    #[arg(long)]
    json: bool,
}

fn main() {
    cli::run_main(real_main)
}

fn real_main() -> Result<i32> {
    let cli = Cli::parse();
    let schema = Schema::load(&cli.schema)?;
    let mut diags: Vec<Diagnostic> = Vec::new();
    let mut tables: BTreeMap<String, LoadedTable> = BTreeMap::new();
    let mut loc = BTreeMap::new();
    let mut bad_lines: BTreeMap<String, Vec<u32>> = BTreeMap::new();
    if let Some(d) = &cli.data {
        let (existing, _) = load_dir(&schema, d);
        tables.extend(existing);
    }
    let mut converted_files = Vec::new();
    for path in &cli.sheets {
        let file = path.display().to_string();
        let table = path
            .file_stem()
            .and_then(|s| s.to_str())
            .context("sheet file needs a name")?
            .to_string();
        let src = cli::read(path)?;
        let rows = match parse_csv(&src) {
            Ok(r) => r,
            Err((l, c, m)) => {
                diags.push(Diagnostic::error(&file, l, c, "csv", m));
                continue;
            }
        };
        let conv = convert(&schema, &table, &file, &rows, cli.list_sep);
        diags.extend(conv.diags);
        loc.extend(conv.loc);
        bad_lines.insert(file.clone(), conv.bad_lines);
        converted_files.push(file.clone());
        tables.insert(
            table,
            LoadedTable {
                file,
                rows: conv.rows,
                positions: conv.lines.iter().map(|&l| (l, 1)).collect(),
            },
        );
    }
    // Ranges, duplicate keys and cross-table references via the validator.
    let (more, stats) = validate(&schema, &tables, None);
    for d in more {
        if !converted_files.contains(&d.file) {
            continue;
        }
        let dup =
            d.code == "required" && bad_lines.get(&d.file).is_some_and(|b| b.contains(&d.line));
        if !dup {
            diags.push(d);
        }
    }
    diags.sort_by(|a, b| (&a.file, a.line, a.col).cmp(&(&b.file, b.line, b.col)));
    let outputs: BTreeMap<String, Vec<serde_json::Value>> = tables
        .iter()
        .filter(|(_, t)| converted_files.contains(&t.file))
        .map(|(n, t)| (n.clone(), t.rows.clone()))
        .collect();
    let mut written = Vec::new();
    if diags.is_empty() {
        if let Some(dir) = &cli.out_dir {
            for (name, rows) in &outputs {
                let p = dir.join(format!("{name}.json"));
                cli::write(&p, serde_json::to_string_pretty(rows)?.as_bytes())?;
                written.push(p.display().to_string());
            }
        }
        if let Some(p) = &cli.binary {
            let bin = encode_binary(&outputs);
            let back = decode_binary(&bin).map_err(anyhow::Error::msg)?;
            anyhow::ensure!(back.len() == outputs.len(), "binary round-trip mismatch");
            cli::write(p, &bin)?;
            written.push(format!("{} ({} bytes)", p.display(), bin.len()));
        }
        if let Some(p) = &cli.loc_out {
            cli::write(p, serde_json::to_string_pretty(&loc)?.as_bytes())?;
            written.push(p.display().to_string());
        }
    }
    if cli.json {
        cli::print_json(&json!({
            "tables": outputs.iter().map(|(n, r)| json!({"table": n, "rows": r.len()})).collect::<Vec<_>>(),
            "loc_strings": loc.len(), "refs_checked": stats.refs_checked,
            "written": written, "diagnostics": diags,
        }));
    } else {
        cli::print_diags(&diags, false);
        for (n, r) in &outputs {
            println!("{n}: {} row(s)", r.len());
        }
        for w in &written {
            println!("wrote {w}");
        }
        if !diags.is_empty() {
            println!("{} problem(s); nothing written", diags.len());
        }
    }
    Ok(cli::diag_exit(&diags, false))
}
