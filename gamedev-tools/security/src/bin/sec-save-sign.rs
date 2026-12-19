//! sec-save-sign: sign / verify save files with HMAC-SHA256, version and rollback counter.
use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use gdt_security::common::{
    derive_key, finish, hex, load_key, read_bytes, read_json, read_text, to_json, write_bytes,
    write_json,
};
use gdt_security::save::{parse_save, sign, verify, CounterState, Verdict};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "sec-save-sign",
    version,
    about = "Sign and verify save files (HMAC-SHA256 + format version + monotonic rollback counter)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Derive a deterministic 32-byte test key from --seed (hex). Use a real secret in production.
    Keygen {
        #[arg(long)]
        seed: u64,
        #[arg(long)]
        out: PathBuf,
    },
    /// Wrap a payload file in a signed envelope
    Sign {
        payload: PathBuf,
        #[arg(long)]
        key: PathBuf,
        #[arg(long, default_value = "slot1")]
        slot: String,
        /// Monotonic save counter (server increments on every accepted save)
        #[arg(long)]
        counter: u64,
        #[arg(long)]
        out: PathBuf,
    },
    /// Verify one or more envelopes in order; exit 1 on tamper/rollback
    Verify {
        saves: Vec<PathBuf>,
        #[arg(long)]
        key: PathBuf,
        /// Counter state JSON (last accepted counter per slot); missing file = empty
        #[arg(long)]
        state: Option<PathBuf>,
        /// Persist the advanced counter state back to --state
        #[arg(long)]
        update_state: bool,
        /// Write the authenticated payload of the last valid save here
        #[arg(long)]
        extract: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
}

fn run() -> Result<bool> {
    match Cli::parse().cmd {
        Cmd::Keygen { seed, out } => {
            write_bytes(
                &out,
                format!("{}\n", hex(&derive_key(seed, "gdt-save-sign"))).as_bytes(),
            )?;
            println!("wrote test key to {}", out.display());
            Ok(true)
        }
        Cmd::Sign {
            payload,
            key,
            slot,
            counter,
            out,
        } => {
            let k = load_key(&key)?;
            let data = read_bytes(&payload)?;
            let s = sign(&k, &slot, counter, &data);
            write_json(&out, &s)?;
            println!(
                "signed {} ({} bytes) slot={} counter={} -> {}",
                payload.display(),
                data.len(),
                slot,
                counter,
                out.display()
            );
            Ok(true)
        }
        Cmd::Verify {
            saves,
            key,
            state,
            update_state,
            extract,
            json,
        } => {
            if saves.is_empty() {
                bail!("no save files given");
            }
            if update_state && state.is_none() {
                bail!("--update-state requires --state");
            }
            let k = load_key(&key)?;
            let mut st: CounterState = match &state {
                Some(p) if p.exists() => read_json(p)?,
                _ => CounterState::default(),
            };
            let mut results = Vec::new();
            let mut all_ok = true;
            let mut last_payload = None;
            for path in &saves {
                let s = parse_save(&read_text(path)?)
                    .with_context(|| format!("reading {}", path.display()))?;
                let v = verify(&k, &s, &mut st, true);
                if v.ok() {
                    last_payload = Some(gdt_security::common::unhex(&s.payload_hex)?);
                }
                all_ok &= v.ok();
                results.push((path.display().to_string(), s.slot.clone(), s.counter, v));
            }
            if update_state {
                if let Some(p) = &state {
                    write_json(p, &st)?;
                }
            }
            if let (Some(p), Some(data)) = (&extract, &last_payload) {
                write_bytes(p, data)?;
            }
            if json {
                let arr: Vec<_> = results
                    .iter()
                    .map(|(f, slot, c, v)| serde_json::json!({ "file": f, "slot": slot, "counter": c, "verdict": v }))
                    .collect();
                println!(
                    "{}",
                    to_json(&serde_json::json!({ "ok": all_ok, "results": arr }))
                );
            } else {
                for (f, slot, c, v) in &results {
                    let msg = match v {
                        Verdict::Valid => "VALID".to_string(),
                        Verdict::Tampered => "TAMPERED (MAC mismatch)".to_string(),
                        Verdict::Rollback { counter, last_seen } => {
                            format!("ROLLBACK counter {counter} < last accepted {last_seen}")
                        }
                        Verdict::Fork { counter } => {
                            format!("FORK different save reusing counter {counter}")
                        }
                        other => format!("REJECTED {other:?}"),
                    };
                    println!("{f}: slot={slot} counter={c} {msg}");
                }
            }
            Ok(all_ok)
        }
    }
}

fn main() -> ExitCode {
    finish(run())
}
