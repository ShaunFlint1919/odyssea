use anyhow::Result;
use clap::Parser;
use gdt_audio::common::{fmt_db, read_toml, write_file};
use gdt_audio::mix_graph::{self, MixGraph, SumMode};
use std::path::PathBuf;
use std::process::ExitCode;

/// Validate a mixer bus graph described in TOML.
///
/// Detects unknown references, routing cycles, orphan/unreachable buses, worst-case gain
/// staging that would clip (sources x voices through bus gains, sends and limiters), and broken
/// ducking (self-ducking, sidechain feeding its own target, bad amounts). Exits 1 on errors.
#[derive(Parser, Debug)]
#[command(name = "aud-mix-graph", version)]
struct Cli {
    graph: PathBuf,
    /// Override the summing model used for gain staging.
    #[arg(long, value_enum)]
    sum: Option<SumMode>,
    /// Override the required headroom in dB.
    #[arg(long)]
    headroom_db: Option<f64>,
    /// Write a Graphviz DOT rendering of the graph.
    #[arg(long)]
    dot: Option<PathBuf>,
    /// Treat warnings as failures.
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> Result<bool> {
    let mut g: MixGraph = read_toml(&cli.graph)?;
    if let Some(s) = cli.sum {
        g.sum = s;
    }
    if let Some(h) = cli.headroom_db {
        g.headroom_db = h;
    }
    let rep = mix_graph::analyze(&g);
    if let Some(d) = &cli.dot {
        write_file(d, mix_graph::to_dot(&g).as_bytes())?;
    }
    let ok = rep.ok() && (!cli.strict || rep.findings.is_empty());
    if cli.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({"ok": ok, "report": rep}))?
        );
    } else {
        println!("{:<20} {:>10} {:>10}", "bus", "in (dBFS)", "out (dBFS)");
        for l in &rep.levels {
            println!(
                "{:<20} {:>10} {:>10}",
                l.bus,
                fmt_db(l.input_peak_db.unwrap_or(f64::NEG_INFINITY)),
                fmt_db(l.output_peak_db.unwrap_or(f64::NEG_INFINITY))
            );
        }
        for f in &rep.findings {
            println!(
                "{} [{}] {}",
                if f.error { "ERROR" } else { "warn " },
                f.code,
                f.message
            );
        }
        println!(
            "{} buses, {} sources, {} sends, {} ducks -> {}",
            g.buses.len(),
            g.sources.len(),
            g.sends.len(),
            g.ducks.len(),
            if ok { "OK" } else { "FAIL" }
        );
    }
    Ok(ok)
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}
