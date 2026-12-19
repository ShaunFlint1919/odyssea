//! story-quests: quest dependency validator with level gating and critical path.

use clap::Parser;
use gdt_narrative::common::{
    check_exit, parse_toml, print_diags, read_text, run_main, write_output,
};
use gdt_narrative::items::ItemDb;
use gdt_narrative::quests::{check, QuestDb};
use std::path::PathBuf;
use std::process::ExitCode;

/// Validate a quest database (TOML).
///
/// Fails on duplicate ids, unknown prerequisites, prerequisite cycles,
/// unreachable quests, rewards referencing unknown items (with --items),
/// and level requirements that the XP curve makes impossible to meet.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Quest database (TOML with [[quest]] tables and an optional [curve]).
    quests: PathBuf,
    /// Item database used to validate quest rewards.
    #[arg(long)]
    items: Option<PathBuf>,
    /// JSON report on stdout.
    #[arg(long)]
    json: bool,
    /// Write the report to a file instead of stdout.
    #[arg(short, long)]
    output: Option<PathBuf>,
}

fn main() -> ExitCode {
    run_main(|| {
        let cli = Cli::parse();
        let file = cli.quests.display().to_string();
        let text = read_text(&cli.quests)?;
        let db: QuestDb = parse_toml(&text, &file)?;
        let items = match &cli.items {
            Some(p) => Some(parse_toml::<ItemDb>(&read_text(p)?, &p.display().to_string())?.ids()),
            None => None,
        };
        let (r, d) = check(&db, items.as_ref(), &file, &text);
        let out = if cli.json {
            serde_json::to_string_pretty(&serde_json::json!({ "report": r, "diagnostics": d }))?
                + "\n"
        } else {
            print_diags(&d);
            let mut s = format!("quests: {} ({} completable)\n", r.quests, r.completable);
            s += &format!(
                "critical path ({} quests, {} XP): {}\n",
                r.critical_path.len(),
                r.critical_path_xp,
                r.critical_path.join(" -> ")
            );
            if !r.main_path.is_empty() {
                s += &format!(
                    "main story path ({} quests): {}\n",
                    r.main_path.len(),
                    r.main_path.join(" -> ")
                );
            }
            if let Some(l) = r.max_reachable_level {
                s += &format!("max level reachable from all quests: {l}\n");
            }
            s
        };
        write_output(cli.output.as_deref(), &out)?;
        Ok(check_exit(&d))
    })
}
