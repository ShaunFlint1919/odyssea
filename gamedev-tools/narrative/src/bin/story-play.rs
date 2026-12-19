//! story-play: headless player and exhaustive state-space explorer for Tidescript stories.

use anyhow::Context;
use clap::Parser;
use gdt_narrative::common::{run_main, write_output, EXIT_FAIL, EXIT_OK};
use gdt_narrative::play::{explore, load_story, play_scripted, Next, Outcome, Runtime};
use std::io::BufRead;
use std::path::PathBuf;
use std::process::ExitCode;

/// Play or explore a story (.tide source or compiled .json).
///
/// Modes: interactive (default, reads choice numbers from stdin),
/// scripted (`--choices 1,2,1`), or exhaustive exploration (`--explore`)
/// which counts endings and paths and reports softlocks and trap states.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Story file (.tide or compiled .json).
    input: PathBuf,
    /// Comma-separated 1-based choice numbers to play non-interactively.
    #[arg(long, value_delimiter = ',')]
    choices: Option<Vec<usize>>,
    /// Explore every reachable (knot, variables) state.
    #[arg(long)]
    explore: bool,
    /// State cap for --explore.
    #[arg(long, default_value_t = 200_000)]
    max_states: usize,
    /// With --explore: fail unless at least this many distinct endings are reachable.
    #[arg(long)]
    min_endings: Option<usize>,
    /// JSON output.
    #[arg(long)]
    json: bool,
    /// Write the report/transcript to this file instead of stdout.
    #[arg(short, long)]
    output: Option<PathBuf>,
}

fn main() -> ExitCode {
    run_main(|| {
        let cli = Cli::parse();
        let story = load_story(&cli.input)?;
        let rt = Runtime::new(&story)?;
        if cli.explore {
            let r = explore(&rt, cli.max_states);
            let mut fail = !r.softlocks.is_empty() || !r.traps.is_empty() || r.truncated;
            if let Some(min) = cli.min_endings {
                fail |= r.endings.len() < min;
            }
            let text = if cli.json {
                serde_json::to_string_pretty(&r)? + "\n"
            } else {
                let mut s = format!("states: {}\ntransitions: {}\n", r.states, r.transitions);
                s += &format!("distinct endings: {}\n", r.endings.len());
                for (k, n) in &r.endings {
                    s += &format!("  END in '{k}' via {n} transition(s)\n");
                }
                s += &match r.paths {
                    Some(p) => format!("complete paths: {p}\n"),
                    None => "complete paths: unbounded (player-driven loops)\n".into(),
                };
                if r.truncated {
                    s += &format!("TRUNCATED at {} states\n", cli.max_states);
                }
                for (kind, list) in [("softlock", &r.softlocks), ("trap", &r.traps)] {
                    for st in list {
                        let ch: Vec<String> = st.choices.iter().map(|c| c.to_string()).collect();
                        s += &format!(
                            "{kind} in '{}': {} (vars {:?}) — reproduce with --choices {}\n",
                            st.knot,
                            st.reason,
                            st.vars,
                            ch.join(",")
                        );
                    }
                }
                if let Some(min) = cli.min_endings {
                    if r.endings.len() < min {
                        s += &format!(
                            "only {} endings reachable, expected at least {min}\n",
                            r.endings.len()
                        );
                    }
                }
                s
            };
            write_output(cli.output.as_deref(), &text)?;
            return Ok(ExitCode::from(if fail { EXIT_FAIL } else { EXIT_OK }));
        }
        if let Some(choices) = &cli.choices {
            let p = play_scripted(&rt, choices)?;
            let text = if cli.json {
                serde_json::to_string_pretty(&p)? + "\n"
            } else {
                let mut s = p.transcript.join("\n") + "\n";
                s += &match (&p.ending, &p.softlock) {
                    (Some(e), _) => format!("== THE END ({e})\n"),
                    (_, Some(sl)) => format!("== SOFTLOCK: {sl}\n"),
                    _ => "== stopped at a choice (no more scripted choices)\n".into(),
                };
                s
            };
            write_output(cli.output.as_deref(), &text)?;
            return Ok(ExitCode::from(if p.softlock.is_some() {
                EXIT_FAIL
            } else {
                EXIT_OK
            }));
        }
        // Interactive mode.
        let stdin = std::io::stdin();
        let mut lines = stdin.lock().lines();
        let mut st = rt.initial();
        loop {
            let mut tr = Vec::new();
            let out = rt.step(&st, &mut tr);
            for l in &tr {
                println!("{l}");
            }
            match out {
                Outcome::End { knot } => {
                    println!("== THE END ({knot})");
                    return Ok(ExitCode::from(EXIT_OK));
                }
                Outcome::Softlock { knot, reason } => {
                    println!("== SOFTLOCK in '{knot}': {reason}");
                    return Ok(ExitCode::from(EXIT_FAIL));
                }
                Outcome::Choices { options, .. } => {
                    for (i, o) in options.iter().enumerate() {
                        println!("  [{}] {}", i + 1, o.label);
                    }
                    let pick = loop {
                        print!("> ");
                        std::io::Write::flush(&mut std::io::stdout())?;
                        let Some(line) = lines.next() else {
                            println!("\n(end of input)");
                            return Ok(ExitCode::from(EXIT_OK));
                        };
                        let line = line.context("reading stdin")?;
                        match line.trim().parse::<usize>() {
                            Ok(n) if (1..=options.len()).contains(&n) => break n,
                            _ if line.trim() == "q" => return Ok(ExitCode::from(EXIT_OK)),
                            _ => println!("enter 1..{} (or q)", options.len()),
                        }
                    };
                    match &options[pick - 1].next {
                        Next::Knot(s) => st = s.clone(),
                        Next::End { knot } => {
                            println!("== THE END ({knot})");
                            return Ok(ExitCode::from(EXIT_OK));
                        }
                    }
                }
            }
        }
    })
}
