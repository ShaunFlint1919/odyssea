//! scr-schema: validate a gameplay data directory against a TOML schema,
//! including cross-table reference and localization-key checks.

use anyhow::Result;
use clap::{Parser, Subcommand};
use gdt_scripting::cli::{self, EXIT_OK};
use gdt_scripting::schema::{load_dir, load_loc, validate, FieldType, Schema};
use serde_json::json;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "scr-schema",
    about = "Validate gameplay data tables against a compact TOML schema"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Validate every table in a data directory.
    Validate {
        #[arg(long)]
        schema: PathBuf,
        #[arg(long)]
        data: PathBuf,
        /// Localization string table (JSON object) to check loc keys against.
        #[arg(long)]
        loc: Option<PathBuf>,
        /// Treat warnings as failures.
        #[arg(long)]
        strict: bool,
    },
    /// Print a summary of the schema's tables and fields.
    Describe {
        #[arg(long)]
        schema: PathBuf,
    },
}

fn main() {
    cli::run_main(real_main)
}

fn real_main() -> Result<i32> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Validate {
            schema,
            data,
            loc,
            strict,
        } => {
            let s = Schema::load(&schema)?;
            let loc = loc.map(|p| load_loc(&p)).transpose()?;
            if !data.is_dir() {
                anyhow::bail!("{} is not a directory", data.display());
            }
            let (tables, mut diags) = load_dir(&s, &data);
            let (more, stats) = validate(&s, &tables, loc.as_ref());
            diags.extend(more);
            diags.sort_by(|a, b| (&a.file, a.line, a.col).cmp(&(&b.file, b.line, b.col)));
            if cli.json {
                cli::print_json(&json!({"stats": stats, "diagnostics": diags}));
            } else {
                cli::print_diags(&diags, false);
                println!(
                    "{} table(s), {} record(s), {} reference(s), {} loc key(s): {} problem(s)",
                    stats.tables,
                    stats.records,
                    stats.refs_checked,
                    stats.loc_keys,
                    diags.len()
                );
            }
            Ok(cli::diag_exit(&diags, strict))
        }
        Cmd::Describe { schema } => {
            let s = Schema::load(&schema)?;
            if cli.json {
                cli::print_json(&s);
            } else {
                for (name, t) in &s.tables {
                    println!("table {name} (key: {}, file: {})", t.key, t.file_name(name));
                    for (f, spec) in &t.fields {
                        let mut extra = Vec::new();
                        if spec.required {
                            extra.push("required".to_string());
                        }
                        if let Some(m) = spec.min {
                            extra.push(format!("min {m}"));
                        }
                        if let Some(m) = spec.max {
                            extra.push(format!("max {m}"));
                        }
                        if let Some(t) = &spec.table {
                            extra.push(format!("-> {t}"));
                        }
                        if spec.ty == FieldType::List {
                            extra.push(format!("of {:?}", spec.item));
                        }
                        if !spec.values.is_empty() {
                            extra.push(spec.values.join("|"));
                        }
                        println!(
                            "  {f:<16} {:<8} {}",
                            format!("{:?}", spec.ty).to_lowercase(),
                            extra.join(", ")
                        );
                    }
                }
            }
            Ok(EXIT_OK)
        }
    }
}
