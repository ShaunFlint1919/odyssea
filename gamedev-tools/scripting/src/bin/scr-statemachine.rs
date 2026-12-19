//! scr-statemachine: compile, validate and simulate declarative gameplay
//! state machines whose guards and actions use the formula language.

use anyhow::Result;
use clap::{Parser, Subcommand};
use gdt_scripting::cli::{self, EXIT_CHECK, EXIT_OK};
use gdt_scripting::statemachine::compile;
use serde_json::json;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "scr-statemachine",
    about = "Compile, validate and simulate gameplay state machines"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Validate a machine (unknown targets/events, unreachable states,
    /// nondeterministic guards, dead guards, trap states).
    Check {
        file: PathBuf,
        /// Fail on warnings too.
        #[arg(long)]
        strict: bool,
    },
    /// Write the compiled dense transition table as JSON.
    Compile {
        file: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Run an event sequence: `hit hit*3 hp=10 heal`.
    Simulate {
        file: PathBuf,
        /// Event tokens (event, event*N, var=value).
        #[arg(required = true)]
        events: Vec<String>,
        /// Expected final state; exit 1 if it differs.
        #[arg(long)]
        expect: Option<String>,
    },
}

fn main() {
    cli::run_main(real_main)
}

fn real_main() -> Result<i32> {
    let cli = Cli::parse();
    let (file, strict) = match &cli.cmd {
        Cmd::Check { file, strict } => (file.clone(), *strict),
        Cmd::Compile { file, .. } | Cmd::Simulate { file, .. } => (file.clone(), false),
    };
    let src = cli::read(&file)?;
    let fname = file.display().to_string();
    let (machine, diags) = compile(&fname, &src);
    let code = cli::diag_exit(&diags, strict);
    match cli.cmd {
        Cmd::Check { .. } => {
            if cli.json {
                cli::print_json(
                    &json!({"machine": machine.as_ref().map(|m| &m.name), "diagnostics": diags}),
                );
            } else {
                for d in &diags {
                    println!("{d}");
                }
                if let Some(m) = &machine {
                    let n: usize = m.table.iter().map(Vec::len).sum();
                    println!(
                        "{}: {} states, {} events, {} transitions, {} diagnostic(s)",
                        m.name,
                        m.states.len(),
                        m.events.len(),
                        n,
                        diags.len()
                    );
                }
            }
            Ok(code)
        }
        Cmd::Compile { out, .. } => {
            let Some(m) = machine.filter(|_| code == EXIT_OK) else {
                cli::print_diags(&diags, cli.json);
                return Ok(EXIT_CHECK);
            };
            let text = serde_json::to_string_pretty(&m.to_json())?;
            match out {
                Some(p) => {
                    cli::write(&p, text.as_bytes())?;
                    if !cli.json {
                        println!("wrote {}", p.display());
                    }
                }
                None => println!("{text}"),
            }
            Ok(EXIT_OK)
        }
        Cmd::Simulate { events, expect, .. } => {
            let Some(m) = machine.filter(|_| code == EXIT_OK) else {
                cli::print_diags(&diags, cli.json);
                return Ok(EXIT_CHECK);
            };
            let (trace, end, _) = m.simulate(&events).map_err(anyhow::Error::msg)?;
            let ok = expect.as_ref().is_none_or(|e| *e == m.states[end]);
            if cli.json {
                cli::print_json(&json!({"trace": trace, "final": m.states[end], "ok": ok}));
            } else {
                for s in &trace {
                    let vars: Vec<String> =
                        s.vars.iter().map(|(k, v)| format!("{k}={v}")).collect();
                    let arrow = if s.fired { "->" } else { "-x" };
                    println!(
                        "{:<14} {} {arrow} {}  [{}]",
                        s.event,
                        s.from,
                        s.to,
                        vars.join(" ")
                    );
                }
                println!("final state: {}", m.states[end]);
                if let Some(e) = &expect {
                    if !ok {
                        eprintln!("expected final state '{e}'");
                    }
                }
            }
            Ok(if ok { EXIT_OK } else { EXIT_CHECK })
        }
    }
}
