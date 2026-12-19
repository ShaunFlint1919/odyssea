//! ga-rhythm: rhythm chart validator and difficulty rater.
use clap::Parser;
use gdt_genre_action::common::load_config;
use gdt_genre_action::rhythm::{analyze, Chart, Limits};
use std::path::PathBuf;

/// Check a chart for off-grid notes and impossible hand patterns and rate its
/// difficulty (density, stamina, jacks, chords) against the declared value.
#[derive(Parser)]
#[command(name = "ga-rhythm", version)]
struct Cli {
    /// Chart file (TOML or JSON).
    chart: PathBuf,
    /// Max distance from the beat grid in ms.
    #[arg(long, default_value_t = 3.0)]
    tolerance_ms: f64,
    /// Fastest playable same-lane repeat in ms.
    #[arg(long, default_value_t = 70.0)]
    min_jack_ms: f64,
    /// Fingers available per hand.
    #[arg(long, default_value_t = 2)]
    fingers: u32,
    /// Allowed difference between declared and rated difficulty.
    #[arg(long, default_value_t = 1.5)]
    rating_tolerance: f64,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    let c: Chart = load_config(&cli.chart)?;
    let lim = Limits {
        grid_tolerance_ms: cli.tolerance_ms,
        min_jack_ms: cli.min_jack_ms,
        fingers_per_hand: cli.fingers,
        rating_tolerance: cli.rating_tolerance,
    };
    let r = analyze(&c, lim)?;
    let ok = r.off_grid.is_empty() && r.impossible.is_empty() && r.rating_mismatch.is_none();
    if cli.json {
        gdt_genre_action::print_json(&serde_json::json!({ "report": r, "ok": ok }))?;
    } else {
        println!(
            "{} — {} notes over {:.1}s at {} BPM",
            r.title, r.notes, r.length_s, c.bpm
        );
        println!(
            "avg {:.2} nps, peak {:.0} nps, stamina {:.1}s, jacks {}, chords {}",
            r.avg_nps, r.peak_nps, r.longest_stamina_s, r.jacks, r.chords
        );
        println!(
            "rating {:.1}/10{}",
            r.rating,
            c.declared_difficulty
                .map(|d| format!(" (declared {d})"))
                .unwrap_or_default()
        );
        for o in &r.off_grid {
            println!("FAIL off-grid: {o}");
        }
        for i in &r.impossible {
            println!("FAIL impossible: {i}");
        }
        if let Some(m) = &r.rating_mismatch {
            println!("FAIL rating: {m}");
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
