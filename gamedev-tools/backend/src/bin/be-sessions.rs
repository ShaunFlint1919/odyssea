//! be-sessions: session/token lifecycle policy auditor and token-log validator.

use clap::{Parser, Subcommand};
use gdt_backend::cli::{emit, run, verdict};
use gdt_backend::common::{load_jsonl, load_toml};
use gdt_backend::sessions::{self, LogEvent, Policy};
use serde_json::json;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "be-sessions",
    version,
    about = "Simulate token expiry, refresh rotation, revocation lag and clock skew; flag policies and logs that allow replay"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run attack scenarios against a policy (exit 1 on any high-severity finding)
    Audit {
        policy: PathBuf,
        /// Longest tolerated attacker window in seconds
        #[arg(long, default_value_t = 60)]
        max_replay_s: i64,
        /// Probe horizon in days
        #[arg(long, default_value_t = 30)]
        horizon_days: i64,
        /// Also fail on medium findings (availability, unbounded sessions)
        #[arg(long)]
        strict: bool,
        #[arg(long)]
        json: bool,
    },
    /// Re-check a JSONL token event log produced by an auth service (exit 1 on violations)
    Validate {
        #[arg(long)]
        policy: PathBuf,
        log: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    run(|| match cli.cmd {
        Cmd::Audit {
            policy,
            max_replay_s,
            horizon_days,
            strict,
            json,
        } => {
            let p: Policy = load_toml(&policy)?;
            anyhow::ensure!(
                (1..=3650).contains(&horizon_days),
                "--horizon-days must be 1..=3650"
            );
            let findings = sessions::audit(&p, max_replay_s, horizon_days * 86_400)?;
            let ok = findings
                .iter()
                .all(|f| f.severity == "ok" || (!strict && f.severity == "medium"));
            emit(
                json,
                &json!({"ok": ok, "policy": p, "findings": findings}),
                || {
                    let mut s =
                        format!("be-sessions audit: max tolerated replay window {max_replay_s}s\n");
                    for f in &findings {
                        s += &format!("  [{:<6}] {:<30} {}\n", f.severity, f.scenario, f.detail);
                    }
                    s += &format!("{}\n", verdict(ok));
                    s
                },
            )?;
            Ok(ok)
        }
        Cmd::Validate { policy, log, json } => {
            let p: Policy = load_toml(&policy)?;
            p.validate()?;
            let events: Vec<LogEvent> = load_jsonl(&log)?;
            let v = sessions::audit_log(&p, &events);
            let ok = v.is_empty();
            emit(
                json,
                &json!({"ok": ok, "events": events.len(), "violations": v}),
                || {
                    let mut s = format!(
                        "be-sessions validate: {} events, {} violations\n",
                        events.len(),
                        v.len()
                    );
                    for x in &v {
                        s += &format!("  line {:>4} {:<8} {}\n", x.line, x.token, x.problem);
                    }
                    s += &format!("{}\n", verdict(ok));
                    s
                },
            )?;
            Ok(ok)
        }
    })
}
