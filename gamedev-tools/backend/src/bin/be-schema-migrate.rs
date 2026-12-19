//! be-schema-migrate: rolling-deploy-safe migration planner for player databases.

use clap::Parser;
use gdt_backend::cli::{emit, run, verdict};
use gdt_backend::common::load_toml;
use gdt_backend::schema_migrate::{self, Schema};
use serde_json::json;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "be-schema-migrate",
    version,
    about = "Plan expand/migrate/contract migrations between TOML schema versions and check rolling-deploy compatibility (exit 1 on unsafe steps)"
)]
struct Cli {
    /// TOML file with [[versions]] (tables, reads, writes)
    schema: PathBuf,
    /// Treat warnings as failures
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    run(|| {
        let schema: Schema = load_toml(&cli.schema)?;
        let plan = schema_migrate::plan(&schema)?;
        let warnings: usize = plan.transitions.iter().map(|t| t.warnings.len()).sum();
        let ok = plan.error_count() == 0 && (!cli.strict || warnings == 0);
        emit(
            cli.json,
            &json!({"ok": ok, "errors": plan.error_count(), "warnings": warnings, "plan": &plan}),
            || {
                let mut s = format!(
                    "be-schema-migrate: {} versions, {} transitions\n",
                    schema.versions.len(),
                    plan.transitions.len()
                );
                for e in &plan.version_errors {
                    s += &format!("  ERROR {e}\n");
                }
                for t in &plan.transitions {
                    s += &format!("v{} -> v{}\n", t.from, t.to);
                    for (phase, steps) in [
                        ("expand  (before deploy)", &t.expand),
                        ("migrate (during deploy)", &t.migrate),
                        ("contract (after deploy)", &t.contract),
                    ] {
                        if !steps.is_empty() {
                            s += &format!("  {phase}\n");
                            for (i, st) in steps.iter().enumerate() {
                                s += &format!("    {}. {st}\n", i + 1);
                            }
                        }
                    }
                    for w in &t.warnings {
                        s += &format!("  warn  {w}\n");
                    }
                    for e in &t.errors {
                        s += &format!("  ERROR {e}\n");
                    }
                }
                s += &format!(
                    "{} ({} errors, {warnings} warnings)\n",
                    verdict(ok),
                    plan.error_count()
                );
                s
            },
        )?;
        Ok(ok)
    })
}
