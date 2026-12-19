//! story-save: save-game inspector and differ.

use clap::{Parser, Subcommand};
use gdt_narrative::common::{
    check_exit, load_json, load_toml, print_diags, run_main, write_output, EXIT_FAIL, EXIT_OK,
};
use gdt_narrative::items::ItemDb;
use gdt_narrative::quests::QuestDb;
use gdt_narrative::save::{inspect, json_diff, semantic_diff, view, Change};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Inspect JSON save games against the quest/item databases, or diff two saves.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Summarise a save and validate it. Fails on references to removed quests/items,
    /// invalid quest states, quests active/done before their prerequisites,
    /// bad quantities and level/XP mismatches.
    Inspect {
        save: PathBuf,
        #[arg(long)]
        quests: Option<PathBuf>,
        #[arg(long)]
        items: Option<PathBuf>,
        #[arg(long)]
        json: bool,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Structural + semantic diff (XP, items, quest transitions, flags).
    Diff {
        old: PathBuf,
        new: PathBuf,
        /// Exit 1 if a quest moved backwards or a set flag was cleared.
        #[arg(long)]
        fail_on_regression: bool,
        #[arg(long)]
        json: bool,
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
}

fn load_view(p: &Path) -> anyhow::Result<(Value, gdt_narrative::save::SaveView)> {
    let v: Value = load_json(p)?;
    let s = view(&v).map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))?;
    Ok((v, s))
}

fn main() -> ExitCode {
    run_main(|| match Cli::parse().cmd {
        Cmd::Inspect {
            save,
            quests,
            items,
            json,
            output,
        } => {
            let (_, s) = load_view(&save)?;
            let q: Option<QuestDb> = quests.as_deref().map(load_toml).transpose()?;
            let i: Option<ItemDb> = items.as_deref().map(load_toml).transpose()?;
            let (r, d) = inspect(&s, q.as_ref(), i.as_ref(), &save.display().to_string());
            let out = if json {
                serde_json::to_string_pretty(
                    &serde_json::json!({ "summary": r, "diagnostics": d }),
                )? + "\n"
            } else {
                print_diags(&d);
                let states: Vec<String> = r
                    .quests_by_state
                    .iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect();
                format!(
                    "level {} ({} XP)\nflags set: {}\ninventory: {} kinds, {} total\nquests: {}\n",
                    r.level.map_or("?".into(), |l| l.to_string()),
                    r.xp.map_or("?".into(), |x| x.to_string()),
                    r.flags_set,
                    r.items,
                    r.total_qty,
                    states.join(" ")
                )
            };
            write_output(output.as_deref(), &out)?;
            Ok(check_exit(&d))
        }
        Cmd::Diff {
            old,
            new,
            fail_on_regression,
            json,
            output,
        } => {
            let (va, sa) = load_view(&old)?;
            let (vb, sb) = load_view(&new)?;
            let mut changes = Vec::new();
            json_diff(&va, &vb, "", &mut changes);
            let sd = semantic_diff(&sa, &sb);
            let out = if json {
                serde_json::to_string_pretty(
                    &serde_json::json!({ "semantic": sd, "changes": changes }),
                )? + "\n"
            } else {
                let mut s = format!("XP {:+}, levels {:+}\n", sd.xp_gained, sd.levels_gained);
                for (k, v) in &sd.items {
                    s += &format!("item {k}: {v:+}\n");
                }
                for (k, (a, b)) in &sd.quests {
                    s += &format!("quest {k}: {a} -> {b}\n");
                }
                for (k, (a, b)) in &sd.flags {
                    s += &format!("flag {k}: {a} -> {b}\n");
                }
                for r in &sd.regressions {
                    s += &format!("REGRESSION: {r}\n");
                }
                s += &format!("-- {} raw changes\n", changes.len());
                for c in &changes {
                    s += &match c {
                        Change::Added { path, new } => format!("+ {path} = {new}\n"),
                        Change::Removed { path, old } => format!("- {path} (was {old})\n"),
                        Change::Changed { path, old, new } => format!("~ {path}: {old} -> {new}\n"),
                    };
                }
                s
            };
            write_output(output.as_deref(), &out)?;
            let fail = fail_on_regression && !sd.regressions.is_empty();
            Ok(ExitCode::from(if fail { EXIT_FAIL } else { EXIT_OK }))
        }
    })
}
