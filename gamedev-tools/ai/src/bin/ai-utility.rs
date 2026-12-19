//! ai-utility: evaluate utility-AI consideration sets over input sweeps.

use clap::Parser;
use gdt_ai::common::{cli, load_toml};
use gdt_ai::utility::{normalise, sparkline, sweep, UtilitySet};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "ai-utility",
    about = "Sweep utility-AI action sets; fail on actions that never win or always dominate"
)]
struct Args {
    /// Utility definition (TOML): [inputs.<name>] min/max + [[actions]] with [[actions.considerations]].
    def: PathBuf,
    /// Grid steps per input for exhaustive sweeps.
    #[arg(long, default_value_t = 21)]
    steps: usize,
    /// Above this many grid points, sample randomly instead.
    #[arg(long, default_value_t = 200_000)]
    max_samples: u64,
    /// Seed for random sampling.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Fail when one action wins at least this fraction of samples (with 2+ actions).
    #[arg(long, default_value_t = 1.0)]
    dominate: f64,
    /// Score margin below which a decision counts as a near-tie.
    #[arg(long, default_value_t = 0.01)]
    tie_eps: f64,
    /// Score a single situation, e.g. --at hp=30,dist=12 (raw input units).
    #[arg(long, value_delimiter = ',')]
    at: Vec<String>,
    /// Print ASCII sparklines of every consideration curve.
    #[arg(long)]
    plot: bool,
    /// Emit JSON.
    #[arg(long)]
    json: bool,
}

fn run(a: Args) -> anyhow::Result<cli::Outcome> {
    let set: UtilitySet = load_toml(&a.def)?;
    let lint = set.lint();
    if !lint.is_empty() {
        for l in &lint {
            eprintln!("FAIL {l}");
        }
        if a.json {
            println!("{}", serde_json::json!({"ok": false, "problems": lint}));
        }
        return Ok(cli::Outcome::Fail);
    }
    let comp = set.compile();
    if !a.at.is_empty() {
        let mut x: Vec<f64> = vec![0.5; comp.input_names.len()];
        for kv in &a.at {
            let (k, v) = kv
                .split_once('=')
                .ok_or_else(|| anyhow::anyhow!("--at expects name=value, got {kv:?}"))?;
            let i = comp
                .input_names
                .iter()
                .position(|n| *n == k)
                .ok_or_else(|| anyhow::anyhow!("unknown input {k:?}"))?;
            x[i] = normalise(&set.inputs[k], v.parse()?);
        }
        let mut scores = vec![0.0; set.actions.len()];
        comp.score_into(&x, &mut scores);
        let mut order: Vec<usize> = (0..scores.len()).collect();
        order.sort_by(|&i, &j| scores[j].total_cmp(&scores[i]).then(i.cmp(&j)));
        if a.json {
            let v: Vec<_> = order
                .iter()
                .map(|&i| serde_json::json!({"action": set.actions[i].name, "score": scores[i]}))
                .collect();
            println!("{}", serde_json::to_string_pretty(&v)?);
        } else {
            for &i in &order {
                println!("{:16} {:.4}", set.actions[i].name, scores[i]);
            }
        }
        return Ok(cli::Outcome::Pass);
    }
    let rep = sweep(&comp, a.steps, a.max_samples, a.seed, a.tie_eps);
    let mut problems = Vec::new();
    for (s, act) in rep.actions.iter().zip(&set.actions) {
        if s.wins == 0 && !act.allow_never {
            problems.push(format!(
                "action {:?} is never chosen (max score {:.4})",
                s.name, s.max
            ));
        }
        if set.actions.len() > 1 && s.win_rate >= a.dominate {
            problems.push(format!(
                "action {:?} dominates: wins {:.1}% of samples",
                s.name,
                s.win_rate * 100.0
            ));
        }
    }
    let ok = problems.is_empty();
    if a.json {
        let v = serde_json::json!({"def": a.def.display().to_string(), "inputs": comp.input_names, "sweep": rep, "problems": problems, "ok": ok});
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        println!(
            "{}: {} inputs, {} actions, {} {} samples, {} near-ties",
            a.def.display(),
            comp.input_names.len(),
            set.actions.len(),
            rep.samples,
            if rep.exhaustive { "grid" } else { "random" },
            rep.near_ties
        );
        println!(
            "  {:16} {:>8} {:>7} {:>7} {:>7}",
            "action", "win%", "min", "mean", "max"
        );
        for s in &rep.actions {
            println!(
                "  {:16} {:>7.2}% {:>7.3} {:>7.3} {:>7.3}",
                s.name,
                s.win_rate * 100.0,
                s.min,
                s.mean,
                s.max
            );
        }
        if a.plot {
            for act in &set.actions {
                for c in &act.considerations {
                    println!(
                        "  {:16} {:16} |{}|",
                        act.name,
                        c.input,
                        sparkline(&c.curve, 32)
                    );
                }
            }
        }
        for p in &problems {
            println!("  FAIL {p}");
        }
        println!("{}", if ok { "PASS" } else { "FAIL" });
    }
    Ok(ok.into())
}

fn main() -> std::process::ExitCode {
    cli::finish(run(Args::parse()))
}
