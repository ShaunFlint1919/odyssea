//! ui-pseudo-loc: pseudo-localize string tables and detect hard-coded text.
use clap::{Parser, Subcommand};
use gdt_ui::common::{load_table, read_text, run_main, write_text, EXIT_FAIL, EXIT_OK};
use gdt_ui::pseudo_loc::{detect_leaks, pseudo, pseudo_table, Config, Mode};
use std::path::PathBuf;

/// Pseudo-localizer: accents, length expansion, brackets and RTL override,
/// keeping placeholders and markup intact. `detect` scans a captured UI text
/// dump for strings that were not pseudo-localized (hard-coded text).
#[derive(Parser)]
#[command(name = "ui-pseudo-loc", version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
    #[arg(long, value_enum, default_value_t = Mode::Accent, global = true)]
    mode: Mode,
    /// Extra length in percent of visible text
    #[arg(long, default_value_t = 40, global = true)]
    expansion: u32,
    #[arg(long, default_value = "⟦", global = true)]
    open: String,
    #[arg(long, default_value = "⟧", global = true)]
    close: String,
}

#[derive(Subcommand)]
enum Cmd {
    /// Pseudo-localize a table (JSON/CSV) into a flat JSON table
    Table {
        input: PathBuf,
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Pseudo-localize a single string
    Text { text: String },
    /// Find non-pseudo-localized lines in a captured UI text dump (exit 1 if any)
    Detect {
        capture: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

fn main() {
    run_main(|| {
        let cli = Cli::parse();
        let cfg = Config {
            mode: cli.mode,
            expansion: cli.expansion,
            open: cli.open,
            close: cli.close,
        };
        match cli.cmd {
            Cmd::Text { text } => {
                println!("{}", pseudo(&text, &cfg));
                Ok(EXIT_OK)
            }
            Cmd::Table { input, out } => {
                let t = pseudo_table(&load_table(&input)?, &cfg);
                let s = serde_json::to_string_pretty(&t)? + "\n";
                match out {
                    Some(p) => {
                        write_text(&p, &s)?;
                        eprintln!("wrote {} strings to {}", t.len(), p.display());
                    }
                    None => print!("{s}"),
                }
                Ok(EXIT_OK)
            }
            Cmd::Detect { capture, json } => {
                let leaks = detect_leaks(&read_text(&capture)?, &cfg);
                if json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(
                            &serde_json::json!({"ok": leaks.is_empty(), "leaks": leaks})
                        )?
                    );
                } else {
                    for l in &leaks {
                        println!("line {}: {} -- {}", l.line, l.reason, l.text);
                    }
                    println!(
                        "ui-pseudo-loc detect: {} ({} suspicious line(s))",
                        if leaks.is_empty() { "OK" } else { "FAIL" },
                        leaks.len()
                    );
                }
                Ok(if leaks.is_empty() { EXIT_OK } else { EXIT_FAIL })
            }
        }
    })
}
