//! eng-event-bus: double-buffered queue vs SPSC ring vs std mpsc channels.

use clap::Parser;
use gdt_engine::common::{exit_with, measure, BenchOpts, Report};
use gdt_engine::eventbus::{
    run_double_buffer, run_mpsc, run_ring, DoubleBuffer, RunStats, SpscRing,
};

#[derive(Parser, Debug)]
#[command(
    name = "eng-event-bus",
    about = "Benchmark event queues (frame double-buffer, lock-free SPSC ring, std mpsc bounded/unbounded) with ordering and loss checks"
)]
struct Cli {
    /// Events per run.
    #[arg(long, default_value_t = 2_000_000)]
    n: u64,
    /// Capacity of the bounded queues (ring / sync_channel).
    #[arg(long, default_value_t = 4096)]
    capacity: usize,
    /// Frames the double-buffer workload is spread across.
    #[arg(long, default_value_t = 1000)]
    frames: u64,
    #[command(flatten)]
    bench: BenchOpts,
}

fn run() -> anyhow::Result<i32> {
    let cli = Cli::parse();
    anyhow::ensure!(
        cli.n > 0 && cli.capacity > 0,
        "--n and --capacity must be > 0"
    );
    let o = &cli.bench;
    let n = cli.n;
    let mut rep = Report::new(
        "eng-event-bus",
        serde_json::json!({"n": n, "capacity": cli.capacity, "frames": cli.frames, "bench": o}),
    );
    let mut results: Vec<(&str, RunStats, bool)> = Vec::new();

    let mut db = DoubleBuffer::with_capacity(n.div_ceil(cli.frames.max(1)) as usize + 1);
    let mut st = RunStats::default();
    let r = measure(o, n, || {
        st = run_double_buffer(&mut db, n, cli.frames);
        st.received
    });
    rep.bench("double-buffer/1 thread, frame swap", n, r);
    results.push(("double-buffer", st, false));

    let mut ring = SpscRing::new(cli.capacity);
    let r = measure(o, n, || {
        st = run_ring(&mut ring, n, false);
        st.received
    });
    rep.bench("spsc-ring/2 threads, backpressure", n, r);
    results.push(("spsc-ring", st, false));

    let r = measure(o, n, || {
        st = run_ring(&mut ring, n, true);
        st.received
    });
    rep.bench("spsc-ring/2 threads, drop-on-full", n, r);
    results.push(("spsc-ring-drop", st, true));

    let r = measure(o, n, || {
        st = run_mpsc(n, Some(cli.capacity));
        st.received
    });
    rep.bench("mpsc sync_channel/bounded", n, r);
    results.push(("mpsc-bounded", st, false));

    let r = measure(o, n, || {
        st = run_mpsc(n, None);
        st.received
    });
    rep.bench("mpsc channel/unbounded", n, r);
    results.push(("mpsc-unbounded", st, false));

    for (name, st, lossy) in &results {
        rep.check(
            &format!("ordered:{name}"),
            st.order_errors == 0,
            format!("{} out-of-order events", st.order_errors),
        );
        let ok = if *lossy {
            st.received + st.dropped == n
        } else {
            st.received == n && st.dropped == 0
        };
        rep.check(
            &format!("{}:{name}", if *lossy { "accounted" } else { "lossless" }),
            ok,
            format!("received {} dropped {} of {n}", st.received, st.dropped),
        );
    }
    if let Some((_, st, _)) = results.iter().find(|r| r.0 == "spsc-ring-drop") {
        rep.info(
            "drop_mode_loss_pct",
            (st.dropped as f64 / n as f64 * 1e4).round() / 100.0,
        );
    }
    rep.info("ring_capacity", ring.capacity());
    Ok(rep.finish(o.max_ns_per_op, o.json))
}

fn main() {
    exit_with(run())
}
