//! be-inventory: transactional inventory engine and op-log auditor.

use anyhow::Context;
use clap::{Parser, Subcommand};
use gdt_backend::cli::{emit, run, verdict, write_file};
use gdt_backend::common::{load_json, load_jsonl, load_toml};
use gdt_backend::inventory::{self, Config, GenParams, Op, State};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "be-inventory",
    version,
    about = "Replay an inventory op log atomically with idempotency keys; detect double spends, replayed ops and broken invariants"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Replay a JSONL op log and audit it (exit 1 on conflicts, double spends or violations)
    Replay {
        log: PathBuf,
        /// TOML with recipes, stack limits and the double-spend window
        #[arg(long)]
        config: Option<PathBuf>,
        /// JSON snapshot {player:{item:qty}} that must equal the replayed state
        #[arg(long)]
        expect: Option<PathBuf>,
        /// Also fail on plain rejected ops (insufficient balance, invalid op)
        #[arg(long)]
        strict: bool,
        /// Write the final state as JSON
        #[arg(long)]
        state_out: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Generate a synthetic op log (with duplicates, key conflicts and overspends)
    Gen {
        #[arg(long, default_value_t = 1000)]
        players: usize,
        #[arg(long, default_value_t = 10000)]
        ops: usize,
        #[arg(long, default_value_t = 0.02)]
        duplicate_rate: f64,
        #[arg(long, default_value_t = 0.0)]
        conflict_rate: f64,
        #[arg(long, default_value_t = 0.05)]
        overspend_rate: f64,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long)]
        out: PathBuf,
    },
    /// Time the reference engine against the optimised engine on a generated log
    Bench {
        #[arg(long, default_value_t = 20000)]
        players: usize,
        #[arg(long, default_value_t = 500000)]
        ops: usize,
        #[arg(long, default_value_t = 3)]
        iters: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    run(|| match cli.cmd {
        Cmd::Replay {
            log,
            config,
            expect,
            strict,
            state_out,
            json,
        } => {
            let cfg: Config = match &config {
                Some(p) => load_toml(p)?,
                None => Config::default(),
            };
            let ops: Vec<Op> = load_jsonl(&log)?;
            let (mut report, state) = inventory::replay(&ops, &cfg);
            let mut diffs = Vec::new();
            if let Some(p) = &expect {
                let snap: State = load_json(p)?;
                diffs = inventory::diff_snapshot(&state, &snap);
                report.violations += diffs.len();
            }
            if let Some(p) = &state_out {
                write_file(p, &serde_json::to_string_pretty(&state)?)?;
            }
            let ok = report.ok(strict);
            let out = serde_json::json!({"ok": ok, "report": &report, "snapshot_diffs": &diffs});
            emit(json, &out, || {
                let mut s = format!(
                    "be-inventory replay: {} ops, {} players, digest {}\n",
                    report.ops, report.players, report.state_digest
                );
                for (k, v) in &report.applied {
                    s += &format!("  applied {k:<8} {v}\n");
                }
                s += &format!(
                    "  replayed {}  key_conflicts {}  double_spends {}  rejected {}  violations {}\n",
                    report.replayed, report.key_conflicts, report.double_spends, report.rejected, report.violations
                );
                // Serious incidents first, then plain rejections.
                let mut shown: Vec<_> = report
                    .incidents
                    .iter()
                    .filter(|i| i.kind != "insufficient")
                    .collect();
                shown.extend(report.incidents.iter().filter(|i| i.kind == "insufficient"));
                for i in shown.into_iter().take(15) {
                    let at = if i.index == usize::MAX {
                        "end".to_string()
                    } else {
                        format!("#{}", i.index)
                    };
                    s += &format!("  [{}] {at} key={} {}\n", i.kind, i.key, i.detail);
                }
                for d in diffs.iter().take(10) {
                    s += &format!("  [snapshot] {d}\n");
                }
                s += &format!("{}\n", verdict(ok));
                s
            })?;
            Ok(ok)
        }
        Cmd::Gen {
            players,
            ops,
            duplicate_rate,
            conflict_rate,
            overspend_rate,
            seed,
            out,
        } => {
            let p = GenParams {
                players,
                ops,
                duplicate_rate,
                conflict_rate,
                overspend_rate,
            };
            let log = inventory::generate(&p, seed)?;
            let mut text = String::with_capacity(log.len() * 90);
            for op in &log {
                text += &serde_json::to_string(op)?;
                text.push('\n');
            }
            write_file(&out, &text)?;
            let cfg_path = out.with_extension("toml");
            write_file(
                &cfg_path,
                &toml::to_string(&inventory::demo_config()).context("serialise config")?,
            )?;
            println!(
                "wrote {} ops to {} (recipes: {})",
                log.len(),
                out.display(),
                cfg_path.display()
            );
            Ok(true)
        }
        Cmd::Bench {
            players,
            ops,
            iters,
            seed,
            json,
        } => {
            let p = GenParams {
                players,
                ops,
                duplicate_rate: 0.02,
                conflict_rate: 0.001,
                overspend_rate: 0.05,
            };
            let log = inventory::generate(&p, seed)?;
            let cfg = inventory::demo_config();
            let time = |f: &dyn Fn() -> String| {
                let mut best = f64::MAX;
                let mut digest = String::new();
                for _ in 0..iters.max(1) {
                    let t = Instant::now();
                    digest = f();
                    best = best.min(t.elapsed().as_secs_f64());
                }
                (best, digest)
            };
            let (t_ref, d_ref) = time(&|| {
                let (r, _) = inventory::replay_reference(&log, &cfg);
                format!(
                    "{}:{:?}",
                    r.state_digest,
                    (r.replayed, r.key_conflicts, r.double_spends, r.rejected)
                )
            });
            let (t_opt, d_opt) = time(&|| {
                let (r, _) = inventory::replay(&log, &cfg);
                format!(
                    "{}:{:?}",
                    r.state_digest,
                    (r.replayed, r.key_conflicts, r.double_spends, r.rejected)
                )
            });
            let same = d_ref == d_opt;
            let out = serde_json::json!({
                "ops": log.len(), "reference_s": t_ref, "optimised_s": t_opt,
                "reference_mops": log.len() as f64 / t_ref / 1e6, "optimised_mops": log.len() as f64 / t_opt / 1e6,
                "speedup": t_ref / t_opt, "identical": same, "digest": d_opt,
            });
            emit(json, &out, || {
                format!(
                    "be-inventory bench: {} ops\n  reference {:.3}s ({:.2} Mops/s)\n  optimised {:.3}s ({:.2} Mops/s)\n  speedup {:.2}x, identical output: {same} ({d_opt})\n",
                    log.len(), t_ref, log.len() as f64 / t_ref / 1e6, t_opt, log.len() as f64 / t_opt / 1e6, t_ref / t_opt
                )
            })?;
            Ok(same)
        }
    })
}
