//! net-lockstep-diff: find the first divergent frame across peer checksum logs.
use clap::Parser;
use gdt_netcode::common::{finish, read_file};
use gdt_netcode::lockstep::{diff, parse_log};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "net-lockstep-diff",
    about = "Diff per-frame checksum logs from N lockstep peers (text key=value lines, JSON array or JSON lines)",
    after_help = "Exit codes: 0 logs agree, 1 divergence or gap found, 2 usage or parse error"
)]
struct Args {
    /// Peer log files (two or more).
    #[arg(required = true, num_args = 2..)]
    logs: Vec<String>,
    /// Fields to ignore (e.g. wall-clock timestamps); repeatable.
    #[arg(long)]
    ignore: Vec<String>,
    /// Frames of context to show around the divergence.
    #[arg(long, default_value_t = 3)]
    context: u64,
    #[arg(long)]
    json: bool,
}

fn run_cli(a: Args) -> anyhow::Result<bool> {
    let mut logs = Vec::new();
    for p in &a.logs {
        let name = std::path::Path::new(p)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| p.clone());
        logs.push(parse_log(&name, &read_file(p)?, p)?);
    }
    let r = diff(&logs, &a.ignore, a.context)?;
    let ok = r.first_divergent_frame.is_none();
    if a.json {
        println!("{}", serde_json::to_string_pretty(&r)?);
        return Ok(ok);
    }
    println!(
        "peers: {}  frames compared: {}",
        r.peers.join(", "),
        r.frames_compared
    );
    if !r.truncated_peers.is_empty() {
        println!("note: logs end early for {}", r.truncated_peers.join(", "));
    }
    let Some(f) = r.first_divergent_frame else {
        println!("OK: no divergence");
        return Ok(true);
    };
    println!("DIVERGENCE at frame {f}");
    if !r.missing_in.is_empty() {
        println!("  frame missing in: {}", r.missing_in.join(", "));
    }
    println!("  subsystems: {}", r.subsystems.join(", "));
    if !r.suspect_peers.is_empty() {
        println!(
            "  odd one out (majority vote): {}",
            r.suspect_peers.join(", ")
        );
    }
    for d in &r.diffs {
        let vals: Vec<String> = r
            .peers
            .iter()
            .zip(&d.values)
            .map(|(p, v)| format!("{p}={}", v.as_deref().unwrap_or("<absent>")))
            .collect();
        println!("  {:<20} {}", d.field, vals.join("  "));
    }
    println!("context:");
    for row in &r.context {
        let marker = if row.frame == f { ">" } else { " " };
        let cells: Vec<String> = r
            .context_fields
            .iter()
            .zip(&row.values)
            .map(|(k, vs)| {
                let v: Vec<&str> = vs.iter().map(|v| v.as_deref().unwrap_or("-")).collect();
                format!("{k}[{}]", v.join("|"))
            })
            .collect();
        println!(" {marker}{:>7}  {}", row.frame, cells.join("  "));
    }
    Ok(false)
}

fn main() -> ExitCode {
    finish(run_cli(Args::parse()))
}
