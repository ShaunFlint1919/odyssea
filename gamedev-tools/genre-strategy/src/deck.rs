//! Deck / draw-odds analyzer for card games and deckbuilders.
//!
//! * exact hypergeometric odds for "at least k cards tagged X by turn T",
//! * resource (mana/energy) curve histogram,
//! * Monte Carlo mulligan simulation (bottom-N style),
//! * Monte Carlo resource efficiency: how much of the available resource a
//!   greedy player can actually spend over the first turns.

use crate::common::{ln_choose, GsError, GsResult, Rng};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize)]
pub struct DeckConfig {
    pub name: String,
    #[serde(default = "default_hand")]
    pub opening_hand: u32,
    #[serde(default = "one")]
    pub draws_per_turn: u32,
    /// Going first: no draw on turn 1.
    #[serde(default = "yes")]
    pub on_the_play: bool,
    /// Tag that marks resource cards (played one per turn, cost nothing).
    pub resource_tag: String,
    pub mulligan: MulliganRule,
    #[serde(default)]
    pub efficiency: Option<EfficiencyRule>,
    pub cards: Vec<CardEntry>,
    #[serde(default)]
    pub checks: Vec<DrawCheck>,
}

fn default_hand() -> u32 {
    7
}
fn one() -> u32 {
    1
}
fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct MulliganRule {
    pub min_resources: u32,
    pub max_resources: u32,
    #[serde(default = "one")]
    pub max_mulligans: u32,
    /// Fail when P(at least one mulligan) exceeds this.
    pub max_rate: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EfficiencyRule {
    pub turns: u32,
    /// Fail when the mean spent/available ratio is below this.
    pub min_ratio: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CardEntry {
    pub name: String,
    pub count: u32,
    #[serde(default)]
    pub cost: u32,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DrawCheck {
    /// Tag or card name to count.
    pub tag: String,
    pub at_least: u32,
    pub by_turn: u32,
    pub min_prob: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckResult {
    pub tag: String,
    pub copies: u32,
    pub at_least: u32,
    pub by_turn: u32,
    pub cards_seen: u32,
    pub probability: f64,
    pub min_prob: f64,
    pub pass: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeckReport {
    pub name: String,
    pub deck_size: u32,
    pub resources: u32,
    pub curve: Vec<(u32, u32)>,
    pub average_cost: f64,
    pub checks: Vec<CheckResult>,
    pub mulligan_rate: f64,
    pub mulligan_max_rate: f64,
    pub mean_kept_hand: f64,
    pub efficiency: Option<f64>,
    pub efficiency_min: Option<f64>,
    pub failures: Vec<String>,
    pub pass: bool,
}

/// P(X >= k) for X ~ Hypergeometric(population, successes, draws).
pub fn hypergeom_at_least(population: u32, successes: u32, draws: u32, k: u32) -> f64 {
    let n = draws.min(population) as u64;
    let (pop, succ) = (population as u64, successes as u64);
    if k == 0 {
        return 1.0;
    }
    let denom = ln_choose(pop, n);
    let mut p = 0.0;
    for x in (k as u64)..=n.min(succ) {
        if n - x > pop - succ {
            continue;
        }
        p += (ln_choose(succ, x) + ln_choose(pop - succ, n - x) - denom).exp();
    }
    p.clamp(0.0, 1.0)
}

/// Cards seen by the end of turn `turn` (1-based) with the given draw rules.
pub fn cards_seen(cfg: &DeckConfig, turn: u32) -> u32 {
    let draw_turns = if cfg.on_the_play {
        turn.saturating_sub(1)
    } else {
        turn
    };
    cfg.opening_hand + cfg.draws_per_turn * draw_turns
}

fn matches(card: &CardEntry, tag: &str) -> bool {
    card.name == tag || card.tags.iter().any(|t| t == tag)
}

pub fn analyze(cfg: &DeckConfig, trials: u32, seed: u64) -> GsResult<DeckReport> {
    let deck_size: u32 = cfg.cards.iter().map(|c| c.count).sum();
    if deck_size == 0 {
        return Err(GsError::Invalid("deck has no cards".into()));
    }
    if cfg.opening_hand > deck_size {
        return Err(GsError::Invalid("opening hand larger than deck".into()));
    }
    let is_res: Vec<bool> = cfg
        .cards
        .iter()
        .map(|c| matches(c, &cfg.resource_tag))
        .collect();
    let resources: u32 = cfg
        .cards
        .iter()
        .zip(&is_res)
        .filter(|(_, r)| **r)
        .map(|(c, _)| c.count)
        .sum();

    let mut curve = std::collections::BTreeMap::new();
    let (mut cost_sum, mut spell_count) = (0u64, 0u32);
    for (c, r) in cfg.cards.iter().zip(&is_res) {
        if !*r {
            *curve.entry(c.cost).or_insert(0u32) += c.count;
            cost_sum += c.cost as u64 * c.count as u64;
            spell_count += c.count;
        }
    }
    let average_cost = if spell_count > 0 {
        cost_sum as f64 / spell_count as f64
    } else {
        0.0
    };

    let mut failures = Vec::new();
    let mut checks = Vec::new();
    for ch in &cfg.checks {
        let copies: u32 = cfg
            .cards
            .iter()
            .filter(|c| matches(c, &ch.tag))
            .map(|c| c.count)
            .sum();
        if copies == 0 {
            failures.push(format!("check '{}': no card has this tag/name", ch.tag));
        }
        let seen = cards_seen(cfg, ch.by_turn).min(deck_size);
        let p = hypergeom_at_least(deck_size, copies, seen, ch.at_least);
        let pass = p >= ch.min_prob;
        if !pass {
            failures.push(format!(
                "P(>= {} '{}' by turn {}) = {:.3} < {:.3}",
                ch.at_least, ch.tag, ch.by_turn, p, ch.min_prob
            ));
        }
        checks.push(CheckResult {
            tag: ch.tag.clone(),
            copies,
            at_least: ch.at_least,
            by_turn: ch.by_turn,
            cards_seen: seen,
            probability: p,
            min_prob: ch.min_prob,
            pass,
        });
    }

    // Flat deck of card-type indices; allocated once and reshuffled per trial.
    let mut deck: Vec<u16> = Vec::with_capacity(deck_size as usize);
    for (i, c) in cfg.cards.iter().enumerate() {
        deck.extend(std::iter::repeat_n(i as u16, c.count as usize));
    }
    let mut rng = Rng::new(seed);
    let trials = trials.max(1);
    let (mut mulled, mut kept_sum) = (0u32, 0u64);
    let mul = &cfg.mulligan;
    for _ in 0..trials {
        let mut m = 0;
        loop {
            rng.shuffle(&mut deck);
            let hand = &deck[..cfg.opening_hand as usize];
            let res = hand.iter().filter(|&&i| is_res[i as usize]).count() as u32;
            let ok = (mul.min_resources..=mul.max_resources).contains(&res);
            if ok || m >= mul.max_mulligans {
                break;
            }
            m += 1;
        }
        if m > 0 {
            mulled += 1;
        }
        kept_sum += cfg.opening_hand.saturating_sub(m) as u64;
    }
    let mulligan_rate = mulled as f64 / trials as f64;
    if mulligan_rate > mul.max_rate {
        failures.push(format!(
            "mulligan rate {:.3} > {:.3}",
            mulligan_rate, mul.max_rate
        ));
    }

    let efficiency = cfg
        .efficiency
        .as_ref()
        .map(|e| simulate_efficiency(cfg, &is_res, &mut deck, e.turns, trials, &mut rng));
    if let (Some(eff), Some(rule)) = (efficiency, cfg.efficiency.as_ref()) {
        if eff < rule.min_ratio {
            failures.push(format!(
                "resource efficiency over {} turns {:.3} < {:.3}",
                rule.turns, eff, rule.min_ratio
            ));
        }
    }

    Ok(DeckReport {
        name: cfg.name.clone(),
        deck_size,
        resources,
        curve: curve.into_iter().collect(),
        average_cost,
        checks,
        mulligan_rate,
        mulligan_max_rate: mul.max_rate,
        mean_kept_hand: kept_sum as f64 / trials as f64,
        efficiency,
        efficiency_min: cfg.efficiency.as_ref().map(|e| e.min_ratio),
        pass: failures.is_empty(),
        failures,
    })
}

/// Greedy player: one resource per turn, then casts the most expensive
/// affordable cards. Returns mean(spent / available) over `turns` turns.
fn simulate_efficiency(
    cfg: &DeckConfig,
    is_res: &[bool],
    deck: &mut [u16],
    turns: u32,
    trials: u32,
    rng: &mut Rng,
) -> f64 {
    let mut order: Vec<usize> = (0..cfg.cards.len()).filter(|&i| !is_res[i]).collect();
    order.sort_by(|a, b| cfg.cards[*b].cost.cmp(&cfg.cards[*a].cost));
    let mut hand = vec![0u32; cfg.cards.len()];
    let (mut spent_total, mut avail_total) = (0u64, 0u64);
    for _ in 0..trials {
        rng.shuffle(deck);
        hand.iter_mut().for_each(|h| *h = 0);
        let mut next = 0usize;
        let draw = |n: u32, hand: &mut [u32], next: &mut usize| {
            for _ in 0..n {
                if *next < deck.len() {
                    hand[deck[*next] as usize] += 1;
                    *next += 1;
                }
            }
        };
        draw(cfg.opening_hand, &mut hand, &mut next);
        let mut in_play = 0u32;
        for t in 1..=turns {
            if t > 1 || !cfg.on_the_play {
                draw(cfg.draws_per_turn, &mut hand, &mut next);
            }
            if let Some(r) = (0..hand.len()).find(|&i| is_res[i] && hand[i] > 0) {
                hand[r] -= 1;
                in_play += 1;
            }
            let mut mana = in_play;
            for &i in &order {
                let cost = cfg.cards[i].cost.max(1);
                while hand[i] > 0 && cost <= mana {
                    hand[i] -= 1;
                    mana -= cost;
                }
            }
            spent_total += (in_play - mana) as u64;
            avail_total += in_play as u64;
        }
    }
    if avail_total == 0 {
        0.0
    } else {
        spent_total as f64 / avail_total as f64
    }
}

pub fn render(r: &DeckReport) -> String {
    let mut s = format!(
        "deck '{}': {} cards, {} resources, avg cost {:.2}\ncurve:\n",
        r.name, r.deck_size, r.resources, r.average_cost
    );
    let max = r.curve.iter().map(|c| c.1).max().unwrap_or(1).max(1);
    for (cost, n) in &r.curve {
        s += &format!(
            "  {cost:>2} | {:<20} {n}\n",
            "#".repeat((*n * 20 / max) as usize)
        );
    }
    for c in &r.checks {
        s += &format!(
            "  [{}] P(>= {} {} by T{}) = {:.3} (seen {}, copies {}, need {:.2})\n",
            if c.pass { "ok" } else { "FAIL" },
            c.at_least,
            c.tag,
            c.by_turn,
            c.probability,
            c.cards_seen,
            c.copies,
            c.min_prob
        );
    }
    s += &format!(
        "mulligan rate {:.3} (max {:.3}), mean kept hand {:.2}\n",
        r.mulligan_rate, r.mulligan_max_rate, r.mean_kept_hand
    );
    if let Some(e) = r.efficiency {
        s += &format!(
            "resource efficiency {:.3} (min {:.3})\n",
            e,
            r.efficiency_min.unwrap_or(0.0)
        );
    }
    for f in &r.failures {
        s += &format!("FAIL: {f}\n");
    }
    s += if r.pass {
        "RESULT: pass\n"
    } else {
        "RESULT: fail\n"
    };
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hypergeometric_matches_known_values() {
        // 40 cards, 17 resources, 7 seen: P(>=1) = 1 - C(23,7)/C(40,7).
        let exact = 1.0 - (245_157.0 / 18_643_560.0);
        assert!((hypergeom_at_least(40, 17, 7, 1) - exact).abs() < 1e-9);
        assert_eq!(hypergeom_at_least(10, 0, 5, 1), 0.0);
        assert_eq!(hypergeom_at_least(10, 10, 5, 5), 1.0);
        assert_eq!(hypergeom_at_least(10, 3, 5, 0), 1.0);
    }

    fn cfg(resources: u32) -> DeckConfig {
        DeckConfig {
            name: "t".into(),
            opening_hand: 7,
            draws_per_turn: 1,
            on_the_play: true,
            resource_tag: "res".into(),
            mulligan: MulliganRule {
                min_resources: 2,
                max_resources: 5,
                max_mulligans: 1,
                max_rate: 0.3,
            },
            efficiency: Some(EfficiencyRule {
                turns: 4,
                min_ratio: 0.5,
            }),
            cards: vec![
                CardEntry {
                    name: "R".into(),
                    count: resources,
                    cost: 0,
                    tags: vec!["res".into()],
                },
                CardEntry {
                    name: "S".into(),
                    count: 40 - resources,
                    cost: 2,
                    tags: vec![],
                },
            ],
            checks: vec![DrawCheck {
                tag: "res".into(),
                at_least: 3,
                by_turn: 3,
                min_prob: 0.7,
            }],
        }
    }

    #[test]
    fn balanced_deck_passes_and_starved_deck_fails() {
        let good = analyze(&cfg(17), 2000, 1).unwrap();
        assert!(good.pass, "{:?}", good.failures);
        let bad = analyze(&cfg(6), 2000, 1).unwrap();
        assert!(!bad.pass);
        assert!(bad.mulligan_rate > good.mulligan_rate);
    }

    #[test]
    fn cards_seen_respects_play_order() {
        let mut c = cfg(17);
        assert_eq!(cards_seen(&c, 1), 7);
        c.on_the_play = false;
        assert_eq!(cards_seen(&c, 1), 8);
    }
}
