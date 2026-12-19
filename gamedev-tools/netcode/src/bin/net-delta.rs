//! net-delta: snapshot delta-compression bench.
use clap::Parser;
use gdt_netcode::common::{finish, load_toml, LinkProfile};
use gdt_netcode::delta::{run, Schema};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "net-delta",
    about = "Bench baseline-relative delta compression + quantization for an entity schema (TOML)",
    after_help = "Exit codes: 0 within budget, 1 over budget / decode mismatch / quantization error, 2 usage or parse error"
)]
struct Args {
    /// Schema TOML (tick_rate, entities, ticks, budget_kbps, [[fields]]).
    schema: String,
    /// Link used for snapshot/ack loss (affects baseline age).
    #[arg(long, default_value = "good")]
    link: String,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Override the schema's budget (kbps).
    #[arg(long)]
    budget_kbps: Option<f64>,
    #[arg(long)]
    json: bool,
}

fn run_cli(a: Args) -> anyhow::Result<bool> {
    let mut schema: Schema = load_toml(&a.schema)?;
    if let Some(b) = a.budget_kbps {
        schema.budget_kbps = b;
    }
    let r = run(&schema, LinkProfile::parse(&a.link)?, a.seed)?;
    if a.json {
        println!("{}", serde_json::to_string_pretty(&r)?);
    } else {
        println!(
            "{} entities x {} ticks @ {} Hz, link {}",
            r.entities, r.ticks, schema.tick_rate, a.link
        );
        println!(
            "{:<16} {:>5} {:>12} {:>12}",
            "field", "bits", "max err", "mean err"
        );
        for f in &r.fields {
            println!(
                "{:<16} {:>5} {:>12.6} {:>12.6}",
                f.name, f.bits_full, f.max_quant_error, f.mean_quant_error
            );
        }
        println!(
            "full snapshot: {} bits/entity, {:.1} kbps",
            r.full_bits_per_entity, r.full_kbps
        );
        println!(
            "delta:         {:.2} bits/entity/tick, {:.1} kbps (ratio {:.2}x, peak packet {} B, avg baseline age {:.1} ticks)",
            r.delta_bits_per_entity_tick,
            r.delta_kbps,
            r.compression_ratio,
            r.peak_packet_bytes,
            r.avg_baseline_age
        );
        println!("decode mismatches: {}", r.decode_mismatches);
        println!(
            "{}: {:.1} kbps vs budget {:.1} kbps",
            if r.pass { "OK" } else { "FAIL" },
            r.delta_kbps,
            r.budget_kbps
        );
    }
    Ok(r.pass)
}

fn main() -> ExitCode {
    finish(run_cli(Args::parse()))
}
