//! sec-config-harden: check a server config TOML against a hardening policy.
use anyhow::Result;
use clap::Parser;
use gdt_security::common::{finish, read_text, read_toml, to_json};
use gdt_security::harden::{check, Policy};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "sec-config-harden",
    version,
    about = "Check server configs against a TOML hardening policy: debug flags in production, exposed admin endpoints, placeholder credentials, missing TLS, overly long sessions"
)]
struct Cli {
    /// Server config files (TOML)
    #[arg(required = true)]
    configs: Vec<PathBuf>,
    /// Policy TOML ([[rule]] entries); without it only built-in checks run
    #[arg(long)]
    policy: Option<PathBuf>,
    /// Override the policy's fail_on severity (info|low|medium|high|critical)
    #[arg(long)]
    fail_on: Option<String>,
    #[arg(long)]
    json: bool,
}

fn run() -> Result<bool> {
    let cli = Cli::parse();
    let mut policy: Policy = match &cli.policy {
        Some(p) => read_toml(p)?,
        None => toml::from_str("")?,
    };
    if let Some(s) = &cli.fail_on {
        policy.fail_on = toml::Value::String(s.clone())
            .try_into()
            .map_err(|_| anyhow::anyhow!("bad --fail-on '{s}'"))?;
    }
    let mut ok = true;
    let mut all = Vec::new();
    for path in &cli.configs {
        let text = read_text(path)?;
        let cfg: toml::Value =
            toml::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        let findings = check(&cfg, &policy);
        let failing = findings
            .iter()
            .filter(|f| f.severity >= policy.fail_on)
            .count();
        ok &= failing == 0;
        if !cli.json {
            println!(
                "{}: {} findings, {} at or above {:?}",
                path.display(),
                findings.len(),
                failing,
                policy.fail_on
            );
            for f in &findings {
                println!(
                    "  {:<8} {:<28} {:<26} {}{}",
                    format!("{:?}", f.severity).to_uppercase(),
                    f.rule,
                    f.path,
                    f.message,
                    f.actual
                        .as_ref()
                        .map(|a| format!(" (= {a})"))
                        .unwrap_or_default()
                );
            }
        }
        all.push(serde_json::json!({ "config": path.display().to_string(), "failing": failing, "findings": findings }));
    }
    if cli.json {
        println!(
            "{}",
            to_json(&serde_json::json!({ "fail_on": policy.fail_on, "ok": ok, "results": all }))
        );
    } else {
        println!("{}", if ok { "PASS" } else { "FAIL" });
    }
    Ok(ok)
}

fn main() -> ExitCode {
    finish(run())
}
