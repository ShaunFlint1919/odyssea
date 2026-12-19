use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_world::common::{parse_json, read_text};
use gdt_world::reach::{check, Level};

/// Level connectivity and progression checker. Explores every (room, inventory) state to
/// find unreachable rooms, unobtainable or self-locked keys, one-way softlocks and the
/// minimal item pickup order. Exits 1 on any progression problem.
#[derive(Parser, Debug)]
#[command(name = "world-reach", version)]
struct Args {
    /// Level graph JSON (start, goal, rooms, edges, items).
    level: PathBuf,
    /// Abort if the state space grows beyond this many states.
    #[arg(long, default_value_t = 2_000_000)]
    max_states: usize,
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    let level: Level = parse_json(&read_text(&a.level)?)?;
    let r = check(&level, a.max_states)?;
    if a.json {
        gdt_world::cli::print_json(&r)?;
    } else {
        println!(
            "{}: {} states explored",
            a.level.display(),
            r.states_explored
        );
        println!("goal reachable: {}", r.goal_reachable);
        if let Some(o) = &r.minimal_item_order {
            println!(
                "minimal item order ({}): {}",
                o.len(),
                if o.is_empty() {
                    "-".into()
                } else {
                    o.join(" -> ")
                }
            );
        }
        for s in &r.softlocks {
            println!(
                "  softlock: in '{}' holding [{}]",
                s.room,
                s.inventory.join(", ")
            );
        }
        for e in &r.errors {
            println!("FAIL: {e}");
        }
        if r.ok {
            println!("ok");
        }
    }
    Ok(r.ok)
}

fn main() -> ExitCode {
    gdt_world::cli::finish(run())
}
