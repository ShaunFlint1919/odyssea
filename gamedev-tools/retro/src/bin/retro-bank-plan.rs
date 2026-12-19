//! Memory bank planner: pack assets into banks, minimise cross-bank refs.

use clap::Parser;
use gdt_retro::bank_plan::{load, solve};
use gdt_retro::common::{emit, finish, read_text};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Assign assets to fixed + switchable memory banks (FFD packing with must-be-together groups, then seeded annealing to cut cross-bank references)",
    long_about = "Input TOML: [config] bank_size, switchable_banks, fixed_budget; [[asset]] name, size, fixed, group, deps.\n\
Reports bank usage, every reference between two different switchable banks and references from the fixed bank.\n\n\
Exit codes: 0 plan fits, 1 budget/placement/cross-reference limit violated, 2 usage/IO/parse error."
)]
struct Cli {
    plan: PathBuf,
    /// Annealing iterations.
    #[arg(long, default_value_t = 20000)]
    iterations: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Fail if more switchable-to-switchable references remain.
    #[arg(long)]
    max_cross: Option<usize>,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    finish(real(Cli::parse()))
}

fn real(cli: Cli) -> anyhow::Result<bool> {
    let p = load(&read_text(&cli.plan)?, &cli.plan.display().to_string())?;
    let r = solve(&p, cli.iterations, cli.seed, cli.max_cross)?;
    emit(cli.json, &r, || {
        let mut s = String::new();
        for b in &r.banks {
            let pct = if b.capacity == 0 {
                "   -  ".to_string()
            } else {
                format!("{:>5.1}%", 100.0 * b.used as f32 / b.capacity as f32)
            };
            s.push_str(&format!(
                "{:<8} {:>6}/{:<6} {pct}  {}\n",
                b.bank,
                b.used,
                b.capacity,
                b.assets.join(", ")
            ));
        }
        s.push_str(&format!(
            "{} switchable banks used; cross-bank refs {} (greedy {}), fixed->switchable refs {}\n",
            r.banks_used, r.cross_bank_count, r.greedy_cross, r.fixed_to_switchable
        ));
        for x in &r.cross_bank_refs {
            s.push_str(&format!(
                "  {} ({}) -> {} ({})\n",
                x.from, x.from_bank, x.to, x.to_bank
            ));
        }
        for p in &r.problems {
            s.push_str(&format!("FAIL: {p}\n"));
        }
        if r.ok {
            s.push_str("OK\n");
        }
        s
    });
    Ok(r.ok)
}
