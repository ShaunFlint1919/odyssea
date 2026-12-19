//! be-receipts: store receipt ↔ grant ledger reconciliation.

use clap::Parser;
use gdt_backend::cli::{emit, run, verdict};
use gdt_backend::common::{load_jsonl, load_toml};
use gdt_backend::receipts::{self, Catalog, Grant, Receipt};
use serde_json::json;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "be-receipts",
    version,
    about = "Reconcile platform purchase receipts with the grant ledger: lost purchases, unbacked grants, receipt replays, price mismatches, unrevoked refunds"
)]
struct Cli {
    /// Catalog TOML (products with list prices, deadlines, production flag)
    #[arg(long)]
    catalog: PathBuf,
    /// Receipts JSONL from the store / payment provider
    #[arg(long)]
    receipts: PathBuf,
    /// Grants JSONL from the game's ledger
    #[arg(long)]
    grants: PathBuf,
    /// Audit time, unix seconds (default: latest timestamp in the inputs)
    #[arg(long)]
    now: Option<i64>,
    /// Lowest severity that fails the check: high, medium or low
    #[arg(long, default_value = "medium", value_parser = ["high", "medium", "low"])]
    fail_on: String,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    run(|| {
        let cat: Catalog = load_toml(&cli.catalog)?;
        let rs: Vec<Receipt> = load_jsonl(&cli.receipts)?;
        let gs: Vec<Grant> = load_jsonl(&cli.grants)?;
        let latest = rs
            .iter()
            .flat_map(|r| [Some(r.purchased_at), r.refunded_at])
            .chain(gs.iter().flat_map(|g| [Some(g.granted_at), g.revoked_at]))
            .flatten()
            .max()
            .unwrap_or(0);
        let now = cli.now.unwrap_or(latest);
        let rep = receipts::reconcile(&cat, &rs, &gs, now);
        let failing = rep.count(&cli.fail_on);
        let ok = failing == 0;
        emit(
            cli.json,
            &json!({"ok": ok, "now": now, "failing": failing, "report": &rep}),
            || {
                let mut s = format!(
                    "be-receipts: {} receipts, {} grants, audit time {now}\n",
                    rep.receipts, rep.grants
                );
                for (c, v) in &rep.revenue {
                    s += &format!(
                        "  revenue {c} {v:.2} (refunded {:.2})\n",
                        rep.refunded.get(c).copied().unwrap_or(0.0)
                    );
                }
                for f in &rep.findings {
                    s += &format!(
                        "  [{:<6}] {:<22} {:<10} {}\n",
                        f.issue.severity(),
                        serde_json::to_value(&f.issue)
                            .ok()
                            .and_then(|v| v.as_str().map(String::from))
                            .unwrap_or_default(),
                        f.transaction_id,
                        f.detail
                    );
                }
                s += &format!(
                    "{} ({failing} findings at or above {})\n",
                    verdict(ok),
                    cli.fail_on
                );
                s
            },
        )?;
        Ok(ok)
    })
}
