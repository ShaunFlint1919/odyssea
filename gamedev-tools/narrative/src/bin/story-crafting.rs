//! story-crafting: crafting recipe graph checker and cost calculator.

use clap::Parser;
use gdt_narrative::common::{
    check_exit, parse_toml, print_diags, read_text, run_main, table, write_output,
};
use gdt_narrative::crafting::{check, qty, CraftFile, Graph};
use std::path::PathBuf;
use std::process::ExitCode;

/// Check a recipe graph and compute the cheapest raw cost of every item.
///
/// Fails on unknown inputs, recipe cycles (unless --allow-cycles), items
/// unobtainable from base resources, duplicate recipes and self-consuming recipes.
#[derive(Parser)]
#[command(version)]
struct Cli {
    /// Recipes: [[resource]] (id, cost) and [[recipe]] (id, output, qty, inputs, station).
    input: PathBuf,
    /// Print the cheapest recipe tree for this item.
    #[arg(long)]
    item: Option<String>,
    /// Quantity for --item.
    #[arg(long, default_value_t = 1.0)]
    qty: f64,
    /// Report cycles as warnings instead of errors.
    #[arg(long)]
    allow_cycles: bool,
    #[arg(long)]
    json: bool,
    #[arg(short, long)]
    output: Option<PathBuf>,
}

fn main() -> ExitCode {
    run_main(|| {
        let cli = Cli::parse();
        let file = cli.input.display().to_string();
        let text = read_text(&cli.input)?;
        let cf: CraftFile = parse_toml(&text, &file)?;
        let (r, d) = check(&cf, cli.allow_cycles, &file, &text);
        let out = if cli.json {
            serde_json::to_string_pretty(
                &serde_json::json!({ "items": r.items, "diagnostics": d }),
            )? + "\n"
        } else {
            print_diags(&d);
            let mut s = String::new();
            if let Some(item) = &cli.item {
                if !r.items.iter().any(|i| &i.item == item) {
                    anyhow::bail!("unknown item '{item}'");
                }
                Graph::build(&cf).tree(item, cli.qty, 0, &mut s);
            } else {
                let rows: Vec<Vec<String>> = r
                    .items
                    .iter()
                    .map(|i| {
                        let raw: Vec<String> = i
                            .raw
                            .iter()
                            .map(|(k, v)| format!("{}x{k}", qty(*v)))
                            .collect();
                        vec![
                            i.item.clone(),
                            i.cost.map_or("UNOBTAINABLE".into(), |c| format!("{c:.2}")),
                            i.best_recipe.clone().unwrap_or_else(|| {
                                if i.cost.is_some() {
                                    "(raw)".into()
                                } else {
                                    "-".into()
                                }
                            }),
                            raw.join(" "),
                        ]
                    })
                    .collect();
                s = table(&["item", "cost", "cheapest recipe", "raw inputs"], &rows);
            }
            s
        };
        write_output(cli.output.as_deref(), &out)?;
        Ok(check_exit(&d))
    })
}
