//! esp-roundrobin: circle-method round-robin scheduler and constraint checker.

use clap::Parser;
use gdt_esports::common::{cli, load, write_file};
use gdt_esports::roundrobin::{self, Config, Schedule};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "esp-roundrobin",
    about = "Round-robin scheduler (circle method, min breaks, venues/slots, rest days) and constraint checker"
)]
struct Args {
    /// League config (TOML/JSON): start_date, days_between_rounds, slots, parallel, double,
    /// min_rest_days, max_consecutive, [[teams]] name/venue/unavailable.
    config: PathBuf,
    /// Check this schedule JSON ({"matches": [...]}) instead of generating one.
    #[arg(long)]
    check: Option<PathBuf>,
    /// Seed for the draw of circle positions.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Write the generated schedule JSON here.
    #[arg(long)]
    save: Option<PathBuf>,
    /// Emit JSON.
    #[arg(long)]
    json: bool,
    /// Write the report here instead of stdout.
    #[arg(long)]
    out: Option<PathBuf>,
}

fn main() -> std::process::ExitCode {
    cli::main(|| {
        let a = Args::parse();
        let cfg: Config = load(&a.config)?;
        let (schedule, generated) = match &a.check {
            Some(p) => (load::<Schedule>(p)?, None),
            None => {
                let g = roundrobin::generate(&cfg, a.seed)?;
                (g.schedule.clone(), Some(g))
            }
        };
        if let Some(p) = &a.save {
            write_file(p, &cli::json(&schedule)?)?;
        }
        let violations = roundrobin::check(&cfg, &schedule)?;
        let ok = violations.is_empty();
        let text = if a.json {
            cli::json(&serde_json::json!({
                "ok": ok,
                "violations": violations,
                "generated": generated,
            }))?
        } else {
            let mut s = String::new();
            if let Some(g) = &generated {
                let mut cur = 0;
                for m in &g.schedule.matches {
                    if m.round != cur {
                        cur = m.round;
                        s.push_str(&format!("Round {cur}\n"));
                    }
                    s.push_str(&format!(
                        "  {}  {:<18} vs {:<18} @ {}\n",
                        m.start, m.home, m.away, m.venue
                    ));
                }
                s.push_str(&format!(
                    "breaks: {} total ({}), round order {:?}\n",
                    g.total_breaks,
                    g.breaks
                        .iter()
                        .map(|(k, v)| format!("{k}={v}"))
                        .collect::<Vec<_>>()
                        .join(", "),
                    g.round_order
                ));
            }
            for v in &violations {
                s.push_str(&format!("VIOLATION: {v}\n"));
            }
            s.push_str(&format!(
                "{} matches checked: {}\n",
                schedule.matches.len(),
                if ok { "OK" } else { "FAILED" }
            ));
            s
        };
        cli::emit(&text, a.out.as_deref())?;
        Ok(ok)
    })
}
