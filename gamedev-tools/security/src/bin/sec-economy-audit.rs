//! sec-economy-audit: transaction-log auditor (balances, dupes, unsourced mints, trade rings).
use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use gdt_security::common::{finish, read_json, to_json, write_json};
use gdt_security::economy::{audit, generate, AuditParams, EconomyLog, Finding};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "sec-economy-audit",
    version,
    about = "Audit an economy transaction log: negative balances, duplicated items, currency created without a source event, trade rings among new accounts"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate a synthetic ledger (deterministic for --seed)
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 80)]
        accounts: usize,
        #[arg(long, default_value_t = 4000)]
        txs: usize,
        /// Comma-separated exploits to inject: dupe, mint, ring, overdraft
        #[arg(long, default_value = "")]
        exploits: String,
        #[arg(long)]
        out: PathBuf,
    },
    /// Audit a ledger; exit 1 if anything is found
    Audit {
        log: PathBuf,
        /// Accounts younger than this many days count as new (ring detection)
        #[arg(long, default_value_t = 7.0)]
        new_days: f64,
        #[arg(long, default_value_t = 3)]
        min_ring: usize,
        #[arg(long, default_value_t = 1000)]
        min_ring_flow: i64,
        #[arg(long)]
        json: bool,
    },
}

fn tag(f: &Finding) -> &'static str {
    match f {
        Finding::NegativeBalance { .. } => "negative_balance",
        Finding::UnsourcedMint { .. } => "unsourced_mint",
        Finding::SourceReused { .. } => "source_reused",
        Finding::DuplicateItem { .. } => "duplicate_item",
        Finding::PhantomItemTransfer { .. } => "phantom_item_transfer",
        Finding::Malformed { .. } => "malformed",
        Finding::TradeRing { .. } => "trade_ring",
    }
}

fn describe(f: &Finding) -> String {
    match f {
        Finding::NegativeBalance {
            tx,
            account,
            balance,
        } => format!("{tx}: {account} balance went to {balance}"),
        Finding::UnsourcedMint {
            tx,
            account,
            amount,
        } => format!("{tx}: {amount} created for {account} with no valid source event"),
        Finding::SourceReused {
            tx,
            source,
            first_tx,
        } => format!("{tx}: source {source} already redeemed by {first_tx}"),
        Finding::DuplicateItem { tx, item } => format!("{tx}: item {item} created twice"),
        Finding::PhantomItemTransfer {
            tx,
            item,
            from,
            owner,
        } => {
            format!(
                "{tx}: {from} transferred {item} but owner is {}",
                owner.as_deref().unwrap_or("nobody")
            )
        }
        Finding::Malformed { tx, reason } => format!("{tx}: {reason}"),
        Finding::TradeRing {
            accounts,
            transfers,
            flow,
        } => {
            format!(
                "{} new accounts cycled {flow} in {transfers} transfers: {}",
                accounts.len(),
                accounts.join(" -> ")
            )
        }
    }
}

fn run() -> Result<bool> {
    match Cli::parse().cmd {
        Cmd::Gen {
            seed,
            accounts,
            txs,
            exploits,
            out,
        } => {
            if accounts < 3 {
                bail!("--accounts must be >= 3");
            }
            let ex: Vec<&str> = exploits
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            for e in &ex {
                if !["dupe", "mint", "ring", "overdraft"].contains(e) {
                    bail!("unknown exploit '{e}'");
                }
            }
            let log = generate(seed, accounts, txs, &ex);
            write_json(&out, &log)?;
            println!("wrote {} transactions to {}", log.txs.len(), out.display());
            Ok(true)
        }
        Cmd::Audit {
            log,
            new_days,
            min_ring,
            min_ring_flow,
            json,
        } => {
            if new_days < 0.0 || min_ring < 2 {
                bail!("--new-days must be >= 0 and --min-ring >= 2");
            }
            let l: EconomyLog = read_json(&log)?;
            let p = AuditParams {
                new_account_secs: (new_days * 86_400.0) as u64,
                min_ring,
                min_ring_flow,
            };
            let findings = audit(&l, &p);
            let mut summary: BTreeMap<&str, usize> = BTreeMap::new();
            for f in &findings {
                *summary.entry(tag(f)).or_default() += 1;
            }
            if json {
                println!(
                    "{}",
                    to_json(
                        &serde_json::json!({ "transactions": l.txs.len(), "summary": summary, "findings": findings })
                    )
                );
            } else {
                println!(
                    "audited {} transactions over {} accounts",
                    l.txs.len(),
                    l.accounts.len()
                );
                for f in &findings {
                    println!("  [{}] {}", tag(f), describe(f));
                }
                if findings.is_empty() {
                    println!("ledger is consistent");
                } else {
                    let s: Vec<String> = summary.iter().map(|(k, v)| format!("{k}={v}")).collect();
                    println!("{} findings: {}", findings.len(), s.join(" "));
                }
            }
            Ok(findings.is_empty())
        }
    }
}

fn main() -> ExitCode {
    finish(run())
}
