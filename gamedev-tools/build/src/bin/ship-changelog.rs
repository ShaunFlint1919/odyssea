//! ship-changelog: conventional commits -> semver bump + grouped changelog.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_build::changelog::{parse_log, render_dev, render_player, summarize};
use gdt_build::common::{
    atomic_write, read_string, run_main, to_json_pretty, Version, EXIT_FAIL, EXIT_OK,
};

/// Parse a commit-log text export (git log format), suggest the next
/// semantic version and render a grouped Markdown changelog.
#[derive(Parser)]
#[command(name = "ship-changelog", version)]
struct Cli {
    /// Commit log text file.
    log: PathBuf,
    /// Current released version.
    #[arg(long, default_value = "0.1.0")]
    current: String,
    /// Render player-facing patch notes (tagged commits only).
    #[arg(long)]
    player: bool,
    /// Include non-feature commits in the developer changelog.
    #[arg(long)]
    all: bool,
    /// Fail (exit 1) if any non-merge commit is not conventional.
    #[arg(long)]
    strict: bool,
    /// Release date for the heading (defaults to the newest commit date).
    #[arg(long)]
    date: Option<String>,
    /// Write the Markdown changelog here.
    #[arg(short, long)]
    out: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    run_main(|| {
        let cli = Cli::parse();
        let commits = parse_log(&read_string(&cli.log)?);
        let current = Version::parse(&cli.current)?;
        let sum = summarize(&commits, current);
        let date = cli
            .date
            .clone()
            .or_else(|| commits.iter().map(|c| c.date.clone()).max())
            .unwrap_or_default();
        let md = if cli.player {
            render_player(&commits, &sum)
        } else {
            render_dev(&commits, &sum, &date, cli.all)
        };
        if let Some(o) = &cli.out {
            atomic_write(o, md.as_bytes())?;
        }
        if cli.json {
            println!(
                "{}",
                to_json_pretty(&serde_json::json!({"summary": sum, "commits": commits}))
            );
        } else {
            println!(
                "{} commit(s), {} conventional; bump {:?}: {} -> {}",
                sum.commits, sum.conventional, sum.bump, sum.current, sum.next
            );
            for nc in &sum.non_conventional {
                println!("  non-conventional: {nc}");
            }
            if cli.out.is_none() {
                print!("\n{md}");
            }
        }
        Ok(if cli.strict && !sum.non_conventional.is_empty() {
            EXIT_FAIL
        } else {
            EXIT_OK
        })
    })
}
