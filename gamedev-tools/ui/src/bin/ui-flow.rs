//! ui-flow: screen-flow graph validator.
use clap::Parser;
use gdt_ui::common::{load_json, report, run_main, write_text};
use gdt_ui::flow::{check, depths, to_dot, Flow};
use std::path::PathBuf;

/// Validate a menu/screen flow graph (JSON): unreachable screens, dead ends,
/// traps with no way back, missing back navigation, depth to key screens and
/// missing controller focus defaults. Optionally writes a Graphviz DOT file.
#[derive(Parser)]
#[command(name = "ui-flow", version)]
struct Cli {
    flow: PathBuf,
    /// Write a Graphviz DOT rendering (problem screens in red)
    #[arg(long)]
    dot: Option<PathBuf>,
    /// Treat warnings as failures
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn main() {
    run_main(|| {
        let cli = Cli::parse();
        let flow: Flow = load_json(&cli.flow)?;
        let issues = check(&flow);
        if let Some(p) = &cli.dot {
            write_text(p, &to_dot(&flow, &issues))?;
        }
        if !cli.json {
            let d = depths(&flow);
            for k in &flow.key_screens {
                match d.get(k) {
                    Some(n) => println!("key screen {k}: depth {n}"),
                    None => println!("key screen {k}: unreachable"),
                }
            }
        }
        Ok(report("ui-flow", &issues, cli.json, cli.strict))
    })
}
