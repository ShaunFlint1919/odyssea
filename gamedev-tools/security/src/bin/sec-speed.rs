//! sec-speed: server-side movement validation (speed, accel, teleport, wall clip, fly time).
use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use gdt_security::common::{finish, read_json, read_toml, to_json, write_json, Rng};
use gdt_security::speed::{gen_map, gen_player, validate_log, MoveLog, MoveRules};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "sec-speed",
    version,
    about = "Validate player movement against server rules: max speed/accel, teleports, wall clipping on a grid map, fly-time limits"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate a synthetic map + movement log (deterministic for --seed)
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Comma-separated: legit, speedhack, teleport, noclip, fly
        #[arg(long, default_value = "legit,legit,legit")]
        kinds: String,
        /// 50 ms server ticks per player
        #[arg(long, default_value_t = 600)]
        ticks: usize,
        #[arg(long, default_value_t = 32)]
        size: usize,
        #[arg(long)]
        out: PathBuf,
    },
    /// Validate a movement log; exit 1 if any player is flagged
    Check {
        log: PathBuf,
        /// TOML rules file (fields of MoveRules); defaults are used if omitted
        #[arg(long)]
        rules: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Print the default rules as TOML
    Rules,
}

const KINDS: [&str; 5] = ["legit", "speedhack", "teleport", "noclip", "fly"];

fn run() -> Result<bool> {
    match Cli::parse().cmd {
        Cmd::Gen {
            seed,
            kinds,
            ticks,
            size,
            out,
        } => {
            if !(8..=512).contains(&size) {
                bail!("--size must be in 8..=512");
            }
            let mut rng = Rng::new(seed);
            let map = gen_map(&mut rng, size, size);
            let r = MoveRules::default();
            let mut players = Vec::new();
            for (i, k) in kinds.split(',').map(str::trim).enumerate() {
                if !KINDS.contains(&k) {
                    bail!("unknown kind '{k}' (expected one of {KINDS:?})");
                }
                players.push(gen_player(
                    &mut rng,
                    &format!("p{:02}", i + 1),
                    k,
                    &map,
                    &r,
                    ticks,
                ));
            }
            write_json(&out, &MoveLog { map, players })?;
            println!("wrote movement log to {}", out.display());
            Ok(true)
        }
        Cmd::Rules => {
            print!("{}", toml::to_string(&MoveRules::default())?);
            Ok(true)
        }
        Cmd::Check { log, rules, json } => {
            let r: MoveRules = match rules {
                Some(p) => read_toml(&p)?,
                None => MoveRules::default(),
            };
            if r.max_speed <= 0.0 || r.tolerance < 1.0 {
                bail!("rules: max_speed must be > 0 and tolerance >= 1");
            }
            let l: MoveLog = read_json(&log)?;
            let verdicts = validate_log(&l, &r)?;
            let flagged = verdicts.iter().filter(|v| v.flagged).count();
            if json {
                println!(
                    "{}",
                    to_json(
                        &serde_json::json!({ "rules": r, "flagged": flagged, "players": verdicts })
                    )
                );
            } else {
                for v in &verdicts {
                    let counts: Vec<String> =
                        v.counts.iter().map(|(k, n)| format!("{k}={n}")).collect();
                    println!(
                        "{:<8} {:<5} score {:>6.1}  {}",
                        v.id,
                        if v.flagged { "FLAG" } else { "ok" },
                        v.score,
                        if counts.is_empty() {
                            "no violations".to_string()
                        } else {
                            counts.join(" ")
                        }
                    );
                    if v.flagged {
                        for e in &v.examples {
                            println!("         t={:>7.0}ms {:?}: {}", e.t, e.kind, e.detail);
                        }
                    }
                }
                println!("{flagged} of {} players flagged", verdicts.len());
            }
            Ok(flagged == 0)
        }
    }
}

fn main() -> ExitCode {
    finish(run())
}
