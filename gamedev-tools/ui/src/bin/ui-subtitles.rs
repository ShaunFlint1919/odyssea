//! ui-subtitles: SRT/VTT validator and timing fixer.
use anyhow::Context;
use clap::Parser;
use gdt_ui::common::{read_text, report, run_main, write_text};
use gdt_ui::subtitles::{autofix, parse, validate, write, Format, Rules};
use std::path::PathBuf;

/// Validate SRT/WebVTT subtitles: overlaps, ordering, reading speed (chars per
/// second), line count and width (CJK-aware), min/max duration and gaps.
/// With --fix, timing is repaired and written to --out, then re-validated.
#[derive(Parser)]
#[command(name = "ui-subtitles", version)]
struct Cli {
    input: PathBuf,
    #[arg(long, default_value_t = 17.0)]
    max_cps: f64,
    #[arg(long, default_value_t = 2)]
    max_lines: usize,
    /// Max line width in columns (CJK counts double)
    #[arg(long, default_value_t = 42)]
    max_width: usize,
    #[arg(long, default_value_t = 833)]
    min_duration: u64,
    #[arg(long, default_value_t = 7000)]
    max_duration: u64,
    #[arg(long, default_value_t = 83)]
    min_gap: u64,
    /// With --fix: max delay applied to a cue to give the previous one more time
    #[arg(long, default_value_t = 500)]
    max_shift: u64,
    /// Repair timing and write the result to --out
    #[arg(long, requires = "out")]
    fix: bool,
    #[arg(short, long)]
    out: Option<PathBuf>,
    /// Treat warnings as failures
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn main() {
    run_main(|| {
        let cli = Cli::parse();
        let text = read_text(&cli.input)?;
        let (fmt, mut cues) = parse(&text).with_context(|| cli.input.display().to_string())?;
        let rules = Rules {
            max_cps: cli.max_cps,
            max_lines: cli.max_lines,
            max_line_width: cli.max_width,
            min_duration_ms: cli.min_duration,
            max_duration_ms: cli.max_duration,
            min_gap_ms: cli.min_gap,
            max_shift_ms: cli.max_shift,
        };
        if cli.fix {
            let n = autofix(&mut cues, &rules);
            let out = cli.out.as_ref().expect("clap enforces --out");
            let out_fmt = match out.extension().and_then(|e| e.to_str()) {
                Some("vtt") => Format::Vtt,
                Some("srt") => Format::Srt,
                _ => fmt,
            };
            write_text(out, &write(&cues, out_fmt))?;
            if !cli.json {
                println!("fixed {n} cue(s), wrote {}", out.display());
            }
        }
        let issues = validate(&cues, &rules);
        if !cli.json {
            println!("{} cue(s), format {:?}", cues.len(), fmt);
        }
        Ok(report("ui-subtitles", &issues, cli.json, cli.strict))
    })
}
