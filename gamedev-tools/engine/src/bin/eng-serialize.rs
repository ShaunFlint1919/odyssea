//! eng-serialize: JSON vs custom compact binary for a game-state schema.

use clap::Parser;
use gdt_engine::common::{exit_with, measure, read_to_string, write_file, BenchOpts, Report};
use gdt_engine::serialize::{decode_into, encode, gen_state, strip_v2, GameState, LATEST};

#[derive(Parser, Debug)]
#[command(
    name = "eng-serialize",
    about = "Compare JSON vs a compact varint/bit-packed binary format for game state: size, encode/decode speed, round-trip equality, version tolerance"
)]
struct Cli {
    /// Number of entities in the generated state (players = n/100).
    #[arg(long, default_value_t = 20_000)]
    n: usize,
    /// Load the state from a JSON file instead of generating it.
    #[arg(long)]
    input: Option<String>,
    /// Write the binary encoding to this path.
    #[arg(long)]
    write_bin: Option<String>,
    /// Write the JSON encoding to this path.
    #[arg(long)]
    write_json: Option<String>,
    /// Fail (exit 1) if binary size / JSON size exceeds this ratio.
    #[arg(long)]
    max_size_ratio: Option<f64>,
    #[command(flatten)]
    bench: BenchOpts,
}

fn run() -> anyhow::Result<i32> {
    let cli = Cli::parse();
    let o = &cli.bench;
    let state: GameState = match &cli.input {
        Some(p) => serde_json::from_str(&read_to_string(p)?)
            .map_err(|e| anyhow::anyhow!("parsing {p}: {e}"))?,
        None => gen_state(cli.n.max(1), o.seed),
    };
    let records = (state.players.len() + state.entities.len()).max(1) as u64;
    let mut rep = Report::new(
        "eng-serialize",
        serde_json::json!({"input": cli.input, "players": state.players.len(),
            "entities": state.entities.len(), "bench": o}),
    );

    let mut json = Vec::with_capacity(1 << 20);
    let r = measure(o, records, || {
        json.clear();
        serde_json::to_writer(&mut json, &state).expect("serialize");
        json.len() as u64
    });
    rep.bench("json/encode", records, r);
    let mut json_back = GameState::default();
    let r = measure(o, records, || {
        json_back = serde_json::from_slice(&json).expect("deserialize");
        json_back.entities.len() as u64
    });
    rep.bench("json/decode (allocating)", records, r);

    let mut bin = Vec::with_capacity(1 << 20);
    let r = measure(o, records, || {
        encode(&state, LATEST, &mut bin);
        bin.len() as u64
    });
    rep.bench("binary/encode", records, r);
    let mut bin_back = GameState::default();
    let mut err = None;
    let r = measure(o, records, || {
        if let Err(e) = decode_into(&bin, LATEST, &mut bin_back) {
            err = Some(e.to_string());
        }
        bin_back.entities.len() as u64
    });
    rep.bench("binary/decode (buffer reuse)", records, r);
    if let Some(e) = err {
        anyhow::bail!("binary decode failed: {e}");
    }

    rep.check(
        "json-roundtrip-equal",
        json_back == state,
        "decoded == original",
    );
    rep.check(
        "binary-roundtrip-equal",
        bin_back == state,
        "decoded == original (bit-exact floats)",
    );
    let stripped = strip_v2(&state);
    let mut tmp = GameState::default();
    let v1_reads_v2 = decode_into(&bin, 1, &mut tmp).is_ok() && tmp == stripped;
    rep.check(
        "v1-reader-skips-v2-fields",
        v1_reads_v2,
        "unknown trailing record fields skipped",
    );
    let mut v1 = Vec::new();
    encode(&state, 1, &mut v1);
    let v2_reads_v1 = decode_into(&v1, 2, &mut tmp).is_ok() && tmp == stripped;
    rep.check(
        "v2-reader-defaults-missing",
        v2_reads_v1,
        "missing fields take defaults",
    );
    let truncated = decode_into(&bin[..bin.len() / 2], LATEST, &mut tmp).is_err();
    rep.check(
        "truncation-detected",
        truncated,
        "half buffer rejected with an error",
    );

    let ratio = bin.len() as f64 / json.len().max(1) as f64;
    rep.info("json_bytes", json.len());
    rep.info("binary_bytes", bin.len());
    rep.info("binary_v1_bytes", v1.len());
    rep.info(
        "size_ratio_binary_over_json",
        (ratio * 1000.0).round() / 1000.0,
    );
    rep.info(
        "binary_bytes_per_record",
        (bin.len() as f64 / records as f64 * 10.0).round() / 10.0,
    );
    if let Some(max) = cli.max_size_ratio {
        rep.check(
            "size-ratio",
            ratio <= max,
            format!("{ratio:.3} vs max {max}"),
        );
    }
    if let Some(p) = &cli.write_bin {
        write_file(p, &bin)?;
    }
    if let Some(p) = &cli.write_json {
        write_file(p, &json)?;
    }
    Ok(rep.finish(o.max_ns_per_op, o.json))
}

fn main() {
    exit_with(run())
}
