//! eng-string-intern: string interner benchmark + hashed-ID collision checker.

use clap::Parser;
use gdt_engine::common::{exit_with, measure, read_to_string, BenchOpts, Report};
use gdt_engine::hash::{Fnv64Hasher, HashKind};
use gdt_engine::intern::{collisions, gen_names, Interner};
use std::collections::HashMap;
use std::hash::BuildHasherDefault;

#[derive(Parser, Debug)]
#[command(
    name = "eng-string-intern",
    about = "Benchmark string interning (arena interner vs HashMap<String,u32>) and report hashed-ID collisions (FNV/XXH) at chosen bit widths"
)]
struct Cli {
    /// Name list, one per line ('#' comments and blank lines ignored). Omit to generate --n names.
    #[arg(long)]
    input: Option<String>,
    /// Number of generated names (~20% duplicates) when --input is absent.
    #[arg(long, default_value_t = 200_000)]
    n: usize,
    /// Hash functions to analyze for collisions.
    #[arg(long, value_enum, value_delimiter = ',', default_values_t = [HashKind::Fnv32, HashKind::Fnv64, HashKind::Xxh32, HashKind::Xxh64])]
    hash: Vec<HashKind>,
    /// Hash widths (bits) to check; truncated to each function's native width.
    #[arg(long, value_delimiter = ',', default_values_t = [32u32, 64])]
    bits: Vec<u32>,
    /// Fail (exit 1) if any analyzed (hash, width) has a collision.
    #[arg(long)]
    fail_on_collision: bool,
    /// Max example collisions listed per (hash, width).
    #[arg(long, default_value_t = 3)]
    examples: usize,
    #[command(flatten)]
    bench: BenchOpts,
}

type FnvMap = HashMap<String, u32, BuildHasherDefault<Fnv64Hasher>>;

fn run() -> anyhow::Result<i32> {
    let cli = Cli::parse();
    let o = &cli.bench;
    let names: Vec<String> = match &cli.input {
        Some(p) => read_to_string(p)?
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(String::from)
            .collect(),
        None => gen_names(cli.n.max(1), o.seed),
    };
    anyhow::ensure!(!names.is_empty(), "no names to process");
    // Pack all names into one contiguous buffer so the benchmarks measure
    // hashing/probing, not cache misses on scattered heap Strings.
    let packed: String = names.concat();
    let mut views: Vec<&str> = Vec::with_capacity(names.len());
    let mut at = 0;
    for s in &names {
        views.push(&packed[at..at + s.len()]);
        at += s.len();
    }
    let total_bytes: usize = names.iter().map(|s| s.len()).sum();
    let mut rep = Report::new(
        "eng-string-intern",
        serde_json::json!({"input": cli.input, "names": names.len(), "bytes": total_bytes, "bench": o}),
    );
    let ops = names.len() as u64;

    let mut it = Interner::with_capacity(names.len(), total_bytes);
    let r = measure(o, ops, || {
        it.clear();
        views.iter().fold(0u64, |a, s| a + it.intern(s) as u64)
    });
    rep.bench("interner/intern (arena, xxh64)", ops, r);
    let r = measure(o, ops, || {
        views
            .iter()
            .fold(0u64, |a, s| a + it.get(s).unwrap_or(0) as u64)
    });
    rep.bench("interner/lookup hit", ops, r);

    let mut std_map: HashMap<String, u32> = HashMap::with_capacity(names.len());
    let r = measure(o, ops, || {
        std_map.clear();
        for &s in &views {
            let next = std_map.len() as u32;
            if !std_map.contains_key(s) {
                std_map.insert(s.to_owned(), next);
            }
        }
        std_map.len() as u64
    });
    rep.bench("std HashMap<String>/intern (sip)", ops, r);
    let mut fnv_map: FnvMap = HashMap::with_capacity_and_hasher(names.len(), Default::default());
    let r = measure(o, ops, || {
        fnv_map.clear();
        for &s in &views {
            let next = fnv_map.len() as u32;
            if !fnv_map.contains_key(s) {
                fnv_map.insert(s.to_owned(), next);
            }
        }
        fnv_map.len() as u64
    });
    rep.bench("std HashMap<String>/intern (fnv)", ops, r);
    for kind in [
        HashKind::Fnv32,
        HashKind::Fnv64,
        HashKind::Xxh32,
        HashKind::Xxh64,
    ] {
        let r = measure(o, ops, || {
            views.iter().fold(0u64, |a, s| a ^ kind.hash(s.as_bytes()))
        });
        rep.bench(&format!("hash/{kind:?} per name").to_lowercase(), ops, r);
    }

    let ids_ok = names
        .iter()
        .all(|s| it.get(s).is_some_and(|id| it.resolve(id) == s));
    rep.check(
        "interner-roundtrip",
        ids_ok,
        "resolve(intern(s)) == s for every name",
    );
    rep.check(
        "interner-unique-count",
        it.len() == std_map.len(),
        format!("{} unique (HashMap agrees: {})", it.len(), std_map.len()),
    );
    rep.info("unique_names", it.len());
    rep.info("arena_bytes", it.arena_bytes());
    rep.info("dedup_saved_bytes", total_bytes - it.arena_bytes());

    let mut uniq: Vec<&str> = names.iter().map(String::as_str).collect();
    uniq.sort_unstable();
    uniq.dedup();
    let mut reports = Vec::new();
    for &kind in &cli.hash {
        let mut seen = Vec::new();
        for &b in &cli.bits {
            let eff = b.clamp(1, kind.native_bits());
            if seen.contains(&eff) {
                continue;
            }
            seen.push(eff);
            let c = collisions(&uniq, kind, eff, cli.examples);
            if cli.fail_on_collision {
                rep.check(
                    &format!("no-collisions:{kind:?}/{eff}").to_lowercase(),
                    c.colliding_pairs == 0,
                    format!(
                        "{} colliding pairs (expected {:.3e})",
                        c.colliding_pairs, c.expected_pairs
                    ),
                );
            }
            reports.push(c);
        }
    }
    rep.info("collisions", &reports);
    Ok(rep.finish(o.max_ns_per_op, o.json))
}

fn main() {
    exit_with(run())
}
