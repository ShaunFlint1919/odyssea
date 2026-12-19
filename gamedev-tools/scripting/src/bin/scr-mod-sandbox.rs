//! scr-mod-sandbox: static policy check of mod scripts and capability
//! manifest generation.

use anyhow::{Context, Result};
use clap::Parser;
use gdt_scripting::cli::{self, EXIT_CHECK, EXIT_OK};
use gdt_scripting::lang;
use gdt_scripting::sandbox::{analyse, Policy};
use serde_json::json;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "scr-mod-sandbox",
    about = "Check mod scripts against a sandbox policy and emit capability manifests"
)]
struct Cli {
    /// Mod scripts (.scr) to check.
    #[arg(required = true)]
    scripts: Vec<PathBuf>,
    /// Policy TOML (allowed_hosts, max_constant_bytes, ...). Defaults deny all host calls.
    #[arg(long)]
    policy: Option<PathBuf>,
    /// Write the manifest(s) as JSON to this file.
    #[arg(long)]
    manifest: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

fn main() {
    cli::run_main(real_main)
}

fn real_main() -> Result<i32> {
    let cli = Cli::parse();
    let policy = match &cli.policy {
        Some(p) => toml::from_str::<Policy>(&cli::read(p)?)
            .with_context(|| format!("{}: invalid policy", p.display()))?,
        None => Policy::default(),
    };
    let mut manifests = Vec::new();
    let mut all = Vec::new();
    let mut rejected = 0;
    for path in &cli.scripts {
        let file = path.display().to_string();
        let src = cli::read(path)?;
        let prog = match lang::build(&file, &src) {
            Ok((p, _)) => p,
            Err(d) => {
                rejected += 1;
                manifests.push(
                    json!({"script": file, "verdict": "reject", "reason": "does not compile"}),
                );
                all.extend(d);
                continue;
            }
        };
        let (m, d) = analyse(&file, &prog, &policy);
        if m.verdict != "accept" {
            rejected += 1;
        }
        if !cli.json {
            println!(
                "{file}: {} (capabilities: {})",
                m.verdict,
                if m.capabilities.is_empty() {
                    "none".into()
                } else {
                    m.capabilities.join(", ")
                }
            );
        }
        manifests.push(serde_json::to_value(&m)?);
        all.extend(d);
    }
    if let Some(p) = &cli.manifest {
        cli::write(p, serde_json::to_string_pretty(&manifests)?.as_bytes())?;
    }
    if cli.json {
        cli::print_json(&json!({"manifests": manifests, "diagnostics": all}));
    } else {
        cli::print_diags(&all, false);
        println!("{} script(s), {rejected} rejected", cli.scripts.len());
    }
    Ok(if rejected > 0 { EXIT_CHECK } else { EXIT_OK })
}
