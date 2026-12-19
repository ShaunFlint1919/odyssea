//! com-spam: spam / flood detector for chat streams.
//!
//! Per player: peak message rate in a sliding window, near-duplicate ratio
//! (MinHash over character 4-gram shingles of normalized text), link-pattern
//! ratio and caps ratio. Across players: coordinated campaigns, found with
//! LSH band buckets seen from several distinct players inside a time window.
//! New accounts get a score multiplier.

use anyhow::{Context, Result};
use clap::Parser;
use gdt_community::chatgen::{generate, ChatMsg, GenOptions};
use gdt_community::io::{emit, exit_with, read_jsonl, to_json_pretty};
use gdt_community::normalize::normalize;
use gdt_community::text::{band_keys, char_shingles, sig_similarity, tokens, MinHasher};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "com-spam",
    version,
    about = "Spam/flood detection: rate, near-duplicates (MinHash), links, campaigns, new-account weighting"
)]
struct Cli {
    /// Chat log (JSONL). Omit to generate one with --seed/--n/--bots.
    #[arg(long)]
    input: Option<PathBuf>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long, default_value_t = 2000)]
    n: usize,
    #[arg(long, default_value_t = 3)]
    bots: usize,
    /// Sliding window for the rate feature (seconds).
    #[arg(long, default_value_t = 10.0)]
    window: f64,
    /// Messages per window considered normal.
    #[arg(long, default_value_t = 5)]
    rate_limit: usize,
    /// Near-duplicate similarity threshold.
    #[arg(long, default_value_t = 0.7)]
    dup_sim: f64,
    /// Window for cross-player campaign detection (seconds).
    #[arg(long, default_value_t = 120.0)]
    campaign_window: f64,
    /// Distinct players sharing an LSH bucket to call it a campaign.
    #[arg(long, default_value_t = 3)]
    campaign_players: usize,
    /// Score at or above which a player is flagged.
    #[arg(long, default_value_t = 1.0)]
    threshold: f64,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    out: Option<PathBuf>,
}

#[derive(Debug, Default, Clone, Serialize)]
struct PlayerStats {
    player: String,
    messages: usize,
    account_age_days: f64,
    peak_rate: usize,
    dup_ratio: f64,
    link_ratio: f64,
    caps_ratio: f64,
    campaign_ratio: f64,
    age_multiplier: f64,
    score: f64,
    flagged: bool,
}

const LINK_TOKENS: &[&str] = &[
    "http", "https", "www", "com", "net", "org", "link", "scamlink",
];

/// Recent (time, player, message index) entries of one LSH bucket.
type Bucket = VecDeque<(f64, String, usize)>;

struct Detector<'a> {
    cli: &'a Cli,
    mh: MinHasher,
}

#[derive(Default)]
struct Acc {
    times: VecDeque<f64>,
    recent: VecDeque<Vec<u64>>,
    peak: usize,
    n: usize,
    dups: usize,
    links: usize,
    caps_sum: f64,
    caps_n: usize,
    campaign: usize,
    age: f64,
}

impl<'a> Detector<'a> {
    fn new(cli: &'a Cli) -> Self {
        Detector {
            cli,
            mh: MinHasher::new(32, cli.seed),
        }
    }

    fn run(&self, msgs: &[ChatMsg]) -> Vec<PlayerStats> {
        let mut acc: BTreeMap<String, Acc> = BTreeMap::new();
        // band key -> recent (time, player, message index)
        let mut buckets: HashMap<(usize, u64), Bucket> = HashMap::new();
        let mut campaign_msgs: BTreeSet<usize> = BTreeSet::new();
        for (idx, m) in msgs.iter().enumerate() {
            let a = acc.entry(m.player.clone()).or_default();
            a.n += 1;
            a.age = m.account_age_days;
            a.times.push_back(m.t);
            while a.times.front().is_some_and(|&t| m.t - t > self.cli.window) {
                a.times.pop_front();
            }
            a.peak = a.peak.max(a.times.len());
            let norm = normalize(&m.text);
            let sig = self.mh.signature(&char_shingles(norm.as_str(), 4));
            if a.recent
                .iter()
                .any(|s| sig_similarity(s, &sig) >= self.cli.dup_sim)
            {
                a.dups += 1;
            }
            a.recent.push_back(sig.clone());
            if a.recent.len() > 10 {
                a.recent.pop_front();
            }
            let toks = tokens(&m.text);
            if toks.iter().any(|t| LINK_TOKENS.contains(&t.as_str())) {
                a.links += 1;
            }
            let letters: Vec<char> = m.text.chars().filter(|c| c.is_alphabetic()).collect();
            if letters.len() >= 8 {
                a.caps_sum += letters.iter().filter(|c| c.is_uppercase()).count() as f64
                    / letters.len() as f64;
                a.caps_n += 1;
            }
            if norm.bytes.len() < 12 {
                continue; // too short for meaningful campaign matching ("gg wp")
            }
            for (b, k) in band_keys(&sig, 8).into_iter().enumerate() {
                let q = buckets.entry((b, k)).or_default();
                while q
                    .front()
                    .is_some_and(|(t, _, _)| m.t - t > self.cli.campaign_window)
                {
                    q.pop_front();
                }
                q.push_back((m.t, m.player.clone(), idx));
                let distinct: BTreeSet<&str> = q.iter().map(|(_, p, _)| p.as_str()).collect();
                if distinct.len() >= self.cli.campaign_players {
                    campaign_msgs.extend(q.iter().map(|(_, _, i)| *i));
                }
            }
        }
        for i in campaign_msgs {
            if let Some(a) = acc.get_mut(&msgs[i].player) {
                a.campaign += 1;
            }
        }
        acc.into_iter()
            .map(|(player, a)| self.score(player, &a))
            .collect()
    }

    fn score(&self, player: String, a: &Acc) -> PlayerStats {
        let n = a.n.max(1) as f64;
        let rate = (a.peak as f64 / self.cli.rate_limit as f64).min(3.0);
        let rate_term = if a.peak > self.cli.rate_limit {
            rate
        } else {
            0.0
        };
        let dup = a.dups as f64 / n;
        let link = a.links as f64 / n;
        let caps = if a.caps_n == 0 {
            0.0
        } else {
            a.caps_sum / a.caps_n as f64
        };
        let camp = a.campaign as f64 / n;
        let mult = if a.age < 1.0 {
            1.5
        } else if a.age < 7.0 {
            1.2
        } else {
            1.0
        };
        let raw = 0.5 * rate_term + 0.6 * dup + 0.5 * link + 0.2 * caps + 0.6 * camp;
        let score = raw * mult;
        PlayerStats {
            player,
            messages: a.n,
            account_age_days: a.age,
            peak_rate: a.peak,
            dup_ratio: dup,
            link_ratio: link,
            caps_ratio: caps,
            campaign_ratio: camp,
            age_multiplier: mult,
            score,
            flagged: a.n >= 3 && score >= self.cli.threshold,
        }
    }
}

fn run(cli: Cli) -> Result<bool> {
    let msgs: Vec<ChatMsg> = match &cli.input {
        Some(p) => read_jsonl(p)?,
        None => generate(
            &GenOptions {
                n: cli.n,
                bots: cli.bots,
                ..Default::default()
            },
            cli.seed,
        ),
    };
    let mut stats = Detector::new(&cli).run(&msgs);
    stats.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.player.cmp(&b.player)));
    let flagged: Vec<&PlayerStats> = stats.iter().filter(|s| s.flagged).collect();
    // Optional evaluation against ground-truth labels.
    let spam_players: BTreeSet<&str> = msgs
        .iter()
        .filter(|m| m.label == "spam")
        .map(|m| m.player.as_str())
        .collect();
    let tp = flagged
        .iter()
        .filter(|s| spam_players.contains(s.player.as_str()))
        .count();
    let eval = (!spam_players.is_empty()).then(|| {
        serde_json::json!({"labeled_spammers": spam_players.len(), "true_positives": tp,
            "false_positives": flagged.len() - tp})
    });
    let text = if cli.json {
        to_json_pretty(
            &serde_json::json!({"players": stats.len(), "messages": msgs.len(),
            "flagged": flagged, "evaluation": eval}),
        )
    } else {
        let mut s = format!("{} messages from {} players\n", msgs.len(), stats.len());
        s.push_str("player     msgs  peak  dup   link  caps  camp  mult  score\n");
        for p in stats.iter().take(10) {
            s.push_str(&format!(
                "{:<10} {:>4}  {:>4}  {:.2}  {:.2}  {:.2}  {:.2}  {:.1}   {:.2}{}\n",
                p.player,
                p.messages,
                p.peak_rate,
                p.dup_ratio,
                p.link_ratio,
                p.caps_ratio,
                p.campaign_ratio,
                p.age_multiplier,
                p.score,
                if p.flagged { "  FLAGGED" } else { "" }
            ));
        }
        if let Some(e) = &eval {
            s.push_str(&format!("evaluation vs labels: {e}\n"));
        }
        s.push_str(&format!("{} player(s) flagged", flagged.len()));
        s
    };
    emit(cli.out.as_deref(), &text)?;
    Ok(flagged.is_empty())
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()).context("com-spam failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cli() -> Cli {
        Cli::parse_from(["com-spam"])
    }

    #[test]
    fn flags_bots_not_humans() {
        let c = cli();
        let msgs = generate(
            &GenOptions {
                n: 1500,
                bots: 3,
                ..Default::default()
            },
            5,
        );
        let stats = Detector::new(&c).run(&msgs);
        let flagged: Vec<&str> = stats
            .iter()
            .filter(|s| s.flagged)
            .map(|s| s.player.as_str())
            .collect();
        assert_eq!(flagged.iter().filter(|p| p.starts_with("bot")).count(), 3);
        assert!(flagged.iter().all(|p| p.starts_with("bot")), "{flagged:?}");
    }

    #[test]
    fn clean_stream_passes() {
        let c = cli();
        let msgs = generate(
            &GenOptions {
                n: 800,
                ..Default::default()
            },
            6,
        );
        assert!(Detector::new(&c).run(&msgs).iter().all(|s| !s.flagged));
    }

    #[test]
    fn detects_cross_player_campaign() {
        let c = cli();
        let msgs: Vec<ChatMsg> = (0..6)
            .map(|i| ChatMsg {
                id: i,
                t: i as f64 * 20.0,
                player: format!("acct{}", i % 3),
                account_age_days: 0.5,
                text: format!("join my guild discord for free rewards today {i}"),
                label: String::new(),
                obfuscation: String::new(),
            })
            .collect();
        let stats = Detector::new(&c).run(&msgs);
        assert!(stats.iter().all(|s| s.campaign_ratio > 0.0), "{stats:?}");
    }
}
