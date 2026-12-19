//! be-cloudsave: cloud-save conflict resolver and multi-device sync simulator.

use clap::{Parser, Subcommand, ValueEnum};
use gdt_backend::cli::{emit, run, verdict, write_file};
use gdt_backend::cloudsave::{self, Policy, SimParams, Strategy};
use gdt_backend::common::{load_json, load_toml};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "be-cloudsave",
    version,
    about = "Three-way merge JSON saves with per-field policies, and simulate devices syncing with vector clocks"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum StrategyArg {
    Lww,
    Merge,
}

#[derive(Subcommand)]
enum Cmd {
    /// Three-way merge base/ours/theirs (exit 1 if any conflict is unresolved)
    Merge {
        #[arg(long)]
        base: PathBuf,
        #[arg(long)]
        ours: PathBuf,
        #[arg(long)]
        theirs: PathBuf,
        /// TOML policy: default = "latest", [fields] "path" = "max|min|counter|union|latest|ours|theirs|manual"
        #[arg(long)]
        policy: Option<PathBuf>,
        /// Write the merged save here
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Simulate devices playing offline and syncing (exit 1 on lost progress or divergence)
    Sim {
        #[arg(long, default_value_t = 4)]
        devices: usize,
        #[arg(long, default_value_t = 2000)]
        steps: usize,
        /// Per-step chance that the acting device toggles online/offline
        #[arg(long, default_value_t = 0.1)]
        offline_rate: f64,
        /// Chance an online device syncs after playing
        #[arg(long, default_value_t = 0.4)]
        sync_rate: f64,
        #[arg(long, value_enum, default_value = "merge")]
        strategy: StrategyArg,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long)]
        json: bool,
    },
}

fn ts(v: &Value) -> i64 {
    v.pointer("/_meta/updated_at")
        .and_then(Value::as_i64)
        .unwrap_or(0)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    run(|| match cli.cmd {
        Cmd::Merge {
            base,
            ours,
            theirs,
            policy,
            out,
            json,
        } => {
            let pol: Policy = match &policy {
                Some(p) => load_toml(p)?,
                None => Policy::demo(),
            };
            let (b, o, t): (Value, Value, Value) =
                (load_json(&base)?, load_json(&ours)?, load_json(&theirs)?);
            let (merged, conflicts) = cloudsave::merge(&b, &o, &t, ts(&o), ts(&t), &pol);
            if let Some(p) = &out {
                write_file(p, &serde_json::to_string_pretty(&merged)?)?;
            }
            let unresolved = conflicts.iter().filter(|c| !c.resolved).count();
            let ok = unresolved == 0;
            emit(
                json,
                &json!({"ok": ok, "merged": merged, "conflicts": conflicts, "unresolved": unresolved}),
                || {
                    let mut s = format!(
                        "be-cloudsave merge: {} field conflicts, {unresolved} unresolved\n",
                        conflicts.len()
                    );
                    for c in &conflicts {
                        s += &format!(
                            "  {:<24} {:<8} ours={} theirs={} -> {}{}\n",
                            c.path,
                            format!("{:?}", c.policy).to_lowercase(),
                            c.ours,
                            c.theirs,
                            c.merged,
                            if c.resolved { "" } else { "  UNRESOLVED" }
                        );
                    }
                    s += &format!("{}\n", verdict(ok));
                    s
                },
            )?;
            Ok(ok)
        }
        Cmd::Sim {
            devices,
            steps,
            offline_rate,
            sync_rate,
            strategy,
            seed,
            json,
        } => {
            let strategy = match strategy {
                StrategyArg::Lww => Strategy::Lww,
                StrategyArg::Merge => Strategy::Merge,
            };
            let p = SimParams {
                devices,
                steps,
                offline_rate,
                sync_rate,
                strategy,
            };
            let r = cloudsave::simulate(&p, seed)?;
            let ok = r.ok();
            emit(json, &json!({"ok": ok, "report": &r}), || {
                let mut s = format!(
                    "be-cloudsave sim: strategy={:?} devices={devices} steps={steps}\n  syncs {} (upload {}, download {}, concurrent {}), field conflicts {}, unresolved {}\n  converged: {}\n  expected {}\n  server   {}\n",
                    r.strategy, r.syncs, r.uploads, r.downloads, r.concurrent, r.field_conflicts, r.unresolved, r.converged, r.expected, r.actual
                );
                for l in &r.lost {
                    s += &format!("  LOST {l}\n");
                }
                s += &format!("{}\n", verdict(ok));
                s
            })?;
            Ok(ok)
        }
    })
}
