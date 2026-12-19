//! net-rollback: rollback-netcode harness with desync detection.
use clap::Parser;
use gdt_netcode::common::{finish, LinkProfile};
use gdt_netcode::rollback::{run, RollbackConfig};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "net-rollback",
    about = "Two peers over a simulated link with input delay, prediction and rollback; verifies per-frame checksums match",
    after_help = "Exit codes: 0 checksums match, 1 desync / incomplete / rollback limit exceeded, 2 usage error"
)]
struct Args {
    /// Frames to simulate (60 Hz).
    #[arg(long, default_value_t = 1800)]
    frames: u32,
    /// Local input delay in frames.
    #[arg(long, default_value_t = 2)]
    input_delay: u32,
    /// Max frames a peer may run ahead of confirmed remote input before stalling.
    #[arg(long, default_value_t = 8)]
    max_prediction: u32,
    /// Link profile name (lan|good|wifi|mobile|bad) or "latency,jitter,loss[,spike]".
    #[arg(long, default_value = "wifi")]
    link: String,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Probability per frame that a player's held input changes.
    #[arg(long, default_value_t = 0.08)]
    input_change: f64,
    /// Perturb peer B's state at this frame; the harness must report it.
    #[arg(long)]
    inject_desync: Option<u32>,
    /// Fail if any rollback is deeper than this many frames.
    #[arg(long)]
    max_depth: Option<u32>,
    #[arg(long)]
    json: bool,
}

fn run_cli(a: Args) -> anyhow::Result<bool> {
    let cfg = RollbackConfig {
        frames: a.frames,
        input_delay: a.input_delay,
        max_prediction: a.max_prediction,
        link: LinkProfile::parse(&a.link)?,
        seed: a.seed,
        inject_desync: a.inject_desync,
        input_change: a.input_change,
    };
    anyhow::ensure!(a.frames > 0, "--frames must be > 0");
    let r = run(&cfg);
    let depth = r.peers[0].max_depth.max(r.peers[1].max_depth);
    let depth_ok = a.max_depth.is_none_or(|m| depth <= m);
    if a.json {
        println!("{}", serde_json::to_string_pretty(&r)?);
    } else {
        println!(
            "frames {}  ticks {}  virtual {:.1}s  link {}",
            r.frames,
            r.ticks,
            r.virtual_ms / 1000.0,
            a.link
        );
        for (i, p) in r.peers.iter().enumerate() {
            println!(
                "peer {}: rollbacks {:5}  max depth {:2}  resim frames {:6}  mispredictions {:5}  stall ticks {}",
                i, p.rollbacks, p.max_depth, p.resimulated_frames, p.mispredictions, p.stall_ticks
            );
        }
        println!(
            "rollback rate {:.3}/frame  avg depth {:.2}",
            r.rollback_rate, r.avg_depth
        );
        println!(
            "final checksums {} {}",
            r.final_checksum[0], r.final_checksum[1]
        );
        match r.first_desync_frame {
            Some(f) => println!("DESYNC: first divergent frame {f}"),
            None if r.completed => println!("OK: all {} frame checksums match", r.frames),
            None => println!("INCOMPLETE: peers did not confirm all frames"),
        }
        if !depth_ok {
            println!("FAIL: max rollback depth {depth} exceeds limit");
        }
    }
    Ok(r.completed && r.first_desync_frame.is_none() && depth_ok)
}

fn main() -> ExitCode {
    finish(run_cli(Args::parse()))
}
