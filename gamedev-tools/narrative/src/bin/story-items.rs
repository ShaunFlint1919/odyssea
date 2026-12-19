//! story-items: item database validator.

use clap::Parser;
use gdt_narrative::common::{
    check_exit, load_toml, parse_toml, print_diags, read_text, run_main, table, write_output,
};
use gdt_narrative::items::{check, flatten_loc, CheckOpts, ItemDb};
use std::collections::HashSet;
use std::path::PathBuf;
use std::process::ExitCode;

/// Validate an item database (TOML).
///
/// Fails on duplicate/invalid ids, unknown rarities, stats outside the rarity
/// range or budget, buy prices outside the rarity band, sell >= buy, missing
/// icons or loc keys, and sets that reference unknown items.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Item database with [rarity.*], [[item]] and [[set]] tables.
    items: PathBuf,
    /// Localisation table (TOML); every item loc_key must exist in it.
    #[arg(long)]
    loc: Option<PathBuf>,
    /// Directory icons are resolved against; missing files are errors.
    #[arg(long)]
    asset_root: Option<PathBuf>,
    /// JSON report on stdout.
    #[arg(long)]
    json: bool,
    #[arg(short, long)]
    output: Option<PathBuf>,
}

fn main() -> ExitCode {
    run_main(|| {
        let cli = Cli::parse();
        let file = cli.items.display().to_string();
        let text = read_text(&cli.items)?;
        let db: ItemDb = parse_toml(&text, &file)?;
        let loc_keys = match &cli.loc {
            Some(p) => {
                let v: toml::Value = load_toml(p)?;
                let mut keys = HashSet::new();
                flatten_loc(&v, "", &mut keys);
                Some(keys)
            }
            None => None,
        };
        let opts = CheckOpts {
            loc_keys: loc_keys.as_ref(),
            asset_root: cli.asset_root.as_deref(),
        };
        let (s, d) = check(&db, &opts, &file, &text);
        let out = if cli.json {
            serde_json::to_string_pretty(&serde_json::json!({ "summary": s, "diagnostics": d }))?
                + "\n"
        } else {
            print_diags(&d);
            let rows: Vec<Vec<String>> = s
                .by_rarity
                .iter()
                .map(|(r, n)| {
                    vec![
                        r.clone(),
                        n.to_string(),
                        format!("{:.1}", s.avg_buy_by_rarity[r]),
                    ]
                })
                .collect();
            format!(
                "{} items, {} sets\n{}",
                s.items,
                s.sets,
                table(&["rarity", "items", "avg buy"], &rows)
            )
        };
        write_output(cli.output.as_deref(), &out)?;
        Ok(check_exit(&d))
    })
}
