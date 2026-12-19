//! be-leaderboard: leaderboard storage benchmark, brute-force verifier and
//! published-rank auditor.

use anyhow::{bail, Context};
use clap::{Parser, Subcommand};
use gdt_backend::cli::{emit, run, verdict};
use gdt_backend::common::read_file;
use gdt_backend::leaderboard::{self, Board, Brute, Mix, Treap, ENGINES};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

#[derive(Parser)]
#[command(
    name = "be-leaderboard",
    version,
    about = "Benchmark skip list vs sorted Vec vs order-statistic treap for rank, top-N and around-me queries; verify against brute force"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Args, Clone)]
struct Work {
    #[arg(long, default_value_t = 100_000)]
    players: u32,
    #[arg(long, default_value_t = 500_000)]
    ops: usize,
    /// Percent of rank queries
    #[arg(long, default_value_t = 20)]
    rank_pct: u64,
    #[arg(long, default_value_t = 5)]
    top_pct: u64,
    #[arg(long, default_value_t = 5)]
    around_pct: u64,
    #[arg(long, default_value_t = 1)]
    remove_pct: u64,
    #[arg(long, default_value_t = 1)]
    seed: u64,
}

impl Work {
    fn mix(&self) -> anyhow::Result<Mix> {
        let m = Mix {
            rank: self.rank_pct,
            top: self.top_pct,
            around: self.around_pct,
            remove: self.remove_pct,
        };
        if m.rank + m.top + m.around + m.remove > 100 {
            bail!("query percentages exceed 100");
        }
        Ok(m)
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Time every engine on the same workload; exit 1 if their answers differ
    Bench {
        #[command(flatten)]
        work: Work,
        /// Comma-separated engines (sorted-vec, skip-list, treap)
        #[arg(long, default_value = "sorted-vec,skip-list,treap")]
        engines: String,
        #[arg(long)]
        json: bool,
    },
    /// Check every engine against a brute-force oracle on a small workload
    Verify {
        #[command(flatten)]
        work: Work,
        #[arg(long)]
        json: bool,
    },
    /// Audit a published leaderboard: scores CSV (player,score) vs ranks CSV (player,rank, 1-based)
    Check {
        #[arg(long)]
        scores: PathBuf,
        #[arg(long)]
        ranks: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

fn csv_pairs(path: &Path) -> anyhow::Result<Vec<(u32, i64)>> {
    let text = read_file(path)?;
    let mut out = vec![];
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty()
            || line.starts_with('#')
            || (i == 0 && line.chars().next().is_some_and(char::is_alphabetic))
        {
            continue;
        }
        let (a, b) = line
            .split_once(',')
            .with_context(|| format!("{}:{}: expected two columns", path.display(), i + 1))?;
        let a = a
            .trim()
            .trim_start_matches('p')
            .parse::<u32>()
            .with_context(|| format!("{}:{}: bad player id", path.display(), i + 1))?;
        let b = b
            .trim()
            .parse::<i64>()
            .with_context(|| format!("{}:{}: bad number", path.display(), i + 1))?;
        out.push((a, b));
    }
    Ok(out)
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    run(|| match cli.cmd {
        Cmd::Bench {
            work,
            engines,
            json,
        } => {
            let (fill, ops) = leaderboard::workload(work.players, work.ops, work.mix()?, work.seed);
            let mut rows = vec![];
            for name in engines.split(',').map(str::trim) {
                let mut b = leaderboard::make(name, work.seed)
                    .with_context(|| format!("unknown engine {name}"))?;
                let t = Instant::now();
                let sum = leaderboard::execute(b.as_mut(), &fill, &ops);
                let secs = t.elapsed().as_secs_f64();
                rows.push(json!({"engine": name, "seconds": secs, "ns_per_op": secs * 1e9 / (fill.len() + ops.len()) as f64, "checksum": format!("{sum:016x}")}));
            }
            let same = rows
                .windows(2)
                .all(|w| w[0]["checksum"] == w[1]["checksum"]);
            emit(
                json,
                &json!({"players": work.players, "ops": ops.len(), "identical": same, "results": rows}),
                || {
                    let mut s = format!(
                        "be-leaderboard bench: {} players, {} ops (+{} fill)\n",
                        work.players,
                        ops.len(),
                        fill.len()
                    );
                    for r in &rows {
                        s += &format!(
                            "  {:<11} {:>8.3}s {:>9.1} ns/op  checksum {}\n",
                            r["engine"].as_str().unwrap_or(""),
                            r["seconds"].as_f64().unwrap_or(0.0),
                            r["ns_per_op"].as_f64().unwrap_or(0.0),
                            r["checksum"].as_str().unwrap_or("")
                        );
                    }
                    s += &format!("answers identical across engines: {same}\n");
                    s
                },
            )?;
            Ok(same)
        }
        Cmd::Verify { work, json } => {
            let (fill, ops) = leaderboard::workload(work.players, work.ops, work.mix()?, work.seed);
            let oracle = leaderboard::execute(&mut Brute::default(), &fill, &ops);
            let mut rows = vec![];
            for name in ENGINES {
                let mut b = leaderboard::make(name, work.seed).expect("known");
                let sum = leaderboard::execute(b.as_mut(), &fill, &ops);
                rows.push(json!({"engine": name, "matches_oracle": sum == oracle}));
            }
            let ok = rows.iter().all(|r| r["matches_oracle"] == true);
            emit(
                json,
                &json!({"ok": ok, "oracle": format!("{oracle:016x}"), "engines": rows}),
                || {
                    let mut s = format!(
                        "be-leaderboard verify: {} players, {} ops vs brute force\n",
                        work.players,
                        ops.len()
                    );
                    for r in &rows {
                        s += &format!(
                            "  {:<11} {}\n",
                            r["engine"].as_str().unwrap_or(""),
                            verdict(r["matches_oracle"] == true)
                        );
                    }
                    s
                },
            )?;
            Ok(ok)
        }
        Cmd::Check {
            scores,
            ranks,
            json,
        } => {
            let scores = csv_pairs(&scores)?;
            let ranks = csv_pairs(&ranks)?;
            let mut board = Treap::new(7);
            for &(id, s) in &scores {
                board.upsert(id, s);
            }
            let mut bad = vec![];
            for &(id, published) in &ranks {
                match board.rank(id) {
                    Some(r) if r as i64 + 1 == published => {}
                    Some(r) => bad.push(format!(
                        "p{id}: published rank {published}, actual {}",
                        r + 1
                    )),
                    None => bad.push(format!("p{id}: ranked {published} but has no score")),
                }
            }
            let ok = bad.is_empty();
            let mut top = vec![];
            board.top(5, &mut top);
            emit(
                json,
                &json!({"ok": ok, "players": board.len(), "checked": ranks.len(), "mismatches": bad, "top": top}),
                || {
                    let mut s = format!(
                        "be-leaderboard check: {} players, {} published ranks\n",
                        board.len(),
                        ranks.len()
                    );
                    for (i, (id, sc)) in top.iter().enumerate() {
                        s += &format!("  #{} p{id} {sc}\n", i + 1);
                    }
                    for b in &bad {
                        s += &format!("  MISMATCH {b}\n");
                    }
                    s += &format!("{}\n", verdict(ok));
                    s
                },
            )?;
            Ok(ok)
        }
    })
}
