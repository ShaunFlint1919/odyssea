//! ui-glyphs: font glyph coverage checker (parses TTF/OTF cmap directly).
use anyhow::Context;
use clap::{Parser, Subcommand};
use gdt_ui::common::{load_table, read_bytes, read_text, run_main, EXIT_FAIL, EXIT_OK};
use gdt_ui::font::{synth_font, Font};
use gdt_ui::glyphs::{check_coverage, collect_chars, parse_charset};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Report characters used by string tables that a font (or a fallback chain
/// of fonts) does not contain. The TrueType/OpenType cmap is parsed directly.
#[derive(Parser)]
#[command(name = "ui-glyphs", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Check coverage of string tables (exit 1 if any character is missing)
    Check {
        /// Font files in fallback order (repeatable)
        #[arg(long = "font", required = true)]
        fonts: Vec<PathBuf>,
        /// String tables (JSON/CSV)
        #[arg(required_unless_present = "charset")]
        tables: Vec<PathBuf>,
        /// Extra required characters (text file; supports U+XXXX[-YYYY] tokens)
        #[arg(long)]
        charset: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Print the unique characters used by tables (input for font subsetting)
    Charset { tables: Vec<PathBuf> },
    /// Print font summary (glyph count, units/em, mapped codepoints)
    Info { font: PathBuf },
    /// Write a synthetic outline-less test font mapping the given characters
    Synth {
        /// characters to map (all get the same advance)
        #[arg(long)]
        chars: String,
        #[arg(long, default_value_t = 550)]
        advance: u16,
        /// advance for wide (CJK) characters
        #[arg(long, default_value_t = 1000)]
        wide_advance: u16,
        #[arg(short, long)]
        out: PathBuf,
    },
}

fn load_tables(paths: &[PathBuf]) -> anyhow::Result<Vec<(String, gdt_ui::common::StringTable)>> {
    paths
        .iter()
        .map(|p| {
            Ok((
                p.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("?")
                    .to_string(),
                load_table(p)?,
            ))
        })
        .collect()
}

fn main() {
    run_main(|| match Cli::parse().cmd {
        Cmd::Check {
            fonts,
            tables,
            charset,
            json,
        } => {
            let fonts: Vec<(String, Font)> = fonts
                .iter()
                .map(|p| {
                    let f =
                        Font::parse(&read_bytes(p)?).with_context(|| p.display().to_string())?;
                    Ok((
                        p.file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("?")
                            .to_string(),
                        f,
                    ))
                })
                .collect::<anyhow::Result<_>>()?;
            let mut chars = collect_chars(&load_tables(&tables)?);
            if let Some(cs) = charset {
                for c in parse_charset(&read_text(&cs)?)? {
                    chars.entry(c).or_insert_with(|| vec!["charset".into()]);
                }
            }
            let rep = check_coverage(&chars, &fonts);
            if json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                for (f, n) in &rep.resolved_by {
                    println!("{f}: {n} character(s)");
                }
                let mut by_block: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
                for m in &rep.missing {
                    by_block.entry(m.block).or_default().push(&m.ch);
                    println!(
                        "missing {} '{}' ({}) used in {}",
                        m.codepoint,
                        m.ch,
                        m.block,
                        m.used_in.join(", ")
                    );
                }
                for (b, cs) in by_block {
                    println!("  {b}: {} missing", cs.len());
                }
                println!(
                    "ui-glyphs: {} ({} used, {} missing)",
                    if rep.missing.is_empty() { "OK" } else { "FAIL" },
                    rep.chars_used,
                    rep.missing.len()
                );
            }
            Ok(if rep.missing.is_empty() {
                EXIT_OK
            } else {
                EXIT_FAIL
            })
        }
        Cmd::Charset { tables } => {
            let chars = collect_chars(&load_tables(&tables)?);
            println!("{}", chars.keys().collect::<String>());
            Ok(EXIT_OK)
        }
        Cmd::Info { font } => {
            let f = Font::parse(&read_bytes(&font)?).with_context(|| font.display().to_string())?;
            println!("units_per_em: {}", f.units_per_em);
            println!("glyphs: {}", f.num_glyphs);
            println!("mapped codepoints: {}", f.cmap.len());
            println!(
                "ascender/descender/line_gap: {}/{}/{}",
                f.ascender, f.descender, f.line_gap
            );
            Ok(EXIT_OK)
        }
        Cmd::Synth {
            chars,
            advance,
            wide_advance,
            out,
        } => {
            let list: Vec<(char, u16)> = chars
                .chars()
                .map(|c| {
                    (
                        c,
                        if gdt_ui::common::is_wide(c) {
                            wide_advance
                        } else {
                            advance
                        },
                    )
                })
                .collect();
            let data = synth_font(&list, 1000);
            std::fs::write(&out, &data).with_context(|| out.display().to_string())?;
            eprintln!(
                "wrote {} bytes ({} glyphs) to {}",
                data.len(),
                list.len(),
                out.display()
            );
            Ok(EXIT_OK)
        }
    })
}
