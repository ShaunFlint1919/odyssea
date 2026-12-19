//! anim-ik: FABRIK / CCD IK bench.

use clap::{Parser, Subcommand};
use gdt_animation::common::{load_structured, to_json_pretty, write_text};
use gdt_animation::ik::{self, IkFile, Solver};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "anim-ik",
    version,
    about = "IK bench: FABRIK and CCD solvers with cone joint limits; reports convergence, iterations, limit/length violations"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Solve every chain's target. Exits 1 if a reachable target fails to converge.
    Solve {
        input: PathBuf,
        /// Solvers to run (default: both).
        #[arg(long, value_enum)]
        solver: Vec<Solver>,
        /// Also fail on unreachable targets.
        #[arg(long)]
        strict: bool,
        /// Write solved poses as JSON.
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Benchmark solvers on seeded random targets inside each chain's reach.
    Bench {
        input: PathBuf,
        #[arg(long, default_value_t = 200)]
        samples: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long)]
        json: bool,
    },
}

fn solvers(v: Vec<Solver>) -> Vec<Solver> {
    if v.is_empty() {
        vec![Solver::Fabrik, Solver::Ccd]
    } else {
        v
    }
}

fn run(cli: Cli) -> anyhow::Result<u8> {
    match cli.cmd {
        Cmd::Solve {
            input,
            solver,
            strict,
            output,
            json,
        } => {
            let f: IkFile = load_structured(&input)?;
            let mut sols = Vec::new();
            let mut code = 0;
            for c in &f.chains {
                for s in solvers(solver.clone()) {
                    let sol = ik::solve(c, s, f.tolerance, f.max_iterations)?;
                    let fail = (sol.reachable && !sol.converged)
                        || (strict && !sol.reachable)
                        || sol.max_length_error > 1e-6 * (1.0 + sol.joints.len() as f64)
                        || sol.max_limit_violation_deg > 0.01;
                    if fail {
                        code = 1;
                    }
                    if !json {
                        println!(
                            "{:<12} {:<7} reachable={:<5} converged={:<5} iters={:<4} error={:.5} len_err={:.2e} limit_viol={:.3}deg{}",
                            sol.chain, format!("{:?}", sol.solver).to_lowercase(), sol.reachable, sol.converged,
                            sol.iterations, sol.error, sol.max_length_error, sol.max_limit_violation_deg,
                            if fail { "  FAIL" } else { "" }
                        );
                    }
                    sols.push(sol);
                }
            }
            if json {
                println!("{}", to_json_pretty(&sols));
            }
            if let Some(o) = output {
                write_text(&o, &to_json_pretty(&sols))?;
            }
            Ok(code)
        }
        Cmd::Bench {
            input,
            samples,
            seed,
            json,
        } => {
            let f: IkFile = load_structured(&input)?;
            let mut out = Vec::new();
            for c in &f.chains {
                for s in [Solver::Fabrik, Solver::Ccd] {
                    let b = ik::bench(c, s, samples, seed, f.tolerance, f.max_iterations)?;
                    if !json {
                        println!(
                            "{:<12} {:<7} converged {:>4}/{:<4} mean iters {:>6.2} max {:>4} mean err {:.5}",
                            b.chain, format!("{:?}", b.solver).to_lowercase(), b.converged, b.samples,
                            b.mean_iterations, b.max_iterations_used, b.mean_error
                        );
                    }
                    out.push(b);
                }
            }
            if json {
                println!("{}", to_json_pretty(&out));
            }
            Ok(0)
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(c) => ExitCode::from(c),
        Err(e) => {
            eprintln!("anim-ik: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
