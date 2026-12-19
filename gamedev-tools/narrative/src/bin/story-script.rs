//! story-script: compile Tidescript branching dialogue to JSON with line-numbered errors.

use anyhow::Context;
use clap::Parser;
use gdt_narrative::common::{
    check_exit, error_count, print_diags, read_text, run_main, write_output,
};
use gdt_narrative::script::compile;
use std::path::PathBuf;
use std::process::ExitCode;

/// Compile a Tidescript (.tide) branching-dialogue script to JSON.
///
/// Errors: unknown goto targets, undeclared variables, unreachable knots,
/// dead ends without `-> END`, duplicate knots/line ids, malformed lines.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Tidescript source file.
    input: PathBuf,
    /// Write compiled JSON here (default: stdout).
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Only check; do not emit the compiled story.
    #[arg(long)]
    check: bool,
    /// Print diagnostics and a summary as JSON on stdout.
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    run_main(|| {
        let cli = Cli::parse();
        let src = read_text(&cli.input)?;
        let out = compile(&src, &cli.input.display().to_string());
        if cli.json {
            let summary = serde_json::json!({
                "ok": error_count(&out.diags) == 0,
                "errors": error_count(&out.diags),
                "knots": out.story.as_ref().map(|s| s.knots.len()),
                "lines": out.story.as_ref().map(|s| s.lines().count()),
                "diagnostics": out.diags,
            });
            println!("{}", serde_json::to_string_pretty(&summary)?);
        } else {
            print_diags(&out.diags);
        }
        if let Some(story) = &out.story {
            if !cli.check {
                let json = serde_json::to_string_pretty(story)? + "\n";
                if cli.json && cli.output.is_none() {
                    // stdout already used for the report
                } else {
                    write_output(cli.output.as_deref(), &json).context("writing compiled story")?;
                }
            }
            if !cli.json {
                eprintln!(
                    "compiled {} knots, {} lines, {} variables",
                    story.knots.len(),
                    story.lines().count(),
                    story.vars.len()
                );
            }
        }
        Ok(check_exit(&out.diags))
    })
}
