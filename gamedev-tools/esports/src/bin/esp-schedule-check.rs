//! esp-schedule-check: broadcast schedule validator and greedy fixer.

use clap::Parser;
use gdt_esports::common::{cli, load, write_file};
use gdt_esports::schedule::{self, Schedule};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "esp-schedule-check",
    about = "Broadcast schedule validator: stream overlaps, double-booking, turnaround, daily caps, regional viewing windows"
)]
struct Args {
    /// Schedule (TOML/JSON): rules, [regions.X] utc_offset_h/window, [[teams]] name/region, [[matches]].
    schedule: PathBuf,
    /// Treat viewing-window warnings as failures.
    #[arg(long)]
    strict: bool,
    /// Re-slot matches greedily and check the fixed schedule instead.
    #[arg(long)]
    fix: bool,
    /// Time grid for the fixer (minutes).
    #[arg(long, default_value_t = 15)]
    step: i64,
    /// How far the fixer may push a match (hours).
    #[arg(long, default_value_t = 72)]
    horizon: i64,
    /// Seed for the fixer's tie-break order.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Write the fixed schedule here (JSON).
    #[arg(long)]
    save: Option<PathBuf>,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    out: Option<PathBuf>,
}

fn main() -> std::process::ExitCode {
    cli::main(|| {
        let a = Args::parse();
        let original: Schedule = load(&a.schedule)?;
        let s = if a.fix {
            schedule::fix(&original, a.step, a.horizon, a.seed)?
        } else {
            original.clone()
        };
        if let Some(p) = &a.save {
            write_file(p, &cli::json(&s)?)?;
        }
        let findings = schedule::check(&s)?;
        let errors = findings.iter().filter(|f| f.severity == "error").count();
        let warns = findings.len() - errors;
        let ok = errors == 0 && (!a.strict || warns == 0);
        let share = schedule::friendly_share(&s)?;
        let text = if a.json {
            cli::json(&serde_json::json!({
                "ok": ok,
                "errors": errors,
                "warnings": warns,
                "viewer_friendly_share": gdt_esports::common::round(share, 4),
                "findings": findings,
                "schedule": if a.fix { Some(&s) } else { None },
            }))?
        } else {
            let mut o = String::new();
            if a.fix {
                o.push_str("fixed schedule:\n");
                let mut idx: Vec<usize> = (0..s.matches.len()).collect();
                idx.sort_by(|&x, &y| {
                    s.matches[x]
                        .start
                        .cmp(&s.matches[y].start)
                        .then(s.matches[x].stream.cmp(&s.matches[y].stream))
                });
                for i in idx {
                    let m = &s.matches[i];
                    let moved = m.start != original.matches[i].start
                        || m.stream != original.matches[i].stream;
                    o.push_str(&format!(
                        "  {} {:<8} {:<6} {} vs {}{}\n",
                        m.start,
                        m.stream,
                        m.id,
                        m.teams.first().map(String::as_str).unwrap_or("?"),
                        m.teams.get(1).map(String::as_str).unwrap_or("?"),
                        if moved { "  (moved)" } else { "" }
                    ));
                }
            }
            for f in &findings {
                o.push_str(&format!(
                    "{} [{}] {}\n",
                    f.severity.to_uppercase(),
                    f.rule,
                    f.message
                ));
            }
            o.push_str(&format!(
                "{} matches: {errors} errors, {warns} warnings, {:.1}% viewer-friendly\n{}\n",
                s.matches.len(),
                share * 100.0,
                if ok { "schedule OK" } else { "schedule FAILED" }
            ));
            o
        };
        cli::emit(&text, a.out.as_deref())?;
        Ok(ok)
    })
}
