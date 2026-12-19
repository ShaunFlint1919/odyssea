//! `lag-proxy` — UDP impairment proxy between game client and server.
//!
//! ```text
//!  client ──udp──► [listen] ─ up shaper ─► [per-client socket] ──► server
//!  client ◄──udp── [listen] ◄ down shaper ─ [per-client socket] ◄── server
//! ```
//! Each client address gets its own upstream socket (so the server sees
//! distinct peers) and its own seeded shapers. A single scheduler task owns
//! a min-heap of pending deliveries, so timing is accurate without a task per
//! packet. Profiles can be switched live over the TCP control port.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use lag_proxy::{
    apply_field, load_profiles, parse_command, simulate, Command, Decision, Dir, LinkShaper,
    LinkStats, Profile, HELP,
};
use rc_proto::packet::{peek_kind, Packet};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap, HashMap};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::mpsc;
use tokio::time::Instant;

#[derive(Parser)]
#[command(
    name = "lag-proxy",
    version,
    about = "Simulate latency, jitter, loss, reordering and bandwidth caps for UDP game traffic"
)]
struct Cli {
    /// Extra/override profiles (TOML table per profile).
    #[arg(long, global = true)]
    profiles: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the proxy.
    Run {
        #[arg(long, default_value = "127.0.0.1:9000")]
        listen: SocketAddr,
        #[arg(long, default_value = "127.0.0.1:9001")]
        upstream: SocketAddr,
        #[arg(long, default_value = "4g-jittery")]
        profile: String,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// TCP control port for live toggles (`nc 127.0.0.1 9100`).
        #[arg(long, default_value = "127.0.0.1:9100")]
        control: SocketAddr,
        /// Drop client sessions idle for this long.
        #[arg(long, default_value_t = 30)]
        idle_timeout_s: u64,
        /// Print stats every N seconds (0 = only on exit).
        #[arg(long, default_value_t = 0)]
        stats_every: u64,
        /// Exit after N seconds (for scripted tests; 0 = run until Ctrl-C).
        #[arg(long, default_value_t = 0)]
        duration_s: u64,
    },
    /// List available profiles.
    Presets,
    /// Run a profile offline against a synthetic stream and print statistics.
    Simulate {
        #[arg(long, default_value = "4g-jittery")]
        profile: String,
        #[arg(long, default_value_t = 10_000)]
        packets: u64,
        #[arg(long, default_value_t = 60.0)]
        rate: f64,
        #[arg(long, default_value_t = 96)]
        size: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
    },
    /// Tiny UDP echo server to stand in for a game server.
    Echo {
        #[arg(long, default_value = "127.0.0.1:9001")]
        listen: SocketAddr,
    },
    /// Send pings through a proxy/server and report RTT, loss, dupes, reorder.
    Probe {
        #[arg(long, default_value = "127.0.0.1:9000")]
        target: SocketAddr,
        #[arg(long, default_value_t = 300)]
        count: u32,
        #[arg(long, default_value_t = 60.0)]
        rate: f64,
    },
}

struct Session {
    upstream: Arc<UdpSocket>,
    up: LinkShaper,
    down: LinkShaper,
    last_seen: Instant,
    reader: tokio::task::JoinHandle<()>,
}

struct State {
    profiles: BTreeMap<String, Profile>,
    current_name: String,
    current: Profile,
    paused: (bool, bool),
    sessions: HashMap<SocketAddr, Session>,
    /// Totals from sessions already closed (up, down).
    closed: (LinkStats, LinkStats),
    by_kind: BTreeMap<&'static str, u64>,
    seed: u64,
}

impl State {
    fn shapers(&mut self, dir: Dir) -> impl Iterator<Item = &mut LinkShaper> {
        self.sessions.values_mut().flat_map(move |s| {
            let mut v: Vec<&mut LinkShaper> = Vec::with_capacity(2);
            if matches!(dir, Dir::Up | Dir::Both) {
                v.push(&mut s.up);
            }
            if matches!(dir, Dir::Down | Dir::Both) {
                v.push(&mut s.down);
            }
            v
        })
    }
    fn totals(&self) -> (LinkStats, LinkStats) {
        let (mut up, mut down) = self.closed;
        for s in self.sessions.values() {
            add(&mut up, &s.up.stats);
            add(&mut down, &s.down.stats);
        }
        (up, down)
    }
}

fn add(a: &mut LinkStats, b: &LinkStats) {
    a.received += b.received;
    a.delivered += b.delivered;
    a.dropped_loss += b.dropped_loss;
    a.dropped_queue += b.dropped_queue;
    a.dropped_paused += b.dropped_paused;
    a.duplicated += b.duplicated;
    a.reordered += b.reordered;
    a.bytes += b.bytes;
}

enum Target {
    Upstream(Arc<UdpSocket>),
    Client(SocketAddr),
}

struct Item {
    at: Instant,
    seq: u64,
    target: Target,
    data: Vec<u8>,
}
impl PartialEq for Item {
    fn eq(&self, o: &Self) -> bool {
        (self.at, self.seq) == (o.at, o.seq)
    }
}
impl Eq for Item {}
impl PartialOrd for Item {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Item {
    // Reversed: BinaryHeap is a max-heap, we want the earliest delivery.
    fn cmp(&self, o: &Self) -> Ordering {
        (o.at, o.seq).cmp(&(self.at, self.seq))
    }
}

type Shared = Arc<Mutex<State>>;

#[derive(Clone)]
struct Ctx {
    state: Shared,
    epoch: Instant,
    tx: mpsc::UnboundedSender<Item>,
    seq: Arc<std::sync::atomic::AtomicU64>,
}

impl Ctx {
    fn now_ms(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64() * 1000.0
    }
    fn schedule(&self, decision: Decision, target: impl Fn() -> Target, data: &[u8]) {
        if let Decision::Deliver(times) = decision {
            for at in times.into_iter().flatten() {
                let seq = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let at = self.epoch + Duration::from_secs_f64(at / 1000.0);
                let _ = self.tx.send(Item {
                    at,
                    seq,
                    target: target(),
                    data: data.to_vec(),
                });
            }
        }
    }
}

async fn scheduler(listen: Arc<UdpSocket>, mut rx: mpsc::UnboundedReceiver<Item>) {
    let mut heap: BinaryHeap<Item> = BinaryHeap::new();
    loop {
        let next = heap.peek().map(|i| i.at);
        tokio::select! {
            msg = rx.recv() => match msg {
                Some(it) => heap.push(it),
                None => return,
            },
            _ = async {
                match next {
                    Some(t) => tokio::time::sleep_until(t).await,
                    None => std::future::pending::<()>().await,
                }
            } => {
                let now = Instant::now();
                while heap.peek().is_some_and(|i| i.at <= now) {
                    let it = heap.pop().expect("peeked");
                    let res = match &it.target {
                        Target::Upstream(sock) => sock.send(&it.data).await,
                        Target::Client(addr) => listen.send_to(&it.data, addr).await,
                    };
                    if let Err(e) = res {
                        eprintln!("send failed: {e}");
                    }
                }
            }
        }
    }
}

fn print_stats(st: &State) {
    let (up, down) = st.totals();
    let line = |name: &str, s: &LinkStats| {
        eprintln!(
            "  {name:<4} rx={:<7} tx={:<7} lost={:<6} queue-drop={:<5} paused-drop={:<5} dup={:<5} reorder={:<5} bytes={}",
            s.received, s.delivered, s.dropped_loss, s.dropped_queue, s.dropped_paused, s.duplicated, s.reordered, s.bytes
        )
    };
    eprintln!(
        "[lag-proxy] profile={} sessions={}",
        st.current_name,
        st.sessions.len()
    );
    line("up", &up);
    line("down", &down);
    if !st.by_kind.is_empty() {
        let kinds: Vec<String> = st.by_kind.iter().map(|(k, v)| format!("{k}={v}")).collect();
        eprintln!("  packet kinds (up): {}", kinds.join(" "));
    }
}

fn handle_command(ctx: &Ctx, line: &str) -> String {
    let mut st = ctx.state.lock().expect("state lock");
    match parse_command(line) {
        Err(e) => format!("error: {e}\n"),
        Ok(Command::Help) => format!("{HELP}\n"),
        Ok(Command::List) => st
            .profiles
            .iter()
            .map(|(k, p)| format!("{k:<18} {}\n", p.description))
            .collect(),
        Ok(Command::Show) => format!(
            "{} = {}\n",
            st.current_name,
            serde_json::to_string(&st.current).unwrap_or_default()
        ),
        Ok(Command::Stats) => {
            let (up, down) = st.totals();
            format!(
                "{}\n",
                serde_json::json!({ "profile": st.current_name, "sessions": st.sessions.len(), "up": up, "down": down })
            )
        }
        Ok(Command::Profile(name)) => match st.profiles.get(&name).cloned() {
            None => format!("error: unknown profile '{name}'\n"),
            Some(p) => {
                for s in st.sessions.values_mut() {
                    s.up.set_profile(p.up.clone());
                    s.down.set_profile(p.down.clone());
                }
                st.current = p;
                st.current_name = name.clone();
                eprintln!("[lag-proxy] switched to profile {name}");
                format!("ok profile {name}\n")
            }
        },
        Ok(Command::Set { dir, field, value }) => {
            let mut cur = st.current.clone();
            let mut res = Ok(());
            if matches!(dir, Dir::Up | Dir::Both) {
                res = res.and(apply_field(&mut cur.up, &field, value));
            }
            if matches!(dir, Dir::Down | Dir::Both) {
                res = res.and(apply_field(&mut cur.down, &field, value));
            }
            match res {
                Err(e) => format!("error: {e}\n"),
                Ok(()) => {
                    for s in st.sessions.values_mut() {
                        s.up.set_profile(cur.up.clone());
                        s.down.set_profile(cur.down.clone());
                    }
                    st.current = cur;
                    st.current_name = format!("{}*", st.current_name.trim_end_matches('*'));
                    format!("ok {field}={value}\n")
                }
            }
        }
        Ok(Command::Pause(dir)) | Ok(Command::Resume(dir)) => {
            let pause = line.trim_start().starts_with("pause");
            if matches!(dir, Dir::Up | Dir::Both) {
                st.paused.0 = pause;
            }
            if matches!(dir, Dir::Down | Dir::Both) {
                st.paused.1 = pause;
            }
            for sh in st.shapers(dir) {
                sh.paused = pause;
            }
            format!("ok {} {dir:?}\n", if pause { "paused" } else { "resumed" })
        }
    }
}

async fn control_server(ctx: Ctx, addr: SocketAddr) -> Result<()> {
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding control {addr}"))?;
    eprintln!(
        "[lag-proxy] control on tcp://{addr} (try: echo 'profile packet-storm' | nc {} {})",
        addr.ip(),
        addr.port()
    );
    loop {
        let (sock, _) = listener.accept().await?;
        let ctx = ctx.clone();
        tokio::spawn(async move {
            let (r, mut w) = sock.into_split();
            let mut lines = BufReader::new(r).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let reply = handle_command(&ctx, &line);
                if w.write_all(reply.as_bytes()).await.is_err() {
                    break;
                }
            }
        });
    }
}

async fn session_for(ctx: &Ctx, client: SocketAddr, upstream: SocketAddr) -> Result<()> {
    if ctx
        .state
        .lock()
        .expect("lock")
        .sessions
        .contains_key(&client)
    {
        return Ok(());
    }
    let sock = UdpSocket::bind(if upstream.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    })
    .await?;
    sock.connect(upstream).await?;
    let sock = Arc::new(sock);
    let reader_sock = sock.clone();
    let rctx = ctx.clone();
    let reader = tokio::spawn(async move {
        let mut buf = vec![0u8; 65536];
        loop {
            let Ok(n) = reader_sock.recv(&mut buf).await else {
                return;
            };
            let now = rctx.now_ms();
            let decision = {
                let mut st = rctx.state.lock().expect("lock");
                match st.sessions.get_mut(&client) {
                    Some(s) => s.down.decide(now, n),
                    None => return,
                }
            };
            rctx.schedule(decision, || Target::Client(client), &buf[..n]);
        }
    });
    let mut st = ctx.state.lock().expect("lock");
    let seed = st.seed ^ rc_core::hash::fnv1a64(client.to_string().as_bytes());
    let mut up = LinkShaper::new(st.current.up.clone(), seed);
    let mut down = LinkShaper::new(st.current.down.clone(), seed.rotate_left(17));
    up.paused = st.paused.0;
    down.paused = st.paused.1;
    eprintln!("[lag-proxy] new session {client} (seed {seed:016x})");
    st.sessions.insert(
        client,
        Session {
            upstream: sock,
            up,
            down,
            last_seen: Instant::now(),
            reader,
        },
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_proxy(
    profiles: BTreeMap<String, Profile>,
    listen: SocketAddr,
    upstream: SocketAddr,
    profile: String,
    seed: u64,
    control: SocketAddr,
    idle_timeout_s: u64,
    stats_every: u64,
    duration_s: u64,
) -> Result<()> {
    let current = profiles.get(&profile).cloned().with_context(|| {
        format!(
            "unknown profile '{profile}' (known: {})",
            profiles.keys().cloned().collect::<Vec<_>>().join(", ")
        )
    })?;
    let sock = Arc::new(
        UdpSocket::bind(listen)
            .await
            .with_context(|| format!("binding {listen}"))?,
    );
    let (tx, rx) = mpsc::unbounded_channel();
    let state = Arc::new(Mutex::new(State {
        profiles,
        current_name: profile.clone(),
        current,
        paused: (false, false),
        sessions: HashMap::new(),
        closed: Default::default(),
        by_kind: BTreeMap::new(),
        seed,
    }));
    let ctx = Ctx {
        state: state.clone(),
        epoch: Instant::now(),
        tx,
        seq: Arc::new(0.into()),
    };
    tokio::spawn(scheduler(sock.clone(), rx));
    let cctx = ctx.clone();
    tokio::spawn(async move {
        if let Err(e) = control_server(cctx, control).await {
            eprintln!("[lag-proxy] control server stopped: {e:#}");
        }
    });
    // Housekeeping: idle session cleanup + periodic stats.
    let hstate = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let mut n = 0u64;
        loop {
            tick.tick().await;
            n += 1;
            let mut st = hstate.lock().expect("lock");
            let idle: Vec<SocketAddr> = st
                .sessions
                .iter()
                .filter(|(_, s)| s.last_seen.elapsed() > Duration::from_secs(idle_timeout_s))
                .map(|(a, _)| *a)
                .collect();
            for a in idle {
                if let Some(s) = st.sessions.remove(&a) {
                    s.reader.abort();
                    add(&mut st.closed.0, &s.up.stats);
                    add(&mut st.closed.1, &s.down.stats);
                    eprintln!("[lag-proxy] session {a} idle, closed");
                }
            }
            if stats_every > 0 && n % stats_every == 0 {
                print_stats(&st);
            }
        }
    });

    eprintln!("[lag-proxy] udp {listen} → {upstream} profile={profile} seed={seed}");
    let mut buf = vec![0u8; 65536];
    let deadline = (duration_s > 0).then(|| Instant::now() + Duration::from_secs(duration_s));
    loop {
        let recv = sock.recv_from(&mut buf);
        let (n, client) = tokio::select! {
            r = recv => r?,
            _ = tokio::signal::ctrl_c() => break,
            _ = async { match deadline { Some(d) => tokio::time::sleep_until(d).await, None => std::future::pending().await } } => break,
        };
        session_for(&ctx, client, upstream).await?;
        let now = ctx.now_ms();
        let (decision, target) = {
            let mut st = ctx.state.lock().expect("lock");
            if let Some(kind) = peek_kind(&buf[..n]) {
                *st.by_kind.entry(kind.name()).or_insert(0) += 1;
            }
            let s = st.sessions.get_mut(&client).expect("session just created");
            s.last_seen = Instant::now();
            (s.up.decide(now, n), s.upstream.clone())
        };
        ctx.schedule(decision, || Target::Upstream(target.clone()), &buf[..n]);
    }
    print_stats(&state.lock().expect("lock"));
    Ok(())
}

async fn echo(listen: SocketAddr) -> Result<()> {
    let sock = UdpSocket::bind(listen).await?;
    eprintln!("[echo] udp {listen}");
    let mut buf = vec![0u8; 65536];
    loop {
        let (n, from) = sock.recv_from(&mut buf).await?;
        // Answer RC pings with a proper Pong; echo anything else verbatim.
        match Packet::decode(&buf[..n]) {
            Ok(Packet::Ping {
                nonce,
                client_time_ms,
            }) => {
                let pong = Packet::Pong {
                    nonce,
                    client_time_ms,
                    server_tick: 0,
                }
                .encode();
                sock.send_to(&pong, from).await?;
            }
            _ => {
                sock.send_to(&buf[..n], from).await?;
            }
        }
    }
}

async fn probe(target: SocketAddr, count: u32, rate: f64) -> Result<bool> {
    let sock = UdpSocket::bind("0.0.0.0:0").await?;
    sock.connect(target).await?;
    let start = Instant::now();
    let interval = Duration::from_secs_f64(1.0 / rate.max(1.0));
    let mut rtts = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let (mut dups, mut reorders, mut last_nonce) = (0u32, 0u32, None::<u32>);
    let mut next_send = Instant::now();
    let mut sent = 0u32;
    let mut buf = [0u8; 2048];
    let end_grace = Duration::from_millis(1500);
    let mut send_done_at = None;
    loop {
        if sent < count && Instant::now() >= next_send {
            let ms = start.elapsed().as_millis() as u32;
            sock.send(
                &Packet::Ping {
                    nonce: sent,
                    client_time_ms: ms,
                }
                .encode(),
            )
            .await?;
            sent += 1;
            next_send += interval;
            if sent == count {
                send_done_at = Some(Instant::now());
            }
        }
        let wait = if sent < count {
            next_send.saturating_duration_since(Instant::now())
        } else {
            Duration::from_millis(50)
        };
        if let Ok(Ok(n)) = tokio::time::timeout(wait, sock.recv(&mut buf)).await {
            if let Ok(Packet::Pong {
                nonce,
                client_time_ms,
                ..
            }) = Packet::decode(&buf[..n])
            {
                if !seen.insert(nonce) {
                    dups += 1;
                    continue;
                }
                if last_nonce.is_some_and(|l| nonce < l) {
                    reorders += 1;
                }
                last_nonce = Some(last_nonce.map_or(nonce, |l| l.max(nonce)));
                rtts.push(start.elapsed().as_millis() as f64 - client_time_ms as f64);
            }
        }
        if send_done_at.is_some_and(|t| t.elapsed() > end_grace) {
            break;
        }
    }
    rtts.sort_by(f64::total_cmp);
    let pct = |q: f64| {
        rtts.get(((rtts.len().saturating_sub(1)) as f64 * q).round() as usize)
            .copied()
            .unwrap_or(f64::NAN)
    };
    let lost = count - seen.len() as u32;
    println!(
        "probe {target}: sent={count} recv={} lost={lost} ({:.1}%) dup={dups} reordered={reorders} rtt p50={:.0}ms p95={:.0}ms p99={:.0}ms",
        seen.len(),
        lost as f64 / count.max(1) as f64 * 100.0,
        pct(0.5),
        pct(0.95),
        pct(0.99)
    );
    Ok(!seen.is_empty())
}

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .build()
        .expect("runtime");
    let res: Result<bool> = rt.block_on(async {
        let profiles = load_profiles(cli.profiles.as_deref())?;
        match cli.cmd {
            Cmd::Presets => {
                for (k, p) in &profiles {
                    println!(
                        "{k:<18} up {:>4.0}±{:<3.0}ms loss {:>4.1}%  down {:>4.0}±{:<3.0}ms loss {:>4.1}%  {}",
                        p.up.latency_ms,
                        p.up.jitter_ms,
                        p.up.loss * 100.0,
                        p.down.latency_ms,
                        p.down.jitter_ms,
                        p.down.loss * 100.0,
                        p.description
                    );
                }
                Ok(true)
            }
            Cmd::Simulate { profile, packets, rate, size, seed } => {
                let p = profiles.get(&profile).with_context(|| format!("unknown profile '{profile}'"))?;
                let up = simulate(&p.up, seed, packets, rate, size);
                let down = simulate(&p.down, seed.rotate_left(17), packets, rate, size);
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({ "profile": profile, "up": up, "down": down }))?);
                Ok(true)
            }
            Cmd::Echo { listen } => echo(listen).await.map(|_| true),
            Cmd::Probe { target, count, rate } => probe(target, count, rate).await,
            Cmd::Run { listen, upstream, profile, seed, control, idle_timeout_s, stats_every, duration_s } => {
                run_proxy(profiles, listen, upstream, profile, seed, control, idle_timeout_s, stats_every, duration_s)
                    .await
                    .map(|_| true)
            }
        }
    });
    match res {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) => std::process::ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            std::process::ExitCode::from(2)
        }
    }
}
