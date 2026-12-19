//! ai-mcts: solvability checks and bot-vs-bot balance matches for small turn-based games.

use clap::{Args as ClapArgs, Parser, Subcommand};
use gdt_ai::common::cli;
use gdt_ai::mcts::{describe_score, play_game, Bot, Game, Mnk, Outcome, Solver};

#[derive(Parser)]
#[command(
    name = "ai-mcts",
    about = "MCTS + alpha-beta for m,n,k games (tic-tac-toe, connect-four style); solve positions and run balance matches"
)]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
    /// Emit JSON.
    #[arg(long, global = true)]
    json: bool,
}

#[derive(ClapArgs, Clone)]
struct GameSpec {
    /// ttt (3x3, k=3), c4 (7x6, k=4, gravity) or mnk (use --width/--height/--k/--gravity).
    #[arg(long, default_value = "ttt")]
    game: String,
    #[arg(long, default_value_t = 3)]
    width: usize,
    #[arg(long, default_value_t = 3)]
    height: usize,
    #[arg(long, default_value_t = 3)]
    k: usize,
    #[arg(long)]
    gravity: bool,
    /// Opening moves, comma separated (columns with gravity, cell indices otherwise).
    #[arg(long, default_value = "")]
    moves: String,
}

#[derive(Subcommand)]
enum Cmd {
    /// Exact (or depth-limited) game-theoretic value of the position.
    Solve {
        #[command(flatten)]
        spec: GameSpec,
        /// Depth limit (plies); omit for a full solve.
        #[arg(long)]
        depth: Option<u32>,
        /// Fail unless the result for the side to move is this: win, draw or loss.
        #[arg(long)]
        expect: Option<String>,
    },
    /// Bot-vs-bot match: random, mcts:ITER, alphabeta:DEPTH.
    Match {
        #[command(flatten)]
        spec: GameSpec,
        #[arg(long, default_value = "mcts:1000")]
        p1: String,
        #[arg(long, default_value = "random")]
        p2: String,
        #[arg(long, default_value_t = 20)]
        games: u32,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Fail if player 1 scores (wins + draws/2) below this fraction.
        #[arg(long)]
        min_p1_score: Option<f64>,
        /// Fail if player 1 scores above this fraction (first-move advantage too large).
        #[arg(long)]
        max_p1_score: Option<f64>,
    },
}

fn build(spec: &GameSpec) -> anyhow::Result<Mnk> {
    let mut g = match spec.game.as_str() {
        "ttt" | "tictactoe" => Mnk::tictactoe(),
        "c4" | "connect4" => Mnk::connect_four(),
        "mnk" => {
            Mnk::new(spec.width, spec.height, spec.k, spec.gravity).map_err(anyhow::Error::msg)?
        }
        o => anyhow::bail!("unknown game {o:?} (ttt, c4, mnk)"),
    };
    g.play_seq(&spec.moves).map_err(anyhow::Error::msg)?;
    Ok(g)
}

fn run(a: Args) -> anyhow::Result<cli::Outcome> {
    match a.cmd {
        Cmd::Solve {
            spec,
            depth,
            expect,
        } => {
            if let Some(e) = &expect {
                if !["win", "draw", "loss"].contains(&e.as_str()) {
                    anyhow::bail!("--expect must be win, draw or loss");
                }
            }
            let g = build(&spec)?;
            if g.outcome().is_some() {
                anyhow::bail!("position is already finished");
            }
            let mut s = Solver::new();
            let t0 = std::time::Instant::now();
            let (mv, v) = s
                .best_move(&g, depth.unwrap_or(u32::MAX))
                .ok_or_else(|| anyhow::anyhow!("no legal moves"))?;
            let result = describe_score(v);
            let exact = depth.is_none() || result != "draw";
            let ok = expect.as_ref().is_none_or(|e| e == result && exact);
            let side = if g.to_move() == 0 {
                "X (first player)"
            } else {
                "O (second player)"
            };
            if a.json {
                let j = serde_json::json!({"to_move": g.to_move(), "result": result, "exact": exact, "best_move": mv,
                    "score": v, "nodes": s.nodes, "ms": t0.elapsed().as_millis(), "ok": ok});
                println!("{}", serde_json::to_string_pretty(&j)?);
            } else {
                print!("{}", g.render());
                println!(
                    "{side} to move: {result}{} with best move {mv} ({} nodes, {} ms)",
                    if exact {
                        ""
                    } else {
                        " (depth-limited: unknown beyond horizon)"
                    },
                    s.nodes,
                    t0.elapsed().as_millis()
                );
                if let Some(e) = &expect {
                    println!("expected {e}: {}", if ok { "PASS" } else { "FAIL" });
                }
            }
            Ok(ok.into())
        }
        Cmd::Match {
            spec,
            p1,
            p2,
            games,
            seed,
            min_p1_score,
            max_p1_score,
        } => {
            let g = build(&spec)?;
            let bots: [Bot; 2] = [
                p1.parse().map_err(anyhow::Error::msg)?,
                p2.parse().map_err(anyhow::Error::msg)?,
            ];
            let (mut w1, mut w2, mut dr) = (0u32, 0u32, 0u32);
            for i in 0..games {
                match play_game(&g, bots, seed.wrapping_add(i as u64 * 7919)) {
                    Outcome::Win(p) if p == g.to_move() => w1 += 1,
                    Outcome::Win(_) => w2 += 1,
                    Outcome::Draw => dr += 1,
                }
            }
            let score = (w1 as f64 + dr as f64 * 0.5) / games.max(1) as f64;
            let mut problems = Vec::new();
            if min_p1_score.is_some_and(|m| score < m) {
                problems.push(format!(
                    "p1 score {score:.3} below minimum {}",
                    min_p1_score.unwrap_or_default()
                ));
            }
            if max_p1_score.is_some_and(|m| score > m) {
                problems.push(format!(
                    "p1 score {score:.3} above maximum {}",
                    max_p1_score.unwrap_or_default()
                ));
            }
            let ok = problems.is_empty();
            if a.json {
                let j = serde_json::json!({"p1": p1, "p2": p2, "games": games, "p1_wins": w1, "p2_wins": w2, "draws": dr,
                    "p1_score": score, "problems": problems, "ok": ok});
                println!("{}", serde_json::to_string_pretty(&j)?);
            } else {
                println!("{p1} vs {p2} on {} ({games} games): p1 {w1} wins, p2 {w2} wins, {dr} draws, p1 score {score:.3}", spec.game);
                for p in &problems {
                    println!("  FAIL {p}");
                }
                println!("{}", if ok { "PASS" } else { "FAIL" });
            }
            Ok(ok.into())
        }
    }
}

fn main() -> std::process::ExitCode {
    cli::finish(run(Args::parse()))
}
