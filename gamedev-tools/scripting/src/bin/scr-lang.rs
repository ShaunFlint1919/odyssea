//! scr-lang: run, check and disassemble `scr` gameplay scripts.

use anyhow::Result;
use clap::{Parser, Subcommand};
use gdt_scripting::cli::{self, EXIT_CHECK, EXIT_OK};
use gdt_scripting::diag::Diagnostic;
use gdt_scripting::lang::{self, host::DemoHost, Limits, Outcome, Vm};
use serde_json::json;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "scr-lang",
    about = "Run, check and disassemble scr gameplay scripts"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
    /// Emit machine-readable JSON.
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Compile and execute a script with the deterministic demo host.
    Run {
        file: PathBuf,
        /// Instruction budget for the whole run.
        #[arg(long, default_value_t = 10_000_000)]
        max_instructions: u64,
        /// Heap allocation budget in bytes.
        #[arg(long, default_value_t = 16 << 20)]
        max_memory: u64,
        /// Maximum call depth.
        #[arg(long, default_value_t = 256)]
        max_depth: u32,
        /// Maximum number of `yield` ticks before the run is stopped.
        #[arg(long, default_value_t = 10_000)]
        max_ticks: u64,
        /// Seed for host.rand().
        #[arg(long, default_value_t = 1)]
        seed: u64,
    },
    /// Parse and compile only, reporting every diagnostic.
    Check { files: Vec<PathBuf> },
    /// Print the compiled bytecode.
    Disasm { file: PathBuf },
}

fn main() {
    cli::run_main(real_main)
}

fn real_main() -> Result<i32> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Check { files } => {
            if files.is_empty() {
                anyhow::bail!("no input files");
            }
            let mut diags = Vec::new();
            for f in &files {
                let src = cli::read(f)?;
                if let Err(d) = lang::build(&f.display().to_string(), &src) {
                    diags.extend(d);
                }
            }
            if cli.json {
                cli::print_json(&json!({"files": files.len(), "diagnostics": diags}));
            } else {
                cli::print_diags(&diags, false);
                if diags.is_empty() {
                    println!("ok: {} file(s) compiled cleanly", files.len());
                }
            }
            Ok(cli::diag_exit(&diags, false))
        }
        Cmd::Disasm { file } => {
            let src = cli::read(&file)?;
            let name = file.display().to_string();
            match lang::build(&name, &src) {
                Ok((_, m)) => {
                    if cli.json {
                        let ops: Vec<String> = m.code.iter().map(|o| format!("{o:?}")).collect();
                        cli::print_json(&json!({
                            "functions": m.funcs.iter().map(|f| json!({"name": f.name, "entry": f.entry, "arity": f.arity, "locals": f.nlocals})).collect::<Vec<_>>(),
                            "globals": m.globals, "hosts": m.hosts, "code": ops,
                        }));
                    } else {
                        print!("{}", m.disasm());
                    }
                    Ok(EXIT_OK)
                }
                Err(d) => {
                    cli::print_diags(&d, cli.json);
                    Ok(EXIT_CHECK)
                }
            }
        }
        Cmd::Run {
            file,
            max_instructions,
            max_memory,
            max_depth,
            max_ticks,
            seed,
        } => {
            let src = cli::read(&file)?;
            let name = file.display().to_string();
            let (_, m) = match lang::build(&name, &src) {
                Ok(x) => x,
                Err(d) => {
                    cli::print_diags(&d, cli.json);
                    return Ok(EXIT_CHECK);
                }
            };
            let limits = Limits {
                max_instructions,
                max_memory,
                max_depth,
                ..Limits::default()
            };
            let mut vm = Vm::new(&m, limits);
            let mut host = DemoHost::new(seed);
            let mut ticks = 0u64;
            let start = std::time::Instant::now();
            let result = loop {
                match vm.resume(&m, &mut host) {
                    Ok(Outcome::Done(v)) => break Ok(v),
                    Ok(Outcome::Yielded) => {
                        ticks += 1;
                        if ticks >= max_ticks {
                            break Err(format!("tick limit of {max_ticks} reached"));
                        }
                    }
                    Err(e) => {
                        break Err(Diagnostic::error(
                            &name,
                            e.line,
                            e.col,
                            "runtime",
                            e.kind.to_string(),
                        )
                        .to_string())
                    }
                }
            };
            let elapsed = start.elapsed();
            let ok = result.is_ok();
            if cli.json {
                cli::print_json(&json!({
                    "ok": ok,
                    "result": result.as_ref().map(|v| v.to_json()).unwrap_or(serde_json::Value::Null),
                    "error": result.as_ref().err(),
                    "output": vm.output, "host_log": host.log,
                    "instructions": vm.instructions, "heap_bytes": vm.heap_bytes,
                    "ticks": ticks, "elapsed_us": elapsed.as_micros() as u64,
                }));
            } else {
                for line in &vm.output {
                    println!("{line}");
                }
                for line in &host.log {
                    println!("[host] {line}");
                }
                match &result {
                    Ok(v) => println!("=> {v}"),
                    Err(e) => eprintln!("{e}"),
                }
                eprintln!(
                    "({} instructions, {} heap bytes, {} ticks, {:.3} ms)",
                    vm.instructions,
                    vm.heap_bytes,
                    ticks,
                    elapsed.as_secs_f64() * 1e3
                );
            }
            Ok(if ok { EXIT_OK } else { EXIT_CHECK })
        }
    }
}
