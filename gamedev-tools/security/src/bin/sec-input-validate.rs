//! sec-input-validate: fuzz a client->server message schema against the server's validator.
use anyhow::{bail, Result};
use clap::Parser;
use gdt_security::common::{finish, read_toml, to_json};
use gdt_security::inputval::{run as fuzz, Schema, Status, Validator};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "sec-input-validate",
    version,
    about = "Fuzz every field of a client->server message schema (TOML) against a reference model of the server validator; list fields that accept out-of-contract input or have no server-side validation"
)]
struct Cli {
    /// Message schema TOML ([[message]] with [[message.field]])
    #[arg(long)]
    schema: PathBuf,
    /// Server validator description TOML ([[check]] entries)
    #[arg(long)]
    validator: PathBuf,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Random values per field in addition to boundary probes
    #[arg(long, default_value_t = 200)]
    random: usize,
    /// Also fail on over-strict checks (valid input rejected)
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    finish(run())
}

fn run() -> Result<bool> {
    let cli = Cli::parse();
    let schema: Schema = read_toml(&cli.schema)?;
    let val: Validator = read_toml(&cli.validator)?;
    if schema.messages.is_empty() {
        bail!("schema has no [[message]] entries");
    }
    let cov = fuzz(&schema, &val, cli.seed, cli.random);
    let failing = |s: Status| {
        matches!(
            s,
            Status::Partial | Status::Unvalidated | Status::UnboundedContract
        ) || (cli.strict && s == Status::Overstrict)
    };
    let bad = cov.fields.iter().filter(|f| failing(f.status)).count();
    let total_cases: usize = cov.fields.iter().map(|f| f.cases).sum();
    if cli.json {
        println!(
            "{}",
            to_json(&serde_json::json!({
                "seed": cli.seed, "fields": cov.fields.len(), "cases": total_cases, "failing": bad,
                "unknown_checks": cov.unknown_checks, "results": cov.fields
            }))
        );
    } else {
        for f in &cov.fields {
            let label = format!("{:?}", f.status).to_uppercase();
            println!(
                "{:<18} {:<28} {:>5} cases",
                label,
                format!("{}.{}", f.message, f.field),
                f.cases
            );
            if !f.accepted_invalid.is_empty() {
                println!(
                    "{:>20} accepts invalid: {}",
                    "",
                    f.accepted_invalid.join(", ")
                );
            }
            if !f.rejected_valid.is_empty() {
                println!(
                    "{:>20} rejects valid:   {}",
                    "",
                    f.rejected_valid.join(", ")
                );
            }
            if f.status == Status::UnboundedContract {
                println!("{:>20} schema declares no bounds for this field", "");
            }
        }
        for u in &cov.unknown_checks {
            println!("warning: validator checks {u}, which is not in the schema");
        }
        println!(
            "{} fields, {} fuzz cases, {} failing",
            cov.fields.len(),
            total_cases,
            bad
        );
    }
    Ok(bad == 0)
}
