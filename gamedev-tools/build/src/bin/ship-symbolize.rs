//! ship-symbolize: crash-log symbolizer and crash bucketing.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_build::common::{atomic_write, exit_for, read_string, run_main, to_json_pretty};
use gdt_build::symbolize::{bucket, parse_crash_log, render_crashes, symbolize, SymbolMap};

/// Resolve raw crash-log addresses against a linker map file (binary
/// search over sorted ranges, ASLR rebasing) and group crashes into buckets
/// by their top frames.
#[derive(Parser)]
#[command(name = "ship-symbolize", version)]
struct Cli {
    /// Crash log text file.
    log: PathBuf,
    /// Linker map file.
    #[arg(short, long)]
    map: PathBuf,
    /// Number of top frames forming a bucket signature.
    #[arg(long, default_value_t = 3)]
    depth: usize,
    /// Symbol prefixes skipped when building signatures. Repeatable.
    #[arg(long = "skip", default_values_t = ["abort".to_string(), "raise".to_string(), "Crash::".to_string()])]
    skip: Vec<String>,
    /// Fail if more than this percentage of frames are unresolved.
    #[arg(long, default_value_t = 10.0)]
    max_unresolved: f64,
    /// Write the symbolized log to this file.
    #[arg(short, long)]
    out: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    run_main(|| {
        let cli = Cli::parse();
        let map = SymbolMap::parse(&read_string(&cli.map)?)?;
        let mut crashes = parse_crash_log(&read_string(&cli.log)?)?;
        let (ok, bad) = symbolize(&map, &mut crashes);
        let buckets = bucket(&crashes, cli.depth, &cli.skip);
        let total = ok + bad;
        let pct = if total == 0 {
            0.0
        } else {
            100.0 * bad as f64 / total as f64
        };
        let passed = pct <= cli.max_unresolved;
        if let Some(o) = &cli.out {
            atomic_write(o, render_crashes(&crashes).as_bytes())?;
        }
        if cli.json {
            let v = serde_json::json!({
                "image": map.image, "crashes": crashes, "buckets": buckets,
                "resolved": ok, "unresolved": bad, "unresolved_percent": pct, "passed": passed,
            });
            println!("{}", to_json_pretty(&v));
        } else {
            println!(
                "{} crash(es), {} frame(s): {} resolved, {} unresolved ({:.1}%)",
                crashes.len(),
                total,
                ok,
                bad,
                pct
            );
            for b in &buckets {
                println!(
                    "  [{}] x{:<3} {}  ({})",
                    b.hash,
                    b.count,
                    b.signature,
                    b.reasons.join(", ")
                );
            }
            println!(
                "{}",
                if passed {
                    "PASSED"
                } else {
                    "FAILED (too many unresolved frames: stale map?)"
                }
            );
        }
        Ok(exit_for(passed))
    })
}
