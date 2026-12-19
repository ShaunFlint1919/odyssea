//! ops-abtest: A/B significance, power, sample-ratio mismatch and peeking checks.

use clap::{Parser, Subcommand};
use gdt_liveops::abtest::{
    mean_ci, parse_two_arms, peeking, power, sample_size, srm, two_proportion, welch,
};
use gdt_liveops::cli::{finish, print_json, Outcome};
use gdt_liveops::common::read_file;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "ops-abtest",
    version,
    about = "A/B test statistics: z-test, Welch t-test, power, SRM and peeking"
)]
struct Cli {
    #[arg(long, default_value_t = 0.05, global = true)]
    alpha: f64,
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Two-proportion z-test on conversion counts.
    Prop {
        #[arg(long)]
        a_conv: u64,
        #[arg(long)]
        a_n: u64,
        #[arg(long)]
        b_conv: u64,
        #[arg(long)]
        b_n: u64,
        /// Exit 1 unless the difference is significant.
        #[arg(long)]
        require_significant: bool,
    },
    /// Welch's t-test (revenue-like metrics) from a `variant,value` CSV.
    Welch {
        data: PathBuf,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long)]
        require_significant: bool,
    },
    /// Sample size per arm for a conversion test; with --n, check achieved power.
    Power {
        #[arg(long)]
        baseline: f64,
        /// Minimum detectable effect (absolute rate difference).
        #[arg(long)]
        mde: f64,
        #[arg(long, default_value_t = 0.8)]
        power: f64,
        /// Planned users per arm: exit 1 if underpowered.
        #[arg(long)]
        n: Option<u64>,
    },
    /// Sample-ratio-mismatch chi-square test; exit 1 on mismatch.
    Srm {
        #[arg(long, value_delimiter = ',', required = true)]
        counts: Vec<u64>,
        /// Intended split, e.g. 50,50 (default: equal).
        #[arg(long, value_delimiter = ',')]
        ratios: Vec<f64>,
        #[arg(long, default_value_t = 0.001)]
        threshold: f64,
    },
    /// Peeking check: p-values observed at each interim look; exit 1 if a "win" only holds under naive peeking.
    Peek {
        #[arg(long)]
        looks: usize,
        #[arg(long, value_delimiter = ',')]
        p_values: Vec<f64>,
        #[arg(long, default_value_t = 20_000)]
        sims: usize,
        #[arg(long, default_value_t = 1)]
        seed: u64,
    },
}

fn verdict(ok: bool) -> &'static str {
    if ok {
        "PASS"
    } else {
        "FAIL"
    }
}

fn run(cli: Cli) -> anyhow::Result<Outcome> {
    let alpha = cli.alpha;
    match cli.cmd {
        Cmd::Prop {
            a_conv,
            a_n,
            b_conv,
            b_n,
            require_significant,
        } => {
            let r = two_proportion(a_conv, a_n, b_conv, b_n, alpha)?;
            let ok = !require_significant || r.significant;
            if cli.json {
                print_json(&r)?;
            } else {
                println!(
                    "A {:.3}%  B {:.3}%  diff {:+.3}pp  lift {:+.2}%",
                    r.rate_a * 100.0,
                    r.rate_b * 100.0,
                    r.diff * 100.0,
                    r.relative_lift * 100.0
                );
                println!(
                    "z = {:.3}  p = {:.5}  {:.0}% CI of diff [{:+.3}pp, {:+.3}pp]  significant: {}",
                    r.z,
                    r.p_value,
                    (1.0 - alpha) * 100.0,
                    r.ci.0 * 100.0,
                    r.ci.1 * 100.0,
                    r.significant
                );
                println!("{}", verdict(ok));
            }
            Ok(Outcome::from_ok(ok))
        }
        Cmd::Welch {
            data,
            seed,
            require_significant,
        } => {
            let (na, a, nb, b) = parse_two_arms(&read_file(&data)?)?;
            let r = welch(&a, &b, alpha, seed)?;
            let ok = !require_significant || r.significant;
            if cli.json {
                print_json(&serde_json::json!({"a": na, "b": nb, "result": r}))?;
            } else {
                let (ca, cb) = (mean_ci(&a, seed), mean_ci(&b, seed + 1));
                println!(
                    "{na}: n={} mean={:.4} [{:.4}, {:.4}]",
                    r.n_a, r.mean_a, ca.0, ca.1
                );
                println!(
                    "{nb}: n={} mean={:.4} [{:.4}, {:.4}]",
                    r.n_b, r.mean_b, cb.0, cb.1
                );
                println!(
                    "diff {:+.4}  t = {:.3}  df = {:.1}  p = {:.5}",
                    r.diff, r.t, r.df, r.p_value
                );
                println!(
                    "Welch CI [{:+.4}, {:+.4}]  bootstrap CI [{:+.4}, {:+.4}]  significant: {}",
                    r.ci.0, r.ci.1, r.bootstrap_ci.0, r.bootstrap_ci.1, r.significant
                );
                println!("{}", verdict(ok));
            }
            Ok(Outcome::from_ok(ok))
        }
        Cmd::Power {
            baseline,
            mde,
            power: target,
            n,
        } => {
            let need = sample_size(baseline, mde, alpha, target)?;
            let achieved = n.map(|n| power(baseline, mde, alpha, n));
            let ok = achieved.is_none_or(|p| p >= target);
            if cli.json {
                print_json(
                    &serde_json::json!({"required_per_arm": need, "planned_per_arm": n, "achieved_power": achieved, "target_power": target}),
                )?;
            } else {
                println!("baseline {:.2}%  mde {:+.2}pp  alpha {alpha}  power {target}: need {need} users per arm ({} total)", baseline * 100.0, mde * 100.0, need * 2);
                if let (Some(n), Some(p)) = (n, achieved) {
                    println!("planned {n} per arm -> power {:.3}", p);
                }
                println!("{}", verdict(ok));
            }
            Ok(Outcome::from_ok(ok))
        }
        Cmd::Srm {
            counts,
            ratios,
            threshold,
        } => {
            let ratios = if ratios.is_empty() {
                vec![1.0; counts.len()]
            } else {
                ratios
            };
            let r = srm(&counts, &ratios, threshold)?;
            if cli.json {
                print_json(&r)?;
            } else {
                for (i, (o, e)) in r.observed.iter().zip(&r.expected).enumerate() {
                    println!("arm {i}: observed {o:.0} expected {e:.1}");
                }
                println!(
                    "chi2 = {:.3}  p = {:.6}  (threshold {threshold})  sample ratio mismatch: {}",
                    r.chi2, r.p_value, r.mismatch
                );
                println!("{}", verdict(!r.mismatch));
            }
            Ok(Outcome::from_ok(!r.mismatch))
        }
        Cmd::Peek {
            looks,
            p_values,
            sims,
            seed,
        } => {
            let r = peeking(looks, alpha, &p_values, sims, seed)?;
            let ok = r.naive_only_hits.is_empty();
            if cli.json {
                print_json(&r)?;
            } else {
                println!("{looks} looks at alpha {alpha}: naive false-positive rate {:.1}% (simulated, {sims} paths)", r.naive_false_positive_rate * 100.0);
                println!(
                    "Pocock-calibrated |z| > {:.3}  => per-look p < {:.5}",
                    r.pocock_z, r.per_look_alpha
                );
                for l in &r.adjusted_hits {
                    println!("look {l}: significant after correction");
                }
                for l in &r.naive_only_hits {
                    println!(
                        "WARNING look {l}: p < {alpha} only without correction (peeking artefact)"
                    );
                }
                println!("{}", verdict(ok));
            }
            Ok(Outcome::from_ok(ok))
        }
    }
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
