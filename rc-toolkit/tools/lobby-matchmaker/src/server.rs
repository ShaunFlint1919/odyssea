//! Async front end. Each TCP connection gets a reader task (parse JSON lines
//! → events) and a writer task (ServerMsg → JSON lines). A single actor owns
//! the [`Coordinator`], so there are no locks around game state and every
//! state transition happens in one place, in order.

use crate::coordinator::Coordinator;
use crate::matcher::MatchConfig;
use anyhow::{Context, Result};
use rc_proto::lobby::{ClientMsg, ServerMsg};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::time::Instant;

/// Max accepted line length; protects the actor from memory abuse.
const MAX_LINE: usize = 4096;
/// A client that sends nothing (not even ping) for this long is dropped.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

enum Event {
    Open {
        conn: u64,
        tx: mpsc::UnboundedSender<ServerMsg>,
    },
    Msg {
        conn: u64,
        msg: Result<ClientMsg, String>,
    },
    Close {
        conn: u64,
    },
}

struct Conn {
    tx: mpsc::UnboundedSender<ServerMsg>,
    player: Option<String>,
}

pub async fn serve(
    addr: SocketAddr,
    cfg: MatchConfig,
    seed: u64,
    duration: Option<Duration>,
) -> Result<Coordinator> {
    cfg.validate().map_err(anyhow::Error::msg)?;
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding {addr}"))?;
    eprintln!("[lobby] listening on tcp://{addr} (JSON lines)");
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<Event>();

    // Acceptor.
    let acc_tx = ev_tx.clone();
    tokio::spawn(async move {
        let mut next = 1u64;
        while let Ok((stream, peer)) = listener.accept().await {
            let conn = next;
            next += 1;
            tokio::spawn(connection(stream, peer, conn, acc_tx.clone()));
        }
    });

    let start = Instant::now();
    let now_ms = || start.elapsed().as_millis() as u64;
    let mut coord = Coordinator::new(cfg, seed);
    let mut conns: HashMap<u64, Conn> = HashMap::new();
    let mut by_player: HashMap<String, u64> = HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut status = tokio::time::interval(Duration::from_secs(10));
    let stop = async move {
        match duration {
            Some(d) => tokio::time::sleep(d).await,
            None => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    };
    tokio::pin!(stop);

    loop {
        tokio::select! {
            Some(ev) = ev_rx.recv() => match ev {
                Event::Open { conn, tx } => { conns.insert(conn, Conn { tx, player: None }); }
                Event::Msg { conn, msg } => {
                    let Some(c) = conns.get_mut(&conn) else { continue };
                    match (msg, c.player.clone()) {
                        (Err(e), _) => { let _ = c.tx.send(ServerMsg::Error { code: "bad_message".into(), message: e }); }
                        (Ok(ClientMsg::Hello { player_id, token }), None) => {
                            if by_player.contains_key(&player_id) && coord.is_connected(&player_id) {
                                let _ = c.tx.send(ServerMsg::Error { code: "already_connected".into(), message: "player connected elsewhere".into() });
                            } else {
                                // Bind before routing so the Welcome reaches this socket.
                                by_player.insert(player_id.clone(), conn);
                                if coord.hello(&player_id, token.as_deref()) {
                                    c.player = Some(player_id);
                                } else {
                                    flush(&mut coord, &conns, &by_player);
                                    by_player.remove(&player_id);
                                    continue;
                                }
                            }
                        }
                        (Ok(_), None) => { let _ = c.tx.send(ServerMsg::Error { code: "no_session".into(), message: "send hello first".into() }); }
                        (Ok(m), Some(p)) => coord.handle(&p, m, now_ms()),
                    }
                }
                Event::Close { conn } => {
                    if let Some(c) = conns.remove(&conn) {
                        if let Some(p) = c.player {
                            if by_player.get(&p) == Some(&conn) {
                                by_player.remove(&p);
                                coord.disconnect(&p, now_ms());
                            }
                        }
                    }
                }
            },
            _ = tick.tick() => coord.tick(now_ms()),
            _ = status.tick() => eprintln!(
                "[lobby] conns={} queued={} rooms={} matches={} reconnects={}",
                conns.len(), coord.queued(), coord.active_rooms(), coord.stats.matches_started, coord.stats.reconnects
            ),
            _ = &mut stop => break,
        }
        flush(&mut coord, &conns, &by_player);
    }
    Ok(coord)
}

fn flush(coord: &mut Coordinator, conns: &HashMap<u64, Conn>, by_player: &HashMap<String, u64>) {
    for (player, msg) in coord.outbox.drain(..) {
        if let Some(c) = by_player.get(&player).and_then(|id| conns.get(id)) {
            let _ = c.tx.send(msg);
        }
    }
}

async fn connection(
    stream: TcpStream,
    peer: SocketAddr,
    conn: u64,
    ev: mpsc::UnboundedSender<Event>,
) {
    let _ = stream.set_nodelay(true);
    let (r, mut w) = stream.into_split();
    let (tx, mut rx) = mpsc::unbounded_channel::<ServerMsg>();
    if ev.send(Event::Open { conn, tx }).is_err() {
        return;
    }
    let writer = tokio::spawn(async move {
        while let Some(m) = rx.recv().await {
            let mut line = serde_json::to_vec(&m).unwrap_or_default();
            line.push(b'\n');
            if w.write_all(&line).await.is_err() {
                break;
            }
        }
    });
    let mut reader = BufReader::new(r);
    let mut line = String::new();
    loop {
        line.clear();
        let read = tokio::time::timeout(
            IDLE_TIMEOUT,
            (&mut reader).take(MAX_LINE as u64 + 1).read_line(&mut line),
        )
        .await;
        match read {
            Ok(Ok(0)) | Err(_) => break,
            Ok(Err(e)) => {
                eprintln!("[lobby] {peer}: read error {e}");
                break;
            }
            Ok(Ok(_)) if line.len() > MAX_LINE => {
                let _ = ev.send(Event::Msg {
                    conn,
                    msg: Err(format!("line exceeds {MAX_LINE} bytes")),
                });
                break;
            }
            Ok(Ok(_)) => {
                if line.trim().is_empty() {
                    continue;
                }
                let msg = serde_json::from_str::<ClientMsg>(line.trim()).map_err(|e| e.to_string());
                if ev.send(Event::Msg { conn, msg }).is_err() {
                    break;
                }
            }
        }
    }
    let _ = ev.send(Event::Close { conn });
    writer.abort();
}
