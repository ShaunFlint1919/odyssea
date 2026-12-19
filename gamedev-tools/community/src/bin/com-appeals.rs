//! com-appeals: appeal queue prioritization, SLA tracking and a
//! value-neutral fairness audit.
//!
//! Priority uses only sanction severity and age relative to the SLA; player
//! spend is *never* an input. The fairness audit then checks the outcome:
//! SLA-normalized turnaround for paying vs non-paying players, with a seeded
//! permutation test so small samples do not raise false alarms.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_community::io::{emit, exit_with, read_jsonl, to_json_pretty, to_jsonl, write_text};
use gdt_community::rng::Rng;
use gdt_community::stats::{mean, median};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "com-appeals",
    version,
    about = "Appeal queue prioritization, SLA/overdue report and payer-neutral fairness audit"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(clap::Args, Clone)]
struct Sla {
    /// SLA hours for bans.
    #[arg(long, default_value_t = 24.0)]
    sla_ban: f64,
    /// SLA hours for suspensions.
    #[arg(long, default_value_t = 48.0)]
    sla_suspend: f64,
    /// SLA hours for mutes.
    #[arg(long, default_value_t = 120.0)]
    sla_mute: f64,
}

#[derive(Subcommand)]
enum Cmd {
    /// Prioritize the open queue, report overdue items and audit fairness.
    Report {
        #[arg(long)]
        input: PathBuf,
        /// Current time in hours (default: latest timestamp in the data).
        #[arg(long)]
        now: Option<f64>,
        #[command(flatten)]
        sla: Sla,
        /// Fail if more open appeals than this are past SLA.
        #[arg(long, default_value_t = 0)]
        max_overdue: usize,
        /// Max allowed relative speed advantage of payers (0.2 = 20 % faster).
        #[arg(long, default_value_t = 0.25)]
        max_gap: f64,
        /// Significance level of the permutation test.
        #[arg(long, default_value_t = 0.01)]
        alpha: f64,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 10)]
        top: usize,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Generate seeded synthetic appeals (`--bias` makes payers faster).
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 400)]
        n: usize,
        /// 0 = fair; 0.5 = payers resolved twice as fast.
        #[arg(long, default_value_t = 0.0)]
        bias: f64,
        #[command(flatten)]
        sla: Sla,
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Sanction {
    Mute,
    Suspend,
    Ban,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Appeal {
    id: u64,
    player: String,
    sanction: Sanction,
    /// Hours since epoch of the dataset.
    submitted_h: f64,
    /// `none`, `low` or `high` spend tier (audit only, never prioritization).
    spender_tier: String,
    #[serde(default)]
    resolved_h: Option<f64>,
    #[serde(default)]
    overturned: Option<bool>,
}

impl Sla {
    fn hours(&self, s: Sanction) -> f64 {
        match s {
            Sanction::Ban => self.sla_ban,
            Sanction::Suspend => self.sla_suspend,
            Sanction::Mute => self.sla_mute,
        }
    }
}

/// Priority: severity weight plus age as a fraction of the SLA (overdue items
/// get an extra boost). Deliberately takes no player attribute.
fn priority(sanction: Sanction, age_h: f64, sla_h: f64) -> f64 {
    let sev = match sanction {
        Sanction::Ban => 3.0,
        Sanction::Suspend => 2.0,
        Sanction::Mute => 1.0,
    };
    let frac = age_h / sla_h;
    sev + 2.0 * frac + if frac > 1.0 { 3.0 } else { 0.0 }
}

#[derive(Debug, Serialize)]
struct QueueItem {
    id: u64,
    player: String,
    sanction: Sanction,
    age_h: f64,
    sla_h: f64,
    overdue: bool,
    priority: f64,
}

#[derive(Debug, Serialize)]
struct Fairness {
    tier_median_norm_turnaround: BTreeMap<String, f64>,
    tier_counts: BTreeMap<String, usize>,
    tier_overturn_rate: BTreeMap<String, f64>,
    payer_mean: f64,
    nonpayer_mean: f64,
    relative_advantage: f64,
    p_value: f64,
    violation: bool,
}

/// One-sided permutation test: probability that payers look at least this
/// much faster under random relabeling.
fn permutation_p(payers: &[f64], others: &[f64], iters: usize, seed: u64) -> f64 {
    if payers.is_empty() || others.is_empty() {
        return 1.0;
    }
    let observed = mean(others) - mean(payers);
    let mut all: Vec<f64> = payers.iter().chain(others).copied().collect();
    let k = payers.len();
    let mut rng = Rng::new(seed);
    let mut extreme = 0usize;
    for _ in 0..iters {
        // partial Fisher–Yates: first k become the "payer" group
        for i in 0..k {
            let j = i + rng.below(all.len() - i);
            all.swap(i, j);
        }
        let d = mean(&all[k..]) - mean(&all[..k]);
        if d >= observed - 1e-12 {
            extreme += 1;
        }
    }
    (extreme + 1) as f64 / (iters + 1) as f64
}

fn fairness(apps: &[Appeal], sla: &Sla, max_gap: f64, alpha: f64, seed: u64) -> Fairness {
    let mut by_tier: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut ov: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for a in apps {
        if let Some(r) = a.resolved_h {
            let norm = (r - a.submitted_h) / sla.hours(a.sanction);
            by_tier
                .entry(a.spender_tier.clone())
                .or_default()
                .push(norm);
            let e = ov.entry(a.spender_tier.clone()).or_default();
            e.1 += 1;
            if a.overturned == Some(true) {
                e.0 += 1;
            }
        }
    }
    let payers: Vec<f64> = by_tier
        .iter()
        .filter(|(t, _)| t.as_str() != "none")
        .flat_map(|(_, v)| v.iter().copied())
        .collect();
    let others: Vec<f64> = by_tier.get("none").cloned().unwrap_or_default();
    let (pm, om) = (mean(&payers), mean(&others));
    let adv = if om > 0.0 { (om - pm) / om } else { 0.0 };
    let p = permutation_p(&payers, &others, 2000, seed);
    Fairness {
        tier_median_norm_turnaround: by_tier
            .iter()
            .map(|(k, v)| (k.clone(), median(v)))
            .collect(),
        tier_counts: by_tier.iter().map(|(k, v)| (k.clone(), v.len())).collect(),
        tier_overturn_rate: ov
            .into_iter()
            .map(|(k, (o, n))| (k, if n == 0 { 0.0 } else { o as f64 / n as f64 }))
            .collect(),
        payer_mean: pm,
        nonpayer_mean: om,
        relative_advantage: adv,
        p_value: p,
        violation: adv > max_gap && p < alpha && payers.len() >= 10 && others.len() >= 10,
    }
}

fn gen(seed: u64, n: usize, bias: f64, sla: &Sla) -> Vec<Appeal> {
    let mut r = Rng::new(seed);
    let horizon = 24.0 * 30.0;
    let mut v: Vec<Appeal> = (0..n)
        .map(|i| {
            let sanction = *r.pick(&[
                Sanction::Mute,
                Sanction::Mute,
                Sanction::Suspend,
                Sanction::Ban,
            ]);
            let tier = *r.pick(&["none", "none", "none", "low", "high"]);
            let submitted = r.range_f64(0.0, horizon);
            let mut turnaround = r.exp(sla.hours(sanction) * 0.5);
            if tier != "none" {
                turnaround *= 1.0 - bias.clamp(0.0, 0.95);
            }
            let resolved = submitted + turnaround;
            let done = resolved < horizon;
            Appeal {
                id: i as u64 + 1,
                player: format!("p{:04}", r.below(n * 2)),
                sanction,
                submitted_h: (submitted * 10.0).round() / 10.0,
                spender_tier: tier.into(),
                resolved_h: done.then_some((resolved * 10.0).round() / 10.0),
                overturned: done.then(|| r.chance(0.2)),
            }
        })
        .collect();
    v.sort_by(|a, b| a.submitted_h.total_cmp(&b.submitted_h));
    v
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Gen {
            seed,
            n,
            bias,
            sla,
            out,
        } => {
            let v = gen(seed, n, bias, &sla);
            match out {
                Some(p) => {
                    write_text(&p, &to_jsonl(&v))?;
                    eprintln!("wrote {} appeals to {}", v.len(), p.display());
                }
                None => print!("{}", to_jsonl(&v)),
            }
            Ok(true)
        }
        Cmd::Report {
            input,
            now,
            sla,
            max_overdue,
            max_gap,
            alpha,
            seed,
            top,
            json,
            out,
        } => {
            let apps: Vec<Appeal> = read_jsonl(&input)?;
            let now = now.unwrap_or_else(|| {
                apps.iter()
                    .flat_map(|a| [Some(a.submitted_h), a.resolved_h])
                    .flatten()
                    .fold(0.0, f64::max)
            });
            let mut queue: Vec<QueueItem> = apps
                .iter()
                .filter(|a| a.resolved_h.is_none_or(|r| r > now) && a.submitted_h <= now)
                .map(|a| {
                    let age = now - a.submitted_h;
                    let s = sla.hours(a.sanction);
                    QueueItem {
                        id: a.id,
                        player: a.player.clone(),
                        sanction: a.sanction,
                        age_h: (age * 10.0).round() / 10.0,
                        sla_h: s,
                        overdue: age > s,
                        priority: (priority(a.sanction, age, s) * 1000.0).round() / 1000.0,
                    }
                })
                .collect();
            queue.sort_by(|a, b| b.priority.total_cmp(&a.priority).then(a.id.cmp(&b.id)));
            let overdue = queue.iter().filter(|q| q.overdue).count();
            let fair = fairness(&apps, &sla, max_gap, alpha, seed);
            let ok = overdue <= max_overdue && !fair.violation;
            let text = if json {
                to_json_pretty(&serde_json::json!({"now_h": now, "open": queue.len(),
                    "overdue": overdue, "fairness": fair, "ok": ok,
                    "queue_top": &queue[..queue.len().min(top)]}))
            } else {
                let mut s = format!(
                    "now {now:.1}h: {} open appeal(s), {overdue} overdue\n",
                    queue.len()
                );
                s.push_str("  id     sanction  age_h   sla_h  priority\n");
                for q in queue.iter().take(top) {
                    s.push_str(&format!(
                        "  {:<6} {:<8}  {:>6.1}  {:>5.0}  {:.2}{}\n",
                        q.id,
                        format!("{:?}", q.sanction).to_lowercase(),
                        q.age_h,
                        q.sla_h,
                        q.priority,
                        if q.overdue { "  OVERDUE" } else { "" }
                    ));
                }
                s.push_str("fairness (median turnaround / SLA by spend tier):\n");
                for (t, m) in &fair.tier_median_norm_turnaround {
                    s.push_str(&format!(
                        "  {t:<5} n={:<4} median={m:.3} overturn={:.2}\n",
                        fair.tier_counts[t], fair.tier_overturn_rate[t]
                    ));
                }
                s.push_str(&format!(
                    "  payer advantage {:.1}% (p={:.4}) -> {}\n",
                    fair.relative_advantage * 100.0,
                    fair.p_value,
                    if fair.violation {
                        "PAYERS PRIORITIZED"
                    } else {
                        "ok"
                    }
                ));
                s.push_str(if ok { "PASS" } else { "FAIL" });
                s
            };
            emit(out.as_deref(), &text)?;
            Ok(ok)
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()).context("com-appeals failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sla() -> Sla {
        Sla {
            sla_ban: 24.0,
            sla_suspend: 48.0,
            sla_mute: 120.0,
        }
    }

    #[test]
    fn priority_orders_by_severity_and_age() {
        assert!(priority(Sanction::Ban, 1.0, 24.0) > priority(Sanction::Mute, 1.0, 120.0));
        assert!(priority(Sanction::Mute, 130.0, 120.0) > priority(Sanction::Ban, 1.0, 24.0));
    }

    #[test]
    fn fairness_detects_bias_only_when_present() {
        let s = sla();
        let fair = fairness(&gen(3, 600, 0.0, &s), &s, 0.25, 0.01, 1);
        assert!(!fair.violation, "{fair:?}");
        let biased = fairness(&gen(3, 600, 0.6, &s), &s, 0.25, 0.01, 1);
        assert!(biased.violation, "{biased:?}");
        assert!(biased.p_value < 0.01);
    }
}
