//! esp-swiss: Swiss-system pairing, standings with tiebreakers, and history checks.

use clap::{Parser, Subcommand};
use gdt_esports::common::{cli, load, round};
use gdt_esports::swiss::{self, Event};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "esp-swiss",
    about = "Swiss-system pairing (score groups, no rematches, side balance, floats) and tiebreak standings"
)]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
    /// Seed for ordering players with equal score and rating.
    #[arg(long, global = true, default_value_t = 1)]
    seed: u64,
    /// Backtracking node limit for the pairing search.
    #[arg(long, global = true, default_value_t = 500_000)]
    node_limit: usize,
    /// Emit JSON.
    #[arg(long, global = true)]
    json: bool,
    /// Write the report here instead of stdout.
    #[arg(long, global = true)]
    out: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Pair the next round (exit 1 if the history is invalid or no legal pairing exists).
    Pair { event: PathBuf },
    /// Standings with Buchholz, Buchholz cut-1, Sonneborn-Berger and OMW%.
    Standings { event: PathBuf },
    /// Validate the history: rematches, double bookings, side streaks/imbalance, results.
    Check { event: PathBuf },
    /// Play N more rounds with Elo-based outcomes and print the final standings.
    Simulate {
        event: PathBuf,
        #[arg(long, default_value_t = 5)]
        rounds: usize,
        /// Probability band of draws around the expected score.
        #[arg(long, default_value_t = 0.1)]
        draw: f64,
        /// Also write the simulated event (with rounds) to this file.
        #[arg(long)]
        save: Option<PathBuf>,
    },
}

fn table(rows: &[swiss::Standing]) -> String {
    let mut s = format!(
        "{:>4}  {:<20} {:>5} {:>6} {:>6} {:>6} {:>7}\n",
        "rank", "player", "pts", "buch", "cut1", "sb", "omw%"
    );
    for r in rows {
        s.push_str(&format!(
            "{:>4}  {:<20} {:>5} {:>6} {:>6} {:>6} {:>7.2}\n",
            r.rank,
            r.name,
            r.score,
            r.buchholz,
            r.buchholz_cut1,
            round(r.sonneborn_berger, 2),
            r.omw_pct
        ));
    }
    s
}

fn main() -> std::process::ExitCode {
    cli::main(|| {
        let a = Args::parse();
        let (text, ok) = match &a.cmd {
            Cmd::Pair { event } => {
                let ev: Event = load(event)?;
                let st = swiss::replay(&ev)?;
                if !st.issues.is_empty() {
                    let t = if a.json {
                        cli::json(&serde_json::json!({"ok": false, "issues": st.issues}))?
                    } else {
                        st.issues.iter().map(|i| format!("ISSUE: {i}\n")).collect()
                    };
                    (t, false)
                } else {
                    match swiss::pair_next(&ev, &st, a.seed, a.node_limit) {
                        Ok(next) => {
                            let t = if a.json {
                                cli::json(&next)?
                            } else {
                                let mut s = format!("Round {} pairings\n", next.round);
                                for b in &next.boards {
                                    s.push_str(&format!(
                                        "  board {:>2}: {:<20} ({}) vs {:<20} ({}){}\n",
                                        b.board,
                                        b.a,
                                        b.a_score,
                                        b.b,
                                        b.b_score,
                                        if b.float { "  [float]" } else { "" }
                                    ));
                                }
                                if let Some(b) = &next.bye {
                                    s.push_str(&format!("  bye: {b}\n"));
                                }
                                s.push_str(&format!(
                                    "floats: {}, search nodes: {}\n",
                                    next.floats, next.search_nodes
                                ));
                                s
                            };
                            (t, true)
                        }
                        Err(e) => (format!("NO PAIRING: {e}\n"), false),
                    }
                }
            }
            Cmd::Standings { event } => {
                let ev: Event = load(event)?;
                let st = swiss::replay(&ev)?;
                let rows = swiss::standings(&ev, &st);
                let t = if a.json {
                    cli::json(&serde_json::json!({"standings": rows, "issues": st.issues}))?
                } else {
                    table(&rows)
                };
                (t, true)
            }
            Cmd::Check { event } => {
                let ev: Event = load(event)?;
                let st = swiss::replay(&ev)?;
                let ok = st.issues.is_empty();
                let t = if a.json {
                    cli::json(
                        &serde_json::json!({"ok": ok, "rounds": ev.rounds.len(), "issues": st.issues}),
                    )?
                } else {
                    let mut s: String = st.issues.iter().map(|i| format!("ISSUE: {i}\n")).collect();
                    s.push_str(&format!(
                        "{} rounds, {} players: {}\n",
                        ev.rounds.len(),
                        ev.players.len(),
                        if ok { "OK" } else { "FAILED" }
                    ));
                    s
                };
                (t, ok)
            }
            Cmd::Simulate {
                event,
                rounds,
                draw,
                save,
            } => {
                let ev: Event = load(event)?;
                let done = swiss::simulate(ev, *rounds, *draw, a.seed, a.node_limit)?;
                if let Some(p) = save {
                    gdt_esports::common::write_file(p, &cli::json(&done)?)?;
                }
                let st = swiss::replay(&done)?;
                let rows = swiss::standings(&done, &st);
                let ok = st.issues.is_empty();
                let t = if a.json {
                    cli::json(
                        &serde_json::json!({"ok": ok, "standings": rows, "issues": st.issues}),
                    )?
                } else {
                    table(&rows)
                };
                (t, ok)
            }
        };
        cli::emit(&text, a.out.as_deref())?;
        Ok(ok)
    })
}
