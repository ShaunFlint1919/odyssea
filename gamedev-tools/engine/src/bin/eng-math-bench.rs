//! eng-math-bench: vec3/mat4 kernels in AoS vs SoA, f32 vs Q16.16, sqrt vs fast rsqrt.

use clap::Parser;
use gdt_engine::common::{exit_with, measure, BenchOpts, Report};
use gdt_engine::mathk::{
    fast_rsqrt, fast_rsqrt2, gen_points, mat_to_fx, normalize_soa, rsqrt_max_rel_err, test_matrix,
    to_fx, transform_aos, transform_fx, transform_ref, transform_soa, Rsqrt, Soa,
};

#[derive(Parser, Debug)]
#[command(
    name = "eng-math-bench",
    about = "Benchmark math kernels (mat4 point transforms AoS vs SoA, f32 vs Q16.16 fixed point, sqrt vs fast inverse sqrt) with error bounds"
)]
struct Cli {
    /// Number of points / vectors.
    #[arg(long, default_value_t = 1_000_000)]
    n: usize,
    /// Max allowed absolute error of the Q16.16 transform vs f64 (exit 1 if exceeded).
    #[arg(long, default_value_t = 0.01)]
    fx_tolerance: f64,
    #[command(flatten)]
    bench: BenchOpts,
}

fn run() -> anyhow::Result<i32> {
    let cli = Cli::parse();
    anyhow::ensure!(cli.n > 0, "--n must be > 0");
    let o = &cli.bench;
    let n = cli.n;
    let m = test_matrix(o.seed);
    let pts = gen_points(n, o.seed);
    let mut rep = Report::new("eng-math-bench", serde_json::json!({"n": n, "bench": o}));
    let ops = n as u64;

    let mut aos_out = vec![[0.0f32; 3]; n];
    let r = measure(o, ops, || {
        transform_aos(&m, &pts, &mut aos_out);
        aos_out[n / 2][0].to_bits() as u64
    });
    rep.bench("transform/aos f32", ops, r);

    let soa_in = Soa::from_aos(&pts);
    let mut soa_out = Soa::zeroed(n);
    let r = measure(o, ops, || {
        transform_soa(&m, &soa_in, &mut soa_out);
        soa_out.x[n / 2].to_bits() as u64
    });
    rep.bench("transform/soa f32", ops, r);

    let mfx = mat_to_fx(&m);
    let fx: [Vec<i32>; 3] = [0, 1, 2].map(|k| pts.iter().map(|p| to_fx(p[k])).collect());
    let mut fo = [vec![0i32; n], vec![0i32; n], vec![0i32; n]];
    let r = measure(o, ops, || {
        let [a, b, c] = &mut fo;
        transform_fx(&mfx, &fx[0], &fx[1], &fx[2], [a, b, c]);
        fo[0][n / 2] as u64
    });
    rep.bench("transform/soa q16.16 fixed", ops, r);

    for (name, how) in [
        ("normalize/1.0/sqrt", Rsqrt::Sqrt),
        ("normalize/fast rsqrt 1 newton", Rsqrt::Fast1),
        ("normalize/fast rsqrt 2 newton", Rsqrt::Fast2),
    ] {
        let mut v = soa_in.clone();
        let r = measure(o, ops, || {
            normalize_soa(&mut v, how);
            v.x[n / 2].to_bits() as u64
        });
        rep.bench(name, ops, r);
    }

    // --- accuracy
    let identical = (0..n).all(|i| {
        aos_out[i][0].to_bits() == soa_out.x[i].to_bits()
            && aos_out[i][1].to_bits() == soa_out.y[i].to_bits()
            && aos_out[i][2].to_bits() == soa_out.z[i].to_bits()
    });
    rep.check(
        "aos-soa-bit-identical",
        identical,
        "same op order => same bits",
    );
    let (mut f32_err, mut fx_err) = (0.0f64, 0.0f64);
    for i in 0..n {
        let r = transform_ref(&m, pts[i]);
        for k in 0..3 {
            f32_err = f32_err.max((aos_out[i][k] as f64 - r[k]).abs());
            fx_err = fx_err.max((fo[k][i] as f64 / 65536.0 - r[k]).abs());
        }
    }
    rep.info("f32_transform_max_abs_err", f32_err);
    rep.info("fx_transform_max_abs_err", fx_err);
    rep.check(
        "fixed-point-error-bound",
        fx_err <= cli.fx_tolerance,
        format!("max abs err {fx_err:.6} vs tolerance {}", cli.fx_tolerance),
    );
    let l2: Vec<f32> = pts
        .iter()
        .take(200_000)
        .map(|p| p[0] * p[0] + p[1] * p[1] + p[2] * p[2])
        .filter(|&x| x > 0.0)
        .collect();
    let e1 = rsqrt_max_rel_err(&l2, fast_rsqrt);
    let e2 = rsqrt_max_rel_err(&l2, fast_rsqrt2);
    rep.info("fast_rsqrt1_max_rel_err", e1);
    rep.info("fast_rsqrt2_max_rel_err", e2);
    rep.check("fast-rsqrt1-error<1.8e-3", e1 < 1.8e-3, format!("{e1:.3e}"));
    rep.check("fast-rsqrt2-error<1e-5", e2 < 1e-5, format!("{e2:.3e}"));
    if let (Some(a), Some(s)) = (
        rep.median_of("transform/aos f32"),
        rep.median_of("transform/soa f32"),
    ) {
        rep.info("speedup_soa_vs_aos", (a / s * 100.0).round() / 100.0);
    }
    Ok(rep.finish(o.max_ns_per_op, o.json))
}

fn main() {
    exit_with(run())
}
