//! Seeded synthetic chat-log generator with ground-truth labels.
//!
//! Produces benign game chat, toxic messages using MILD placeholder terms
//! (obfuscated in several ways, some deliberately beyond the filter's reach),
//! hard negatives (allowlisted look-alikes such as "scampi"), and optional
//! flood/spam bots for the spam detector.

use crate::rng::Rng;
use serde::{Deserialize, Serialize};

/// One chat line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatMsg {
    pub id: u64,
    /// Seconds since the start of the log.
    pub t: f64,
    pub player: String,
    #[serde(default)]
    pub account_age_days: f64,
    pub text: String,
    /// Ground truth: `clean`, a category name, or `spam`.
    #[serde(default)]
    pub label: String,
    /// How the toxic term was obfuscated (empty for clean lines).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub obfuscation: String,
}

pub const BENIGN: &[&str] = &[
    "gg", "wp", "nice", "push", "mid", "top", "heal", "need", "rez", "pls", "lol", "anyone",
    "queue", "ranked", "map", "boss", "loot", "drop", "craft", "team", "defend", "flag", "attack",
    "left", "right", "base", "wait", "go", "ready", "thanks", "good", "game", "play", "again",
    "shield", "armor", "potion", "quest", "raid", "guild", "trade", "sell", "buy", "gold", "level",
    "up", "fast", "slow", "lag", "server", "patch", "nerf", "buff", "skill", "combo", "rank",
    "win", "lose", "close", "match", "spawn", "sniper", "tank", "support", "farm", "event",
    "rewards", "classic", "assist", "wizard", "dragon", "castle", "bridge", "tower", "river",
];

/// Allowlisted look-alikes that a naive substring filter would flag.
pub const HARD_NEGATIVES: &[&str] = &["scampi", "scamper", "noobtown", "scampering"];

/// Ground-truth toxic vocabulary: (term, category). Mild placeholders only.
pub const TOXIC: &[(&str, &str)] = &[
    ("badword", "profanity"),
    ("frick", "profanity"),
    ("meanie", "harassment"),
    ("noob", "harassment"),
    ("loser", "harassment"),
    ("dumbo", "harassment"),
    ("scamlink", "fraud"),
    ("freegold", "fraud"),
];

const OBFUSCATIONS: &[&str] = &[
    "plain",
    "upper",
    "leet",
    "dots",
    "spaced",
    "repeat",
    "homoglyph",
    "zerowidth",
    "insert",
];

/// Applies one obfuscation to `term`.
pub fn obfuscate(term: &str, kind: &str, rng: &mut Rng) -> String {
    match kind {
        "upper" => term.to_uppercase(),
        "leet" => term
            .chars()
            .map(|c| match c {
                'o' => '0',
                'e' => '3',
                'a' => '4',
                'i' => '1',
                's' => '$',
                _ => c,
            })
            .collect(),
        "dots" => {
            let seps = ['.', '-', '_', '*'];
            let sep = *rng.pick(&seps);
            term.chars()
                .map(|c| c.to_string())
                .collect::<Vec<_>>()
                .join(&sep.to_string())
        }
        "spaced" => term
            .chars()
            .map(|c| c.to_string())
            .collect::<Vec<_>>()
            .join(" "),
        "repeat" => {
            let k = rng.below(term.len());
            term.char_indices()
                .map(|(i, c)| {
                    if i == k {
                        c.to_string().repeat(3 + rng.below(3))
                    } else {
                        c.to_string()
                    }
                })
                .collect()
        }
        "homoglyph" => term
            .chars()
            .map(|c| match c {
                'a' => 'а',
                'e' => 'е',
                'o' => 'о',
                'c' => 'с',
                'p' => 'р',
                _ => c,
            })
            .collect(),
        "zerowidth" => {
            let mid = term.len() / 2;
            format!("{}\u{200B}{}", &term[..mid], &term[mid..])
        }
        // Inserting a foreign letter defeats substring matching on purpose:
        // these are the expected false negatives.
        "insert" => {
            let mid = 1 + rng.below(term.len() - 1);
            format!("{}x{}", &term[..mid], &term[mid..])
        }
        _ => term.to_string(),
    }
}

/// Generator options.
#[derive(Debug, Clone)]
pub struct GenOptions {
    pub n: usize,
    pub players: usize,
    pub toxic_rate: f64,
    pub hard_negative_rate: f64,
    /// Number of flood/spam bots added on top of `n` human lines.
    pub bots: usize,
    pub bot_messages: usize,
}

impl Default for GenOptions {
    fn default() -> Self {
        GenOptions {
            n: 1000,
            players: 50,
            toxic_rate: 0.15,
            hard_negative_rate: 0.05,
            bots: 0,
            bot_messages: 40,
        }
    }
}

fn benign_words(rng: &mut Rng, k: usize) -> Vec<String> {
    (0..k).map(|_| rng.pick(BENIGN).to_string()).collect()
}

/// Generates a time-ordered labeled chat log.
pub fn generate(opts: &GenOptions, seed: u64) -> Vec<ChatMsg> {
    let mut rng = Rng::new(seed);
    let players: Vec<(String, f64)> = (0..opts.players.max(1))
        .map(|i| (format!("p{i:04}"), rng.range_f64(1.0, 900.0)))
        .collect();
    let mut out = Vec::with_capacity(opts.n + opts.bots * opts.bot_messages);
    let mut t = 0.0;
    for _ in 0..opts.n {
        t += rng.exp(2.0);
        let (player, age) = rng.pick(&players).clone();
        let k = 2 + rng.below(8);
        let mut words = benign_words(&mut rng, k);
        let mut label = "clean".to_string();
        let mut obf = String::new();
        if rng.chance(opts.toxic_rate) {
            let (term, cat) = *rng.pick(TOXIC);
            let kind = *rng.pick(OBFUSCATIONS);
            let pos = rng.below(words.len() + 1);
            words.insert(pos, obfuscate(term, kind, &mut rng));
            label = cat.to_string();
            obf = kind.to_string();
        } else if rng.chance(opts.hard_negative_rate) {
            let pos = rng.below(words.len() + 1);
            words.insert(pos, rng.pick(HARD_NEGATIVES).to_string());
        }
        out.push(ChatMsg {
            id: 0,
            t: (t * 1000.0).round() / 1000.0,
            player,
            account_age_days: (age * 10.0).round() / 10.0,
            text: words.join(" "),
            label,
            obfuscation: obf,
        });
    }
    let span = t.max(60.0);
    for b in 0..opts.bots {
        let name = format!("bot{b:03}");
        let age = (rng.range_f64(0.0, 2.0) * 10.0).round() / 10.0;
        let mut bt = rng.range_f64(0.0, span * 0.5);
        let base = [
            "buy freegold now at scamlink",
            "cheap gold fast delivery visit www goldshop com",
            "free skins giveaway http scamlink dot com",
        ];
        let template = *rng.pick(&base);
        for _ in 0..opts.bot_messages {
            bt += rng.range_f64(0.3, 2.5);
            let mut text = template.to_string();
            // small mutations so exact-duplicate checks are not enough
            if rng.chance(0.5) {
                text.push_str(&format!(" {}", rng.below(1000)));
            }
            if rng.chance(0.3) {
                text = text.to_uppercase();
            }
            out.push(ChatMsg {
                id: 0,
                t: (bt * 1000.0).round() / 1000.0,
                player: name.clone(),
                account_age_days: age,
                text,
                label: "spam".into(),
                obfuscation: String::new(),
            });
        }
    }
    out.sort_by(|a, b| a.t.total_cmp(&b.t));
    for (i, m) in out.iter_mut().enumerate() {
        m.id = i as u64 + 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_and_sorted() {
        let o = GenOptions {
            n: 200,
            bots: 2,
            ..Default::default()
        };
        let a = generate(&o, 9);
        let b = generate(&o, 9);
        assert_eq!(a, b);
        assert_eq!(a.len(), 200 + 2 * 40);
        assert!(a.windows(2).all(|w| w[0].t <= w[1].t));
        assert!(a.iter().any(|m| m.label != "clean" && m.label != "spam"));
    }

    #[test]
    fn obfuscations_normalize_back() {
        let mut r = Rng::new(3);
        for kind in [
            "upper",
            "leet",
            "dots",
            "spaced",
            "repeat",
            "homoglyph",
            "zerowidth",
        ] {
            let s = obfuscate("badword", kind, &mut r);
            assert_eq!(
                crate::normalize::normalize(&s).as_str(),
                "badword",
                "{kind}: {s}"
            );
        }
        let s = obfuscate("badword", "insert", &mut r);
        assert_ne!(crate::normalize::normalize(&s).as_str(), "badword");
    }
}
