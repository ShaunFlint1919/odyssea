//! ai-perception: sight-cone / line-of-sight / hearing tester for designer test cases.

use clap::{Parser, Subcommand};
use gdt_ai::common::{cli, load_json, resolve_relative, Grid};
use gdt_ai::pathbench::Searcher;
use gdt_ai::perception::{coverage, perceive, Sense, Suite};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "ai-perception",
    about = "Sight cone + LOS + hearing checks against designer expectations"
)]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
    /// Emit JSON.
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run every case in a suite; fail on any mismatch.
    Test { suite: PathBuf },
    /// Render what one observer of the suite can see.
    Coverage {
        suite: PathBuf,
        #[arg(long)]
        observer: String,
        /// Write the ASCII map here instead of stdout.
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

fn sense(s: Sense) -> &'static str {
    match s {
        Sense::Seen => "seen",
        Sense::Heard => "heard",
        Sense::Unnoticed => "unnoticed",
    }
}

fn run(a: Args) -> anyhow::Result<cli::Outcome> {
    match a.cmd {
        Cmd::Test { suite } => {
            let s: Suite = load_json(&suite)?;
            let grid = Grid::load(&resolve_relative(&suite, &s.map))?;
            let mut search = Searcher::new(&grid);
            let mut rows = Vec::new();
            let mut fails = 0;
            for c in &s.cases {
                let obs = s.observers.get(&c.observer).ok_or_else(|| {
                    anyhow::anyhow!("case {:?}: unknown observer {:?}", c.name, c.observer)
                })?;
                for p in [obs.pos, c.target] {
                    if p.0 >= grid.width || p.1 >= grid.height {
                        anyhow::bail!("case {:?}: {p:?} outside the map", c.name);
                    }
                }
                let p = perceive(&grid, &mut search, obs, c.target, c.noise);
                let ok = p.result == c.expect;
                fails += usize::from(!ok);
                if !a.json {
                    let why = if p.result == Sense::Seen {
                        String::new()
                    } else {
                        format!(
                            " (dist {:.1}{}, angle {:.0}{}, los {})",
                            p.distance,
                            if p.in_range { "" } else { " out of range" },
                            p.angle_off,
                            if p.in_cone { "" } else { " outside cone" },
                            p.los
                        )
                    };
                    println!(
                        "  {} {:40} expected {:9} got {}{why}",
                        if ok { "ok  " } else { "FAIL" },
                        c.name,
                        sense(c.expect),
                        sense(p.result)
                    );
                }
                rows.push(
                    serde_json::json!({"name": c.name, "expect": c.expect, "percept": p, "ok": ok}),
                );
            }
            if a.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &serde_json::json!({"cases": rows, "failures": fails, "ok": fails == 0})
                    )?
                );
            } else {
                println!(
                    "{}: {} cases, {} failures",
                    suite.display(),
                    s.cases.len(),
                    fails
                );
                println!("{}", if fails == 0 { "PASS" } else { "FAIL" });
            }
            Ok((fails == 0).into())
        }
        Cmd::Coverage {
            suite,
            observer,
            out,
        } => {
            let s: Suite = load_json(&suite)?;
            let grid = Grid::load(&resolve_relative(&suite, &s.map))?;
            let obs = s
                .observers
                .get(&observer)
                .ok_or_else(|| anyhow::anyhow!("unknown observer {observer:?}"))?;
            let (ascii, n) = coverage(&grid, obs);
            if a.json {
                println!(
                    "{}",
                    serde_json::json!({"observer": observer, "visible_cells": n, "map": ascii})
                );
            } else {
                cli::emit(out.as_deref(), ascii.trim_end())?;
                println!("{observer}: {n} visible cells");
            }
            Ok(cli::Outcome::Pass)
        }
    }
}

fn main() -> std::process::ExitCode {
    cli::finish(run(Args::parse()))
}
