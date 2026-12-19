//! Per-frame CPU cycle budget estimator for a structured asm-like script.

use clap::Parser;
use gdt_retro::common::{emit, finish, read_text};
use gdt_retro::cycles::{analyse, load_costs, parse};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Estimate per-frame CPU cycles (best/avg/worst + seeded Monte-Carlo p50/p95) for a structured asm-like script and flag frames over budget",
    long_about = "The script uses const, sub/endsub, frame/endframe, loop N/endloop, if PCT/else/endif and call NAME; \
every other line is an instruction whose mnemonic is priced by the cost TOML \
(budget, loop_setup, loop_overhead, call, ret, branch, indirect, [cost] table).\n\n\
Exit codes: 0 every frame fits, 1 a frame is over budget, 2 usage/IO/parse error (unknown mnemonic, recursion, unbalanced blocks)."
)]
struct Cli {
    script: PathBuf,
    /// Cost table TOML.
    #[arg(long)]
    costs: PathBuf,
    /// Override the per-frame budget from the cost table.
    #[arg(long)]
    budget: Option<u64>,
    /// Judge frames by their average instead of their worst case.
    #[arg(long)]
    average: bool,
    /// Monte-Carlo samples per frame.
    #[arg(long, default_value_t = 2000)]
    samples: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    finish(real(Cli::parse()))
}

fn real(cli: Cli) -> anyhow::Result<bool> {
    let mut c = load_costs(&read_text(&cli.costs)?, &cli.costs.display().to_string())?;
    if let Some(b) = cli.budget {
        c.budget = b;
    }
    let prog = parse(&read_text(&cli.script)?, &c)?;
    let frames = analyse(&prog, &c, cli.samples, cli.seed, cli.average)?;
    let ok = frames.iter().all(|f| !f.over_budget);
    let v = serde_json::json!({"budget": c.budget, "frames": frames, "ok": ok});
    emit(cli.json, &v, || {
        let mut s = format!("budget {} cycles/frame\n", c.budget);
        for f in &frames {
            s.push_str(&format!(
                "frame {:<12} best {:>6}  avg {:>9.1}  worst {:>6} ({:>5.1}%)  p50 {:>6}  p95 {:>6}  overrun {:>5.1}%{}\n",
                f.name,
                f.estimate.best,
                f.estimate.avg,
                f.estimate.worst,
                f.budget_use_worst * 100.0,
                f.p50,
                f.p95,
                f.overrun_probability * 100.0,
                if f.over_budget { "  OVER BUDGET" } else { "" }
            ));
            let hot: Vec<String> = f
                .hot_lines
                .iter()
                .map(|(l, c)| format!("line {l}: {c:.0}"))
                .collect();
            s.push_str(&format!("  hot: {}\n", hot.join(", ")));
        }
        s.push_str(if ok { "OK\n" } else { "FAIL\n" });
        s
    });
    Ok(ok)
}
