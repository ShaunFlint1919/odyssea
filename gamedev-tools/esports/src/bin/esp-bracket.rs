//! esp-bracket: generate, advance and validate single/double elimination brackets.

use clap::Parser;
use gdt_esports::bracket::{self, Bracket, EventIn, ResultsFile};
use gdt_esports::common::{cli, load};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "esp-bracket",
    about = "Single/double elimination brackets: standard seeding, byes, result advancement, integrity checks"
)]
struct Args {
    /// Event file (JSON/TOML): name, format = single|double, grand_final_reset, [[teams]] name/seed/rating.
    #[arg(long, required_unless_present = "check")]
    event: Option<PathBuf>,
    /// Results file: {"results": [{"match": "W1-1", "winner": "...", "score": "2-1"}]}.
    #[arg(long)]
    results: Option<PathBuf>,
    /// Validate a previously exported bracket JSON (`--export`) instead of generating one.
    #[arg(long, conflicts_with = "event")]
    check: Option<PathBuf>,
    /// Override the event format.
    #[arg(long, value_parser = ["single", "double"])]
    format: Option<String>,
    /// Seed for the open draw of teams without seed or rating.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Write the bracket structure (for `--check`) to this file.
    #[arg(long)]
    export: Option<PathBuf>,
    /// Emit JSON instead of ASCII.
    #[arg(long)]
    json: bool,
    /// Write the report here instead of stdout.
    #[arg(long)]
    out: Option<PathBuf>,
}

fn main() -> std::process::ExitCode {
    cli::main(|| {
        let a = Args::parse();
        let b: Bracket = if let Some(p) = &a.check {
            load(p)?
        } else {
            let ev: EventIn = load(a.event.as_ref().unwrap())?;
            let format = match a.format.as_deref() {
                Some("double") => bracket::Format::Double,
                Some(_) => bracket::Format::Single,
                None => ev.format,
            };
            let teams = bracket::seed_teams(&ev.teams, a.seed)?;
            bracket::build(format, teams, ev.grand_final_reset)?
        };
        if let Some(p) = &a.export {
            gdt_esports::common::write_file(p, &cli::json(&b)?)?;
        }
        let structure = bracket::integrity(&b);
        let results: ResultsFile = match &a.results {
            Some(p) => load(p)?,
            None => ResultsFile::default(),
        };
        let mut r = bracket::resolve(&b, &results.results);
        let mut issues = structure;
        issues.append(&mut r.issues);
        r.issues = issues;
        let ok = r.issues.is_empty();
        let text = if a.json {
            cli::json(&serde_json::json!({
                "format": b.format,
                "teams": b.teams,
                "ok": ok,
                "champion": r.champion,
                "placements": r.placements,
                "issues": r.issues,
                "matches": r.matches,
            }))?
        } else {
            let mut s = bracket::render(&b, &r);
            for p in &r.placements {
                s.push_str(&format!("  {:>3}. {} ({})\n", p.place, p.team, p.out_in));
            }
            for i in &r.issues {
                s.push_str(&format!("ISSUE: {i}\n"));
            }
            s.push_str(if ok {
                "bracket OK\n"
            } else {
                "bracket has issues\n"
            });
            s
        };
        cli::emit(&text, a.out.as_deref())?;
        Ok(ok)
    })
}
