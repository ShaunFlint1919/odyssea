//! ui-bindings: input binding conflict checker.
use clap::Parser;
use gdt_ui::bindings::{check, BindingSet};
use gdt_ui::common::{load_toml, report, run_main};
use std::path::PathBuf;

/// Check input bindings (TOML): same input in overlapping contexts, missing
/// keyboard/gamepad equivalents, unbound actions, system-reserved inputs,
/// chord shadowing and non-remappable actions.
#[derive(Parser)]
#[command(name = "ui-bindings", version)]
struct Cli {
    bindings: PathBuf,
    /// Platforms to check reserved inputs for (pc, mac, xbox, playstation, switch, steamdeck)
    #[arg(long, value_delimiter = ',', default_value = "pc")]
    platform: Vec<String>,
    /// Treat warnings as failures
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn main() {
    run_main(|| {
        let cli = Cli::parse();
        let set: BindingSet = load_toml(&cli.bindings)?;
        let mut issues = Vec::new();
        for p in &cli.platform {
            for i in check(&set, p) {
                if !issues.contains(&i) {
                    issues.push(i);
                }
            }
        }
        if !cli.json {
            println!(
                "{} action(s), {} context(s), platforms: {}",
                set.action.len(),
                set.context.len(),
                cli.platform.join(",")
            );
        }
        Ok(report("ui-bindings", &issues, cli.json, cli.strict))
    })
}
