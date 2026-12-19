//! anim-sprite-timeline: validate 2D sprite animation timelines.

use clap::Parser;
use gdt_animation::common::{load_structured, to_json_pretty};
use gdt_animation::sprite::{self, Timeline};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "anim-sprite-timeline",
    version,
    about = "Validate 2D sprite timelines: frame durations, sheet bounds, missing frames, loop/ping-pong cycles, tick alignment, hitbox frames vs attack windows"
)]
struct Cli {
    input: PathBuf,
    /// Print each animation's frame start times.
    #[arg(long)]
    timeline: bool,
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<u8> {
    let t: Timeline = load_structured(&cli.input)?;
    let rep = sprite::lint(&t);
    let sums = sprite::summarize(&t);
    if cli.json {
        println!(
            "{}",
            to_json_pretty(&serde_json::json!({"animations": sums, "report": rep}))
        );
    } else {
        println!(
            "sheet '{}' ({} frames), {} animation(s)",
            t.sheet.name,
            t.sheet.frame_count,
            t.animations.len()
        );
        for (s, a) in sums.iter().zip(&t.animations) {
            println!(
                "  {:<12} {:<9} {:>3} frames  pass {:>7.1} ms  cycle {:>7.1} ms  hitbox frames {}",
                s.name,
                format!("{:?}", s.mode),
                s.frames,
                s.pass_ms,
                s.cycle_ms,
                s.hitbox_frames
            );
            if cli.timeline {
                for (f, st) in a.frames.iter().zip(sprite::frame_starts(a)) {
                    println!(
                        "      {:>7.1} ms  sheet {:>3}  {:>6.1} ms{}",
                        st,
                        f.index,
                        f.duration_ms,
                        if f.hitbox { "  [hitbox]" } else { "" }
                    );
                }
            }
        }
        print!("{}", rep.render());
    }
    Ok(rep.exit_code(cli.strict))
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(c) => ExitCode::from(c),
        Err(e) => {
            eprintln!("anim-sprite-timeline: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
