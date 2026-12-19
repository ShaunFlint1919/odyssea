//! `lobby-matchmaker` CLI: `serve`, `simulate`, and `bots` (live load test).
//!
//! Exit codes: 0 = ok, 1 = simulation/bots below expectations, 2 = usage/IO error.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use lobby_matchmaker::matcher::MatchConfig;
use lobby_matchmaker::{server, sim};
use rc_core::rng::Rng;
use rc_core::VehicleClass;
use rc_proto::lobby::{ClientMsg, GameMode, ServerMsg};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

#[derive(Parser)]
#[command(
    name = "lobby-matchmaker",
    version,
    about = "Skill-based matchmaking and room lobby coordinator"
)]
struct Cli {
    /// Matchmaking rules (TOML); defaults are used when omitted.
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the lobby server.
    Serve {
        #[arg(long, default_value = "127.0.0.1:7500")]
        listen: SocketAddr,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Stop after N seconds (0 = until Ctrl-C).
        #[arg(long, default_value_t = 0)]
        duration_s: u64,
    },
    /// Simulate a player population offline against the real rules.
    Simulate {
        #[arg(long, default_value_t = 500)]
        players: usize,
        #[arg(long, default_value_t = 300)]
        arrival_window_s: u64,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 0.05)]
        afk_rate: f64,
        #[arg(long, default_value_t = 0.05)]
        drop_rate: f64,
        /// Fail (exit 1) if p95 wait exceeds this many seconds.
        #[arg(long)]
        max_p95_wait_s: Option<f64>,
    },
    /// Connect N bot clients to a running server; they queue, ready, and report.
    Bots {
        #[arg(long, default_value = "127.0.0.1:7500")]
        server: SocketAddr,
        #[arg(long, default_value_t = 12)]
        count: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 30)]
        timeout_s: u64,
    },
}

fn load_cfg(p: Option<&PathBuf>) -> Result<MatchConfig> {
    let cfg = match p {
        Some(p) => toml::from_str(&std::fs::read_to_string(p)?)
            .with_context(|| format!("parsing {}", p.display()))?,
        None => MatchConfig::default(),
    };
    cfg.validate().map_err(anyhow::Error::msg)?;
    Ok(cfg)
}

async fn bot(
    server: SocketAddr,
    id: String,
    rating: u32,
    class: VehicleClass,
) -> Result<Option<String>> {
    let stream = tokio::net::TcpStream::connect(server).await?;
    let (r, mut w) = stream.into_split();
    let mut lines = BufReader::new(r).lines();
    let send = |m: ClientMsg| {
        let mut v = serde_json::to_vec(&m).expect("serializable");
        v.push(b'\n');
        v
    };
    w.write_all(&send(ClientMsg::Hello {
        player_id: id.clone(),
        token: None,
    }))
    .await?;
    w.write_all(&send(ClientMsg::Queue {
        rating,
        class,
        mode: GameMode::Race,
    }))
    .await?;
    while let Some(line) = lines.next_line().await? {
        match serde_json::from_str::<ServerMsg>(&line)? {
            ServerMsg::RoomJoined {
                room_id, members, ..
            } => {
                eprintln!(
                    "  {id} joined room {room_id} with {} players",
                    members.len()
                );
                w.write_all(&send(ClientMsg::Ready { ready: true })).await?;
            }
            ServerMsg::MatchStart { room_id, instance } => {
                return Ok(Some(format!("room {room_id} → {instance}")))
            }
            ServerMsg::Error { code, message } => anyhow::bail!("{id}: {code}: {message}"),
            _ => {}
        }
    }
    Ok(None)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<bool> {
    let cli = Cli::parse();
    let cfg = load_cfg(cli.config.as_ref())?;
    match cli.cmd {
        Cmd::Simulate {
            players,
            arrival_window_s,
            seed,
            afk_rate,
            drop_rate,
            max_p95_wait_s,
        } => {
            let report = sim::run(
                cfg,
                &sim::SimConfig {
                    players,
                    arrival_window_s,
                    seed,
                    afk_rate,
                    drop_rate,
                },
            );
            println!("{}", serde_json::to_string_pretty(&report)?);
            if let Some(max) = max_p95_wait_s {
                if report.wait_p95_s > max {
                    eprintln!("FAIL: p95 wait {:.1}s > {max}s", report.wait_p95_s);
                    return Ok(false);
                }
            }
            Ok(true)
        }
        Cmd::Serve {
            listen,
            seed,
            duration_s,
        } => {
            let rt = tokio::runtime::Runtime::new()?;
            let dur = (duration_s > 0).then(|| Duration::from_secs(duration_s));
            let coord = rt.block_on(server::serve(listen, cfg, seed, dur))?;
            eprintln!(
                "[lobby] stopped: {}",
                serde_json::to_string(&serde_json::json!({
                    "rooms_formed": coord.stats.rooms_formed,
                    "matches_started": coord.stats.matches_started,
                    "players_matched": coord.stats.players_matched,
                    "reconnects": coord.stats.reconnects,
                }))?
            );
            Ok(true)
        }
        Cmd::Bots {
            server,
            count,
            seed,
            timeout_s,
        } => {
            let rt = tokio::runtime::Runtime::new()?;
            rt.block_on(async move {
                let mut rng = Rng::new(seed);
                let mut set = tokio::task::JoinSet::new();
                for i in 0..count {
                    let rating = rng.gauss(1500.0, 120.0) as u32;
                    let id = format!("bot-{seed}-{i}");
                    set.spawn(tokio::time::timeout(
                        Duration::from_secs(timeout_s),
                        bot(server, id, rating, VehicleClass::Pro),
                    ));
                }
                let mut started = 0;
                while let Some(res) = set.join_next().await {
                    match res? {
                        Ok(Ok(Some(m))) => {
                            started += 1;
                            eprintln!("  match start: {m}");
                        }
                        Ok(Ok(None)) => eprintln!("  bot disconnected before a match"),
                        Ok(Err(e)) => eprintln!("  bot error: {e:#}"),
                        Err(_) => eprintln!("  bot timed out waiting for a match"),
                    }
                }
                println!("{started}/{count} bots reached match start");
                Ok(started == count)
            })
        }
    }
}
