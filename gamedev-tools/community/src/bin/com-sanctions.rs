//! com-sanctions: sanction ladder engine.
//!
//! Violations add points that decay exponentially (half-life); at each new
//! violation the highest ladder step reached applies (warning → mute →
//! suspension → ban). `check` validates the policy, `replay` runs a
//! violation history and prints every player's state, `gen` makes a seeded
//! synthetic history.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_community::io::{
    emit, exit_with, read_jsonl, read_toml, to_json_pretty, to_jsonl, write_text,
};
use gdt_community::rng::Rng;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "com-sanctions",
    version,
    about = "Sanction ladder engine with point decay: policy check, history replay, generator"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Check a policy for consistency.
    Check {
        #[arg(long)]
        policy: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Replay a violation history (JSONL) and report every player's state.
    Replay {
        #[arg(long)]
        policy: PathBuf,
        #[arg(long)]
        history: PathBuf,
        /// Evaluation day (default: last event day).
        #[arg(long)]
        at: Option<f64>,
        /// Fail if more than this fraction of sanctioned players end banned.
        #[arg(long, default_value_t = 0.25)]
        max_ban_share: f64,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Generate a seeded synthetic violation history.
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 200)]
        players: usize,
        #[arg(long, default_value_t = 180.0)]
        days: f64,
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Warning,
    Mute,
    Suspend,
    Ban,
}

#[derive(Debug, Clone, Deserialize)]
struct Violation {
    name: String,
    points: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct Step {
    min_points: f64,
    action: Kind,
    #[serde(default)]
    hours: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
struct Policy {
    half_life_days: f64,
    violations: Vec<Violation>,
    ladder: Vec<Step>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Event {
    day: f64,
    player: String,
    violation: String,
    /// Overturned on appeal: ignored by the replay.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    overturned: bool,
}

#[derive(Debug, Serialize)]
struct Issue {
    level: &'static str,
    message: String,
}

fn check_policy(p: &Policy) -> Vec<Issue> {
    let mut v = Vec::new();
    let mut err = |m: String| {
        v.push(Issue {
            level: "error",
            message: m,
        })
    };
    if p.half_life_days.is_nan() || p.half_life_days <= 0.0 {
        err(format!(
            "half_life_days must be > 0 (got {})",
            p.half_life_days
        ));
    }
    let mut names = BTreeSet::new();
    for x in &p.violations {
        if !names.insert(x.name.as_str()) {
            err(format!("violation {:?} defined twice", x.name));
        }
        if x.points.is_nan() || x.points <= 0.0 {
            err(format!("violation {:?} has non-positive points", x.name));
        }
    }
    if p.ladder.is_empty() {
        err("ladder is empty".into());
    }
    for w in p.ladder.windows(2) {
        if w[1].min_points.is_nan() || w[1].min_points <= w[0].min_points {
            err(format!(
                "ladder thresholds must strictly increase ({} then {})",
                w[0].min_points, w[1].min_points
            ));
        }
        if w[1].action < w[0].action {
            err(format!(
                "ladder de-escalates from {:?} to {:?}",
                w[0].action, w[1].action
            ));
        }
        if w[1].action == w[0].action && w[1].hours.unwrap_or(0.0) < w[0].hours.unwrap_or(0.0) {
            err(format!(
                "{:?} duration decreases up the ladder",
                w[1].action
            ));
        }
    }
    for s in &p.ladder {
        match (s.action, s.hours) {
            (Kind::Mute | Kind::Suspend, None) => err(format!("{:?} step needs hours", s.action)),
            (Kind::Mute | Kind::Suspend, Some(h)) if h <= 0.0 => {
                err(format!("{:?} step has non-positive hours", s.action))
            }
            (Kind::Ban | Kind::Warning, Some(_)) => {
                err(format!("{:?} step must not have hours", s.action))
            }
            _ => {}
        }
    }
    let min_pts = p
        .violations
        .iter()
        .map(|x| x.points)
        .fold(f64::INFINITY, f64::min);
    if let Some(first) = p.ladder.first() {
        if min_pts.is_finite() && min_pts < first.min_points {
            v.push(Issue {
                level: "warning",
                message: format!(
                    "a single minimum violation ({min_pts} pts) triggers no action (first step at {})",
                    first.min_points
                ),
            });
        }
        if p.half_life_days > 0.0 && first.min_points > 0.0 {
            let max_pts = p.violations.iter().map(|x| x.points).fold(0.0, f64::max);
            if max_pts > 0.0 && max_pts >= first.min_points {
                let days = p.half_life_days * (max_pts / first.min_points).log2();
                v.push(Issue {
                    level: "info",
                    message: format!(
                        "worst single violation decays below the first step after {days:.0} days"
                    ),
                });
            }
        }
    }
    v
}

#[derive(Debug, Clone, Serialize)]
struct Applied {
    day: f64,
    player: String,
    violation: String,
    points: f64,
    action: Kind,
    until_day: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Default)]
struct PlayerState {
    player: String,
    violations: usize,
    points_now: f64,
    worst: Option<Kind>,
    active: Option<Kind>,
    active_until_day: Option<f64>,
}

struct Replay {
    applied: Vec<Applied>,
    players: Vec<PlayerState>,
}

fn decayed(hist: &[(f64, f64)], day: f64, half_life: f64) -> f64 {
    hist.iter()
        .filter(|(d, _)| *d <= day)
        .map(|(d, p)| p * 0.5f64.powf((day - d) / half_life))
        .sum()
}

fn replay(p: &Policy, events: &[Event], at: f64) -> Result<Replay> {
    let pts: BTreeMap<&str, f64> = p
        .violations
        .iter()
        .map(|v| (v.name.as_str(), v.points))
        .collect();
    let mut evs: Vec<&Event> = events.iter().filter(|e| !e.overturned).collect();
    evs.sort_by(|a, b| a.day.total_cmp(&b.day).then(a.player.cmp(&b.player)));
    let mut hist: BTreeMap<String, Vec<(f64, f64)>> = BTreeMap::new();
    let mut state: BTreeMap<String, PlayerState> = BTreeMap::new();
    let mut applied = Vec::new();
    for e in evs {
        let add = *pts
            .get(e.violation.as_str())
            .with_context(|| format!("unknown violation {:?} for {}", e.violation, e.player))?;
        let h = hist.entry(e.player.clone()).or_default();
        h.push((e.day, add));
        let points = decayed(h, e.day, p.half_life_days);
        let st = state
            .entry(e.player.clone())
            .or_insert_with(|| PlayerState {
                player: e.player.clone(),
                ..Default::default()
            });
        st.violations += 1;
        // A permanent ban ends the ladder.
        if st.worst == Some(Kind::Ban) {
            continue;
        }
        if let Some(step) = p.ladder.iter().rev().find(|s| points >= s.min_points) {
            let until = step.hours.map(|h| e.day + h / 24.0);
            st.worst = st.worst.max(Some(step.action));
            applied.push(Applied {
                day: e.day,
                player: e.player.clone(),
                violation: e.violation.clone(),
                points: (points * 1000.0).round() / 1000.0,
                action: step.action,
                until_day: until,
            });
        }
    }
    let mut players: Vec<PlayerState> = state.into_values().collect();
    for st in &mut players {
        let h = &hist[&st.player];
        st.points_now = (decayed(h, at, p.half_life_days) * 1000.0).round() / 1000.0;
        let last = applied
            .iter()
            .filter(|a| a.player == st.player && a.day <= at)
            .filter(|a| a.action == Kind::Ban || a.until_day.is_some_and(|u| u > at))
            .max_by(|a, b| a.action.cmp(&b.action).then(a.day.total_cmp(&b.day)));
        if let Some(a) = last {
            st.active = Some(a.action);
            st.active_until_day = a.until_day;
        }
    }
    Ok(Replay { applied, players })
}

fn gen(seed: u64, players: usize, days: f64) -> Vec<Event> {
    let mut r = Rng::new(seed);
    let kinds = [
        ("spam", 0.4),
        ("profanity", 0.3),
        ("harassment", 0.2),
        ("cheating", 0.07),
        ("fraud", 0.03),
    ];
    let mut out = Vec::new();
    for i in 0..players {
        // Most players offend rarely; a few are repeat offenders.
        let rate_per_day = if r.chance(0.1) { 0.15 } else { 0.01 };
        let mut d = r.exp(1.0 / rate_per_day);
        while d < days {
            let x = r.f64();
            let mut acc = 0.0;
            let mut name = "spam";
            for (k, w) in kinds {
                acc += w;
                if x < acc {
                    name = k;
                    break;
                }
            }
            out.push(Event {
                day: (d * 100.0).round() / 100.0,
                player: format!("p{i:04}"),
                violation: name.into(),
                overturned: r.chance(0.05),
            });
            d += r.exp(1.0 / rate_per_day);
        }
    }
    out.sort_by(|a, b| a.day.total_cmp(&b.day));
    out
}

fn print_issues(issues: &[Issue]) -> String {
    issues
        .iter()
        .map(|i| format!("{}: {}", i.level, i.message))
        .collect::<Vec<_>>()
        .join("\n")
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Check { policy, json } => {
            let p: Policy = read_toml(&policy)?;
            let issues = check_policy(&p);
            let ok = !issues.iter().any(|i| i.level == "error");
            if json {
                println!(
                    "{}",
                    to_json_pretty(&serde_json::json!({"ok": ok, "issues": issues}))
                );
            } else {
                println!("{}", print_issues(&issues));
                println!("policy {}", if ok { "OK" } else { "INCONSISTENT" });
            }
            Ok(ok)
        }
        Cmd::Replay {
            policy,
            history,
            at,
            max_ban_share,
            json,
            out,
        } => {
            let p: Policy = read_toml(&policy)?;
            let issues = check_policy(&p);
            if issues.iter().any(|i| i.level == "error") {
                eprintln!("{}", print_issues(&issues));
                return Ok(false);
            }
            let events: Vec<Event> = read_jsonl(&history)?;
            let at = at.unwrap_or_else(|| events.iter().map(|e| e.day).fold(0.0, f64::max));
            let rep = replay(&p, &events, at)?;
            let mut counts: BTreeMap<String, usize> = BTreeMap::new();
            for a in &rep.applied {
                *counts
                    .entry(format!("{:?}", a.action).to_lowercase())
                    .or_default() += 1;
            }
            let sanctioned = rep.players.iter().filter(|s| s.worst.is_some()).count();
            let banned = rep
                .players
                .iter()
                .filter(|s| s.worst == Some(Kind::Ban))
                .count();
            let share = if sanctioned == 0 {
                0.0
            } else {
                banned as f64 / sanctioned as f64
            };
            let ok = share <= max_ban_share;
            let text = if json {
                to_json_pretty(&serde_json::json!({"at_day": at, "events": events.len(),
                    "actions": counts, "ban_share": share, "ok": ok,
                    "players": rep.players, "applied": rep.applied}))
            } else {
                let mut s = format!("replayed {} events at day {at:.1}\nactions:", events.len());
                for (k, n) in &counts {
                    s.push_str(&format!(" {k}={n}"));
                }
                s.push_str("\nactive sanctions:\n");
                for st in rep.players.iter().filter(|s| s.active.is_some()) {
                    s.push_str(&format!(
                        "  {:<8} {:?} until {} (points {:.2}, {} violations)\n",
                        st.player,
                        st.active.unwrap(),
                        st.active_until_day
                            .map(|d| format!("day {d:.1}"))
                            .unwrap_or("forever".into()),
                        st.points_now,
                        st.violations
                    ));
                }
                s.push_str(&format!(
                    "{sanctioned} sanctioned player(s), {banned} banned (share {share:.2}, max {max_ban_share}) -> {}",
                    if ok { "PASS" } else { "FAIL" }
                ));
                s
            };
            emit(out.as_deref(), &text)?;
            Ok(ok)
        }
        Cmd::Gen {
            seed,
            players,
            days,
            out,
        } => {
            let ev = gen(seed, players, days);
            match out {
                Some(p) => {
                    write_text(&p, &to_jsonl(&ev))?;
                    eprintln!("wrote {} events to {}", ev.len(), p.display());
                }
                None => print!("{}", to_jsonl(&ev)),
            }
            Ok(true)
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()).context("com-sanctions failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> Policy {
        toml::from_str(
            r#"
half_life_days = 10.0
[[violations]]
name = "spam"
points = 1.0
[[violations]]
name = "fraud"
points = 10.0
[[ladder]]
min_points = 1.0
action = "warning"
[[ladder]]
min_points = 2.5
action = "mute"
hours = 24.0
[[ladder]]
min_points = 10.0
action = "ban"
"#,
        )
        .unwrap()
    }

    fn ev(day: f64, v: &str) -> Event {
        Event {
            day,
            player: "p".into(),
            violation: v.into(),
            overturned: false,
        }
    }

    #[test]
    fn escalates_and_decays() {
        let p = policy();
        assert!(check_policy(&p).iter().all(|i| i.level != "error"));
        // three quick spams: warning, warning, mute
        let r = replay(
            &p,
            &[ev(0.0, "spam"), ev(0.1, "spam"), ev(0.2, "spam")],
            0.2,
        )
        .unwrap();
        let acts: Vec<Kind> = r.applied.iter().map(|a| a.action).collect();
        assert_eq!(acts, vec![Kind::Warning, Kind::Warning, Kind::Mute]);
        assert_eq!(r.players[0].active, Some(Kind::Mute));
        // spaced far apart: points decay, so only warnings
        let r = replay(
            &p,
            &[ev(0.0, "spam"), ev(50.0, "spam"), ev(100.0, "spam")],
            100.0,
        )
        .unwrap();
        assert!(r.applied.iter().all(|a| a.action == Kind::Warning));
        assert!(replay(&p, &[ev(0.0, "fraud")], 1.0).unwrap().players[0].active == Some(Kind::Ban));
    }

    #[test]
    fn detects_inconsistent_policy() {
        let mut p = policy();
        p.ladder.swap(0, 1);
        p.half_life_days = 0.0;
        let errs = check_policy(&p)
            .into_iter()
            .filter(|i| i.level == "error")
            .count();
        assert!(errs >= 2);
        assert!(replay(&policy(), &[ev(0.0, "unknown")], 0.0).is_err());
    }
}
