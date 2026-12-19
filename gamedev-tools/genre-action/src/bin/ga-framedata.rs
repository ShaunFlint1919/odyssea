//! ga-framedata: fighting-game frame data analyzer.
use clap::Parser;
use gdt_genre_action::common::load_config;
use gdt_genre_action::framedata::{analyze, Character};
use std::path::PathBuf;

/// Compute on-hit/on-block advantage, punish tables and string gaps, and check
/// designer intent (moves marked safe, strings marked blockstring/frametrap).
#[derive(Parser)]
#[command(name = "ga-framedata", version)]
struct Cli {
    /// Attacker character file (TOML or JSON).
    character: PathBuf,
    /// Defender character for punishes (default: mirror match).
    #[arg(long)]
    vs: Option<PathBuf>,
    /// Fail if any move is worse than -N on block.
    #[arg(long)]
    max_unsafe: Option<i64>,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let att: Character = load_config(&cli.character)?;
    att.validate()?;
    let def: Character = match &cli.vs {
        Some(p) => load_config(p)?,
        None => att.clone(),
    };
    def.validate()?;
    let r = analyze(&att, &def, cli.max_unsafe);
    let ok = r.violations.is_empty();
    if cli.json {
        gdt_genre_action::print_json(&serde_json::json!({ "report": r, "ok": ok }))?;
    } else {
        println!(
            "{} vs {} (fastest defender move {}f)",
            att.name, def.name, r.fastest_defender_startup
        );
        println!(
            "{:<16} {:>4} {:>5} {:>6} {:>8}  punish (fastest / best)",
            "move", "st", "total", "onhit", "onblock"
        );
        for m in &r.moves {
            let p = match (&m.fastest_punish, &m.best_punish) {
                (Some(f), Some((b, d))) => format!("{f} / {b} ({d})"),
                _ => "safe".into(),
            };
            println!(
                "{:<16} {:>4} {:>5} {:>+6} {:>+8}  {p}",
                m.name, m.startup, m.total, m.on_hit, m.on_block
            );
        }
        for s in &r.strings {
            println!(
                "string {} (expect {}): {}",
                s.name,
                s.expect,
                if s.ok { "ok" } else { "MISMATCH" }
            );
            for g in &s.gaps {
                println!(
                    "  {} -> {}: adv {:+}, gap {} => {}",
                    g.after, g.before, g.advantage, g.gap, g.kind
                );
            }
        }
        for v in &r.violations {
            println!("FAIL: {v}");
        }
        if ok {
            println!("PASS");
        }
    }
    Ok(ok)
}

fn main() -> std::process::ExitCode {
    gdt_genre_action::finish(run(Cli::parse()))
}
