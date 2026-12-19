//! eng-alloc-bench: arena / pool / generational slab vs Vec<Box<T>>.

use clap::Parser;
use gdt_engine::alloc::{churn_script, scatter_factor, Arena, Handle, Particle, Pool, Slab};
use gdt_engine::common::{exit_with, measure, BenchOpts, Report};

#[derive(Parser, Debug)]
#[command(
    name = "eng-alloc-bench",
    about = "Benchmark bump arena, free-list pool, generational slab and Vec<Box<T>>: alloc, churn, iteration, fragmentation and stale-handle safety"
)]
struct Cli {
    /// Live object count (capacity of the fixed allocators).
    #[arg(long, default_value_t = 100_000)]
    n: usize,
    /// Free+alloc pairs per churn run (default 2*n).
    #[arg(long)]
    ops: Option<usize>,
    #[command(flatten)]
    bench: BenchOpts,
}

// The Box baseline deliberately frees + mallocs per churn op: that cost is what it measures.
#[allow(clippy::replace_box)]
fn run() -> anyhow::Result<i32> {
    let cli = Cli::parse();
    anyhow::ensure!(cli.n > 0, "--n must be > 0");
    let o = &cli.bench;
    let n = cli.n;
    let ops = cli.ops.unwrap_or(2 * n).max(1);
    let script = churn_script(n, ops, o.seed);
    let size = std::mem::size_of::<Particle>();
    let mut rep = Report::new(
        "eng-alloc-bench",
        serde_json::json!({"n": n, "ops": ops, "object_bytes": size, "bench": o}),
    );

    // --- bulk alloc + release
    let mut arena = Arena::with_capacity(n);
    let r = measure(o, n as u64, || {
        arena.reset();
        for i in 0..n as u32 {
            arena.alloc(Particle::new(i));
        }
        arena.len() as u64
    });
    rep.bench("arena/bulk alloc+reset", n as u64, r);
    let mut boxes: Vec<Box<Particle>> = Vec::with_capacity(n);
    let r = measure(o, n as u64, || {
        boxes.clear();
        for i in 0..n as u32 {
            boxes.push(Box::new(Particle::new(i)));
        }
        boxes.len() as u64
    });
    rep.bench("box/bulk alloc+drop (baseline)", n as u64, r);

    // --- churn: free a random live object, allocate a replacement
    let mut pool: Pool<Particle> = Pool::new(n);
    let mut pool_h: Vec<u32> = (0..n as u32)
        .map(|i| pool.alloc(Particle::new(i)).expect("cap"))
        .collect();
    let mut next_id = n as u32;
    let r = measure(o, ops as u64, || {
        for &j in &script {
            pool.free(pool_h[j as usize]);
            pool_h[j as usize] = pool.alloc(Particle::new(next_id)).expect("slot freed");
            next_id = next_id.wrapping_add(1);
        }
        pool.len() as u64
    });
    rep.bench("pool/churn free+alloc", ops as u64, r);

    let mut slab: Slab<Particle> = Slab::new(n);
    let mut slab_h: Vec<Handle> = (0..n as u32)
        .map(|i| slab.insert(Particle::new(i)).expect("cap"))
        .collect();
    let stale = slab_h[script[0] as usize]; // replaced by the first churn op
    let mut next_id = n as u32;
    let r = measure(o, ops as u64, || {
        for &j in &script {
            slab.remove(slab_h[j as usize]);
            slab_h[j as usize] = slab.insert(Particle::new(next_id)).expect("slot freed");
            next_id = next_id.wrapping_add(1);
        }
        slab.len() as u64
    });
    rep.bench("slab/churn remove+insert", ops as u64, r);

    let mut bx: Vec<Box<Particle>> = (0..n as u32).map(|i| Box::new(Particle::new(i))).collect();
    let mut next_id = n as u32;
    let r = measure(o, ops as u64, || {
        for &j in &script {
            bx[j as usize] = Box::new(Particle::new(next_id)); // drop old + malloc new
            next_id = next_id.wrapping_add(1);
        }
        bx.len() as u64
    });
    rep.bench("box/churn drop+new (baseline)", ops as u64, r);

    // --- iteration over live objects after churn
    let r = measure(o, n as u64, || {
        pool.iter()
            .map(|p| p.life as f64 + p.pos[0] as f64)
            .sum::<f64>() as u64
    });
    rep.bench("pool/iterate live", n as u64, r);
    let r = measure(o, n as u64, || {
        slab.iter()
            .map(|p| p.life as f64 + p.pos[0] as f64)
            .sum::<f64>() as u64
    });
    rep.bench("slab/iterate live", n as u64, r);
    let r = measure(o, n as u64, || {
        bx.iter()
            .map(|p| p.life as f64 + p.pos[0] as f64)
            .sum::<f64>() as u64
    });
    rep.bench("box/iterate via handles", n as u64, r);
    let r = measure(o, n as u64, || {
        slab_h
            .iter()
            .map(|&h| slab.get(h).map_or(0.0, |p| p.life as f64 + p.pos[0] as f64))
            .sum::<f64>() as u64
    });
    rep.bench("slab/iterate via handles", n as u64, r);

    // --- correctness: all strategies hold the same multiset of ids
    let sum_ids = |it: &mut dyn Iterator<Item = u32>| it.fold(0u64, |a, x| a + x as u64);
    let pool_sum = sum_ids(&mut pool.iter().map(|p| p.id));
    let slab_sum = sum_ids(&mut slab.iter().map(|p| p.id));
    let box_sum = sum_ids(&mut bx.iter().map(|p| p.id));
    rep.check(
        "same-live-set",
        pool_sum == slab_sum && slab_sum == box_sum && pool.len() == n && slab.len() == n,
        format!("id sums pool={pool_sum} slab={slab_sum} box={box_sum}"),
    );
    let stale_ok = slab_h.iter().all(|&h| h != stale) && slab.get(stale).is_none();
    rep.check(
        "stale-handle-rejected",
        stale_ok,
        format!("original handle {:?} after churn resolves to none", stale),
    );
    let arena_ok = arena.len() == n && arena.get(n as u32 - 1).id == n as u32 - 1;
    rep.check(
        "arena-contents",
        arena_ok,
        format!("{} objects", arena.len()),
    );

    // --- fragmentation: address scatter of objects in handle order
    let box_addrs: Vec<usize> = bx
        .iter()
        .map(|b| &**b as *const Particle as usize)
        .collect();
    let slab_addrs: Vec<usize> = slab_h
        .iter()
        .filter_map(|&h| slab.get(h).map(|p| p as *const Particle as usize))
        .collect();
    let pool_addrs: Vec<usize> = pool_h
        .iter()
        .filter_map(|&h| pool.get(h).map(|p| p as *const Particle as usize))
        .collect();
    rep.info("scatter_box", round2(scatter_factor(&box_addrs, size)));
    rep.info("scatter_slab", round2(scatter_factor(&slab_addrs, size)));
    rep.info("scatter_pool", round2(scatter_factor(&pool_addrs, size)));
    rep.info(
        "box_heap_span_mb",
        round2(
            (box_addrs.iter().max().unwrap_or(&0) - box_addrs.iter().min().unwrap_or(&0)) as f64
                / 1048576.0,
        ),
    );
    rep.info("slab_span_mb", round2((n * size) as f64 / 1048576.0));
    Ok(rep.finish(o.max_ns_per_op, o.json))
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn main() {
    exit_with(run())
}
