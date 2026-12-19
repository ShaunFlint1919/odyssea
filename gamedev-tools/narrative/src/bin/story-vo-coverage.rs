//! story-vo-coverage: voice-over coverage, bark matrix and recording budgets.

use clap::Parser;
use gdt_narrative::common::{
    check_exit, parse_toml, print_diags, read_text, run_main, table, write_output,
};
use gdt_narrative::play::load_story;
use gdt_narrative::vo::{analyze, collect_lines, VoManifest};
use std::path::PathBuf;
use std::process::ExitCode;

/// Compare dialogue lines (from Tidescript sources or compiled JSON) with a VO
/// manifest: per-language coverage, orphan takes, per-character line/word
/// budgets, estimated studio time and bark coverage per context.
///
/// Fails when a language is below its required coverage, a required bark
/// context is under-filled, or line ids collide across scripts.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// VO manifest (TOML).
    manifest: PathBuf,
    /// Story scripts (.tide or compiled .json); repeatable.
    #[arg(long = "script", required = true)]
    scripts: Vec<PathBuf>,
    /// Write the list of missing line ids per language as CSV.
    #[arg(long)]
    missing_csv: Option<PathBuf>,
    #[arg(long)]
    json: bool,
    #[arg(short, long)]
    output: Option<PathBuf>,
}

fn main() -> ExitCode {
    run_main(|| {
        let cli = Cli::parse();
        let file = cli.manifest.display().to_string();
        let text = read_text(&cli.manifest)?;
        let m: VoManifest = parse_toml(&text, &file)?;
        let stories = cli
            .scripts
            .iter()
            .map(|p| load_story(p))
            .collect::<Result<Vec<_>, _>>()?;
        let lines = collect_lines(&stories);
        let (r, d) = analyze(&lines, &m, &file, &text);
        if let Some(p) = &cli.missing_csv {
            let mut csv = String::from("lang,line_id,speaker,words,source\n");
            for l in &r.languages {
                for id in &l.missing {
                    if let Some(vl) = lines.iter().find(|x| &x.id == id) {
                        csv += &format!(
                            "{},{},{},{},{}:{}\n",
                            l.lang, id, vl.speaker, vl.words, vl.file, vl.line
                        );
                    }
                }
            }
            write_output(Some(p), &csv)?;
        }
        let out = if cli.json {
            serde_json::to_string_pretty(&serde_json::json!({ "report": r, "diagnostics": d }))?
                + "\n"
        } else {
            print_diags(&d);
            let langs: Vec<Vec<String>> = r
                .languages
                .iter()
                .map(|l| {
                    vec![
                        l.lang.clone(),
                        format!("{}/{}", l.recorded, l.total),
                        format!("{:.1}%", l.coverage * 100.0),
                        format!("{:.0}%", l.required * 100.0),
                        format!("{:.1}", l.remaining_minutes),
                        l.remaining_sessions.to_string(),
                    ]
                })
                .collect();
            let chars: Vec<Vec<String>> = r
                .characters
                .iter()
                .map(|c| {
                    let barks: Vec<String> =
                        c.barks.iter().map(|(k, v)| format!("{k}:{v}")).collect();
                    vec![
                        c.character.clone(),
                        c.lines.to_string(),
                        c.words.to_string(),
                        format!("{:.1}", c.minutes_per_language),
                        barks.join(" "),
                    ]
                })
                .collect();
            table(
                &[
                    "lang", "recorded", "coverage", "required", "min left", "sessions",
                ],
                &langs,
            ) + "\n"
                + &table(
                    &["character", "lines", "words", "min/lang", "barks"],
                    &chars,
                )
        };
        write_output(cli.output.as_deref(), &out)?;
        Ok(check_exit(&d))
    })
}
