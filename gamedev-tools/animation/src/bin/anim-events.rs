//! anim-events: lint animation event tracks.

use clap::Parser;
use gdt_animation::common::{load_structured, to_json_pretty};
use gdt_animation::events::{self, EventsFile};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "anim-events",
    version,
    about = "Lint animation event tracks: out-of-range, duplicates, required events per clip tag, footstep timing vs foot-contact curves (explicit or derived from BVH)"
)]
struct Cli {
    input: PathBuf,
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<u8> {
    let mut f: EventsFile = load_structured(&cli.input)?;
    let base = cli.input.parent().map(PathBuf::from).unwrap_or_default();
    for c in &mut f.clips {
        events::derive_curves(c, &base)?;
    }
    let rep = events::lint(&f);
    if cli.json {
        println!("{}", to_json_pretty(&rep));
    } else {
        println!("{}: {} clip(s)", cli.input.display(), f.clips.len());
        for c in &f.clips {
            let onsets: Vec<String> = c
                .curves
                .iter()
                .map(|(n, v)| {
                    let o: Vec<String> = events::contact_onsets(v, c.fps, c.looping)
                        .iter()
                        .map(|t| format!("{t:.3}"))
                        .collect();
                    format!("{n}@[{}]", o.join(","))
                })
                .collect();
            println!(
                "  {:<12} {:.3}s {} event(s) {}",
                c.name,
                c.length,
                c.events.len(),
                onsets.join(" ")
            );
        }
        print!("{}", rep.render());
    }
    Ok(rep.exit_code(cli.strict))
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(c) => ExitCode::from(c),
        Err(e) => {
            eprintln!("anim-events: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
