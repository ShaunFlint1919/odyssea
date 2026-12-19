//! anim-fsm-lint: validate animation state machines.

use clap::Parser;
use gdt_animation::common::{load_structured, to_json_pretty};
use gdt_animation::fsm::{self, StateMachine};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "anim-fsm-lint",
    version,
    about = "Lint animation state machines (JSON/TOML): unreachable states, dead ends, unknown or mistyped parameters, contradictory conditions, shadowed transitions, blend times"
)]
struct Cli {
    /// State machine files.
    #[arg(required = true)]
    inputs: Vec<PathBuf>,
    /// Treat warnings as failures.
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<u8> {
    let mut code = 0;
    let mut all = Vec::new();
    for path in &cli.inputs {
        let sm: StateMachine = load_structured(path)?;
        let rep = fsm::lint(&sm);
        let sum = fsm::summary(&sm);
        code = code.max(rep.exit_code(cli.strict));
        if cli.json {
            all.push(serde_json::json!({"file": path.display().to_string(), "summary": sum, "report": rep}));
        } else {
            println!(
                "{} '{}': {} states, {} transitions ({} any-state), {} parameters",
                path.display(),
                sm.name,
                sum.states,
                sum.transitions,
                sum.any_state_transitions,
                sum.parameters
            );
            print!("{}", rep.render());
        }
    }
    if cli.json {
        println!("{}", to_json_pretty(&all));
    }
    Ok(code)
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(c) => ExitCode::from(c),
        Err(e) => {
            eprintln!("anim-fsm-lint: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
