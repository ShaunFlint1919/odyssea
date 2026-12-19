//! eng-spatial: uniform grid vs loose quadtree vs SAH BVH (vs brute force).

use clap::Parser;
use gdt_engine::common::{exit_with, measure, mix, BenchOpts, Report};
use gdt_engine::spatial::{
    auto_params, gen_scene, Brute, Bvh, Grid, LooseQuadtree, Scene, Scratch, SpatialIndex,
};

#[derive(Parser, Debug)]
#[command(
    name = "eng-spatial",
    about = "Benchmark 2D spatial indices (uniform grid, loose quadtree, binned-SAH BVH) for AABB queries and raycasts; verifies identical results vs brute force"
)]
struct Cli {
    /// Number of objects (AABBs).
    #[arg(long, default_value_t = 50_000)]
    n: usize,
    /// Number of AABB overlap queries.
    #[arg(long, default_value_t = 5_000)]
    queries: usize,
    /// Number of nearest-hit raycasts.
    #[arg(long, default_value_t = 5_000)]
    rays: usize,
    /// Grid cell size (default: auto from object size / density).
    #[arg(long)]
    cell: Option<f32>,
    /// Skip the O(n) brute-force timing (still used for verification on a subset).
    #[arg(long)]
    skip_brute: bool,
    #[command(flatten)]
    bench: BenchOpts,
}

/// Runs all queries + rays, returning an order-independent digest.
fn digest<I: SpatialIndex + ?Sized>(
    ix: &I,
    sc: &Scene,
    s: &mut Scratch,
    out: &mut Vec<u32>,
) -> (u64, u64) {
    let mut qd = 0u64;
    for q in &sc.queries {
        out.clear();
        ix.query(q, s, out);
        let sum = out
            .iter()
            .fold(0u64, |a, &i| a.wrapping_add(mix(0, i as u64)));
        qd = qd.wrapping_add(sum ^ ((out.len() as u64) << 40));
    }
    let mut rd = 0u64;
    for r in &sc.rays {
        let h = ix.raycast(r, s);
        rd = mix(rd, h.id as u64 ^ ((h.t.to_bits() as u64) << 32));
    }
    (qd, rd)
}

fn run() -> anyhow::Result<i32> {
    let cli = Cli::parse();
    anyhow::ensure!(cli.n > 0, "--n must be > 0");
    let o = &cli.bench;
    let sc = gen_scene(cli.n, cli.queries.max(1), cli.rays.max(1), o.seed);
    let (auto_cell, depth) = auto_params(&sc.boxes, sc.world);
    let cell = cli.cell.unwrap_or(auto_cell);
    anyhow::ensure!(cell > 0.0, "--cell must be > 0");
    let mut rep = Report::new(
        "eng-spatial",
        serde_json::json!({"n": cli.n, "queries": sc.queries.len(), "rays": sc.rays.len(),
            "grid_cell": cell, "quadtree_depth": depth, "bench": o}),
    );
    let n = cli.n as u64;
    let r = measure(o, n, || {
        Grid::build(&sc.boxes, sc.world, cell).items_len() as u64
    });
    rep.bench("grid/build", n, r);
    let r = measure(o, n, || {
        LooseQuadtree::build(&sc.boxes, sc.world, depth).len() as u64
    });
    rep.bench("quadtree/build", n, r);
    let r = measure(o, n, || Bvh::build(&sc.boxes).node_count() as u64);
    rep.bench("bvh/build (binned SAH)", n, r);

    let grid = Grid::build(&sc.boxes, sc.world, cell);
    let qt = LooseQuadtree::build(&sc.boxes, sc.world, depth);
    let bvh = Bvh::build(&sc.boxes);
    rep.info("bvh_nodes", bvh.node_count());
    rep.info(
        "grid_refs_per_object",
        (grid.items_len() as f64 / n as f64 * 100.0).round() / 100.0,
    );
    let brute = Brute(&sc.boxes);
    let mut s = Scratch::default();
    let mut out = Vec::with_capacity(cli.n);
    let nq = sc.queries.len() as u64;
    let nr = sc.rays.len() as u64;

    let idx: [(&str, &dyn SpatialIndex); 4] = [
        ("grid", &grid),
        ("quadtree", &qt),
        ("bvh", &bvh),
        ("brute", &brute),
    ];
    let mut digests = Vec::new();
    for (name, ix) in idx {
        if name == "brute" && cli.skip_brute {
            continue;
        }
        let mut total = 0usize;
        let r = measure(o, nq, || {
            total = 0;
            for q in &sc.queries {
                out.clear();
                ix.query(q, &mut s, &mut out);
                total += out.len();
            }
            total as u64
        });
        rep.bench(&format!("{name}/aabb query"), nq, r);
        let r = measure(o, nr, || {
            sc.rays
                .iter()
                .fold(0u64, |a, ray| a ^ ix.raycast(ray, &mut s).id as u64)
        });
        rep.bench(&format!("{name}/raycast nearest"), nr, r);
        digests.push((name, digest(ix, &sc, &mut s, &mut out), total));
    }
    // Reference digest from brute force (always computed, even with --skip-brute).
    let reference = digest(&brute, &sc, &mut s, &mut out);
    for (name, d, total) in &digests {
        if *name == "brute" {
            continue;
        }
        rep.check(
            &format!("queries-match-brute:{name}"),
            d.0 == reference.0,
            format!("digest {:016x} vs {:016x} ({total} hits)", d.0, reference.0),
        );
        rep.check(
            &format!("raycasts-match-brute:{name}"),
            d.1 == reference.1,
            format!("digest {:016x} vs {:016x}", d.1, reference.1),
        );
    }
    let hits = sc
        .rays
        .iter()
        .filter(|r| brute.raycast(r, &mut s).id != u32::MAX)
        .count();
    rep.info(
        "ray_hit_rate",
        (hits as f64 / nr as f64 * 1000.0).round() / 1000.0,
    );
    Ok(rep.finish(o.max_ns_per_op, o.json))
}

fn main() {
    exit_with(run())
}
