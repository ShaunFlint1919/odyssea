//! story-lore: lore consistency linter for markdown documents.

use clap::Parser;
use gdt_narrative::common::{
    check_exit, parse_toml, print_diags, read_text, run_main, table, write_output, Error,
};
use gdt_narrative::lore::{check_glossary, lint, Glossary};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Lint markdown lore documents against a glossary (TOML): forbidden spellings,
/// event dates, glossary timeline ordering, out-of-order timeline headings,
/// and character ages (vs. birth year and across documents).
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Glossary with [[term]], [[character]] and [[event]] tables.
    glossary: PathBuf,
    /// Markdown files or directories (searched recursively for *.md).
    #[arg(required = true)]
    docs: Vec<PathBuf>,
    #[arg(long)]
    json: bool,
    #[arg(short, long)]
    output: Option<PathBuf>,
}

fn collect(p: &Path, out: &mut Vec<PathBuf>) -> Result<(), Error> {
    if p.is_dir() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(p)
            .map_err(|err| Error::Io {
                path: p.display().to_string(),
                err,
            })?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        entries.sort();
        for e in entries {
            if e.is_dir() || e.extension().is_some_and(|x| x == "md") {
                collect(&e, out)?;
            }
        }
    } else {
        out.push(p.to_path_buf());
    }
    Ok(())
}

fn main() -> ExitCode {
    run_main(|| {
        let cli = Cli::parse();
        let gfile = cli.glossary.display().to_string();
        let gtext = read_text(&cli.glossary)?;
        let g: Glossary = parse_toml(&gtext, &gfile)?;
        let mut files = Vec::new();
        for p in &cli.docs {
            collect(p, &mut files)?;
        }
        let docs = files
            .iter()
            .map(|f| Ok((f.display().to_string(), read_text(f)?)))
            .collect::<Result<Vec<_>, Error>>()?;
        let mut d = check_glossary(&g, &gfile, &gtext);
        let (rep, ld) = lint(&g, &docs);
        d.extend(ld);
        let out = if cli.json {
            serde_json::to_string_pretty(&serde_json::json!({ "report": rep, "diagnostics": d }))?
                + "\n"
        } else {
            print_diags(&d);
            let rows: Vec<Vec<String>> = rep
                .ages
                .iter()
                .flat_map(|(n, v)| {
                    v.iter().map(move |s| {
                        vec![
                            n.clone(),
                            s.year.to_string(),
                            s.age.to_string(),
                            s.implied_birth.to_string(),
                            format!("{}:{}", s.file, s.line),
                        ]
                    })
                })
                .collect();
            format!(
                "{} documents, {} lines, {} problems\n",
                rep.documents,
                rep.lines,
                d.len()
            ) + &table(&["character", "year", "age", "born~", "where"], &rows)
        };
        write_output(cli.output.as_deref(), &out)?;
        Ok(check_exit(&d))
    })
}
