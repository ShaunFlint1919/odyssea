//! net-fuzz-proto: packet-protocol fuzzer with optional real UDP send/listen.
use anyhow::Context;
use clap::Parser;
use gdt_netcode::common::{finish, load_toml, Rng};
use gdt_netcode::fuzz::{
    fuzz, guarded_parse, mutate, Compiled, PacketSchema, ParserKind, MUTATIONS,
};
use std::net::SocketAddr;
use std::process::ExitCode;
use std::time::Duration;

#[derive(Parser)]
#[command(
    name = "net-fuzz-proto",
    about = "Fuzz a TOML-described packet format against a bounds-checked reference parser; optionally send/listen on local UDP",
    after_help = "Exit codes: 0 no panics / round-trip / canonicality / size failures, 1 a check failed, 2 usage or schema error"
)]
struct Args {
    /// Packet schema TOML.
    schema: String,
    #[arg(long, default_value_t = 20_000)]
    iterations: u64,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Parser under test: reference | naive (naive indexes unchecked and must be caught panicking).
    #[arg(long, default_value = "reference")]
    parser: String,
    /// Send generated valid + mutated packets to this loopback UDP address.
    #[arg(long, conflicts_with = "listen")]
    send: Option<SocketAddr>,
    /// Listen on this loopback UDP address and parse every datagram received.
    #[arg(long)]
    listen: Option<SocketAddr>,
    /// Seconds to run in --send / --listen mode.
    #[arg(long, default_value_t = 2.0)]
    duration: f64,
    /// Packets per second in --send mode.
    #[arg(long, default_value_t = 2000.0)]
    rate: f64,
    /// In --listen mode, fail unless at least this many datagrams arrive.
    #[arg(long, default_value_t = 0)]
    min_packets: u64,
    #[arg(long)]
    json: bool,
}

fn parser_kind(s: &str) -> anyhow::Result<ParserKind> {
    match s {
        "reference" => Ok(ParserKind::Reference),
        "naive" => Ok(ParserKind::Naive),
        _ => anyhow::bail!("unknown parser '{s}' (reference|naive)"),
    }
}

fn check_loopback(a: &SocketAddr) -> anyhow::Result<()> {
    anyhow::ensure!(
        a.ip().is_loopback(),
        "{a}: only loopback addresses are allowed"
    );
    Ok(())
}

async fn send_mode(c: &Compiled, to: SocketAddr, a: &Args) -> anyhow::Result<bool> {
    let sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
    let mut rng = Rng::new(a.seed);
    let mut pkt = Vec::with_capacity(c.worst_case_size() * 2 + 64);
    let mut ints = vec![0u64; c.schema.fields.len()];
    let mut ticker = tokio::time::interval(Duration::from_secs_f64(1.0 / a.rate.max(1.0)));
    let deadline = tokio::time::Instant::now() + Duration::from_secs_f64(a.duration);
    let (mut sent, mut mutated) = (0u64, 0u64);
    while tokio::time::Instant::now() < deadline && sent < a.iterations {
        ticker.tick().await;
        c.generate(&mut rng, &mut pkt, &mut ints);
        if sent % 2 == 1 {
            let m = rng.range(0, MUTATIONS.len() as u64 - 1) as usize;
            mutate(m, &mut rng, &mut pkt);
            mutated += 1;
        }
        sock.send_to(&pkt, to).await.context("send_to")?;
        sent += 1;
    }
    if a.json {
        println!(
            "{}",
            serde_json::json!({"mode": "send", "to": to.to_string(), "sent": sent, "mutated": mutated})
        );
    } else {
        println!("sent {sent} packets ({mutated} mutated) to {to}");
    }
    Ok(sent > 0)
}

async fn listen_mode(
    c: &Compiled,
    which: ParserKind,
    at: SocketAddr,
    a: &Args,
) -> anyhow::Result<bool> {
    let sock = tokio::net::UdpSocket::bind(at)
        .await
        .with_context(|| format!("bind {at}"))?;
    let mut buf = vec![0u8; 65_536];
    let mut parsed = Vec::with_capacity(c.schema.fields.len());
    let deadline = tokio::time::Instant::now() + Duration::from_secs_f64(a.duration);
    let (mut rx, mut ok, mut rejected, mut panics) = (0u64, 0u64, 0u64, 0u64);
    std::panic::set_hook(Box::new(|_| {}));
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            break;
        }
        match tokio::time::timeout(left, sock.recv_from(&mut buf)).await {
            Err(_) => break,
            Ok(r) => {
                let (n, _) = r?;
                rx += 1;
                match guarded_parse(c, which, &buf[..n], &mut parsed) {
                    None => panics += 1,
                    Some(Ok(())) => ok += 1,
                    Some(Err(_)) => rejected += 1,
                }
            }
        }
    }
    let _ = std::panic::take_hook();
    let pass = panics == 0 && rx >= a.min_packets;
    if a.json {
        println!(
            "{}",
            serde_json::json!({"mode": "listen", "received": rx, "accepted": ok, "rejected": rejected, "panics": panics, "pass": pass})
        );
    } else {
        println!("received {rx} datagrams: accepted {ok}, rejected {rejected}, panics {panics}");
        println!("{}", if pass { "OK" } else { "FAIL" });
    }
    Ok(pass)
}

fn run_cli(a: Args) -> anyhow::Result<bool> {
    let schema: PacketSchema = load_toml(&a.schema)?;
    let c = Compiled::new(schema)?;
    let which = parser_kind(&a.parser)?;
    anyhow::ensure!(
        a.duration > 0.0 && a.duration <= 600.0,
        "--duration must be in (0, 600]"
    );
    if let Some(to) = a.send {
        check_loopback(&to)?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        return rt.block_on(send_mode(&c, to, &a));
    }
    if let Some(at) = a.listen {
        check_loopback(&at)?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        return rt.block_on(listen_mode(&c, which, at, &a));
    }
    let r = fuzz(&c, which, a.iterations, a.seed);
    if a.json {
        println!("{}", serde_json::to_string_pretty(&r)?);
    } else {
        println!(
            "schema '{}' parser {:?}: {} iterations, worst-case size {} B (max {})",
            r.schema, r.parser, r.iterations, r.worst_case_size, r.max_size
        );
        println!(
            "valid packets: {} ok, {} rejected, {} round-trip failures",
            r.valid_ok, r.valid_failed, r.roundtrip_failures
        );
        println!(
            "{:<16} {:>9} {:>9} {:>9}",
            "mutation", "accepted", "rejected", "panicked"
        );
        for m in &r.mutations {
            println!(
                "{:<16} {:>9} {:>9} {:>9}",
                m.name, m.accepted, m.rejected, m.panicked
            );
        }
        let reasons: Vec<String> = r
            .reject_reasons
            .iter()
            .map(|(k, n)| format!("{k}={n}"))
            .collect();
        println!("reject reasons: {}", reasons.join(" "));
        println!(
            "non-canonical encodings accepted: {}",
            r.noncanonical_accepted
        );
        if let Some(h) = &r.first_panic_hex {
            println!("first panicking input: {h}");
        }
        if r.worst_case_size > r.max_size {
            println!(
                "FAIL: worst-case packet {} B exceeds max_size {}",
                r.worst_case_size, r.max_size
            );
        }
        println!("{}", if r.pass { "OK" } else { "FAIL" });
    }
    Ok(r.pass)
}

fn main() -> ExitCode {
    finish(run_cli(Args::parse()))
}
