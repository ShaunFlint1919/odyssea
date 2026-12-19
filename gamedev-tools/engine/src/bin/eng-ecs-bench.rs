//! eng-ecs-bench: archetype-SoA vs sparse-set vs AoS ECS storage benchmark.

use clap::Parser;
use gdt_engine::common::{exit_with, measure, BenchOpts, Report};
use gdt_engine::ecs::{
    checksum, churn, churn_targets, gen_world, AosWorld, ArchWorld, EcsStorage, SparseWorld,
};

#[derive(Parser, Debug)]
#[command(
    name = "eng-ecs-bench",
    about = "Benchmark ECS storage layouts (archetype SoA, sparse set, AoS) on integrate/query/churn workloads and verify identical results"
)]
struct Cli {
    /// Number of entities.
    #[arg(long, default_value_t = 100_000)]
    n: usize,
    /// Entities whose Vel component is removed + re-added per churn run (default n/10).
    #[arg(long)]
    churn: Option<usize>,
    #[command(flatten)]
    bench: BenchOpts,
}

struct Outcome {
    name: &'static str,
    checksum: u64,
    health: f64,
}

fn bench_one<S: EcsStorage>(
    mut s: S,
    world: &[gdt_engine::ecs::Spawn],
    targets: &[u32],
    o: &BenchOpts,
    rep: &mut Report,
) -> Outcome {
    let n = world.len();
    s.spawn_all(world);
    let name = s.name();
    let r = measure(o, n as u64, || {
        s.integrate(1.0 / 60.0);
        0
    });
    rep.bench(&format!("{name}/integrate pos+=vel"), n as u64, r);
    let mut health = 0.0;
    let r = measure(o, n as u64, || {
        health = s.health_query();
        health as u64
    });
    rep.bench(&format!("{name}/query health !frozen"), n as u64, r);
    let ops = (targets.len() * 2) as u64;
    let r = measure(o, ops, || {
        churn(&mut s, targets);
        0
    });
    rep.bench(&format!("{name}/churn add+remove vel"), ops, r);
    s.integrate(1.0 / 60.0);
    Outcome {
        name,
        checksum: checksum(&s, n),
        health,
    }
}

fn run() -> anyhow::Result<i32> {
    let cli = Cli::parse();
    anyhow::ensure!(cli.n > 0, "--n must be > 0");
    let o = &cli.bench;
    let world = gen_world(cli.n, o.seed);
    let targets = churn_targets(&world, cli.churn.unwrap_or(cli.n / 10).max(1), o.seed);
    let mut rep = Report::new(
        "eng-ecs-bench",
        serde_json::json!({"n": cli.n, "churn": targets.len(), "bench": o}),
    );
    let outs = [
        bench_one(ArchWorld::default(), &world, &targets, o, &mut rep),
        bench_one(SparseWorld::new(0), &world, &targets, o, &mut rep),
        bench_one(AosWorld::default(), &world, &targets, o, &mut rep),
    ];
    let mut arch = ArchWorld::default();
    arch.spawn_all(&world);
    rep.info("archetypes_in_use", arch.archetype_count());
    for out in &outs[1..] {
        rep.check(
            &format!("identical-positions:{}", out.name),
            out.checksum == outs[0].checksum,
            format!("{:016x} vs {:016x}", out.checksum, outs[0].checksum),
        );
        rep.check(
            &format!("identical-query:{}", out.name),
            out.health == outs[0].health,
            format!("{} vs {}", out.health, outs[0].health),
        );
    }
    for case in ["integrate pos+=vel", "query health !frozen"] {
        if let (Some(a), Some(b)) = (
            rep.median_of(&format!("archetype-soa/{case}")),
            rep.median_of(&format!("aos/{case}")),
        ) {
            rep.info(
                &format!("speedup_soa_vs_aos[{case}]"),
                (b / a * 100.0).round() / 100.0,
            );
        }
    }
    Ok(rep.finish(o.max_ns_per_op, o.json))
}

fn main() {
    exit_with(run())
}
