//! Player / team stat aggregation over matches: per-10-minute rates, a generic
//! KDA, win rates by map and side with Wilson intervals, seeded bootstrap
//! intervals for KDA, side-balance checks per map and CSV/Markdown leaderboards.

use crate::common::{invalid, round, wilson, Result, Rng};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct Line {
    pub name: String,
    #[serde(default)]
    pub kills: f64,
    #[serde(default)]
    pub deaths: f64,
    #[serde(default)]
    pub assists: f64,
    #[serde(default)]
    pub damage: f64,
    #[serde(default)]
    pub objectives: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct TeamLine {
    pub name: String,
    pub side: String,
    pub won: bool,
    pub players: Vec<Line>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Match {
    #[serde(default)]
    pub id: String,
    pub map: String,
    pub duration_s: f64,
    pub teams: Vec<TeamLine>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct Data {
    pub matches: Vec<Match>,
}

pub fn validate(d: &Data) -> Vec<String> {
    let mut v = Vec::new();
    for (i, m) in d.matches.iter().enumerate() {
        let id = if m.id.is_empty() {
            format!("#{}", i + 1)
        } else {
            m.id.clone()
        };
        if m.teams.len() != 2 {
            v.push(format!("{id}: {} teams (want 2)", m.teams.len()));
            continue;
        }
        if m.duration_s <= 0.0 {
            v.push(format!("{id}: non-positive duration"));
        }
        let winners = m.teams.iter().filter(|t| t.won).count();
        if winners != 1 {
            v.push(format!("{id}: {winners} winners (want 1)"));
        }
        if m.teams[0].side == m.teams[1].side {
            v.push(format!("{id}: both teams on side {}", m.teams[0].side));
        }
        let mut seen = std::collections::BTreeSet::new();
        for t in &m.teams {
            for p in &t.players {
                if !seen.insert(p.name.as_str()) {
                    v.push(format!("{id}: {} listed twice", p.name));
                }
                if [p.kills, p.deaths, p.assists, p.damage, p.objectives]
                    .iter()
                    .any(|x| *x < 0.0)
                {
                    v.push(format!("{id}: negative stat for {}", p.name));
                }
            }
        }
    }
    v
}

#[derive(Debug, Clone, Serialize)]
pub struct PlayerRow {
    pub name: String,
    pub team: String,
    pub matches: usize,
    pub minutes: f64,
    pub kills_p10: f64,
    pub deaths_p10: f64,
    pub damage_pm: f64,
    pub objectives_p10: f64,
    pub kda: f64,
    pub kda_ci: (f64, f64),
    pub win_rate: f64,
    pub win_ci: (f64, f64),
}

#[derive(Debug, Clone, Serialize)]
pub struct Rate {
    pub n: usize,
    pub wins: usize,
    pub rate: f64,
    pub ci: (f64, f64),
}

fn rate(wins: usize, n: usize, z: f64) -> Rate {
    let ci = wilson(wins as f64, n as f64, z);
    Rate {
        n,
        wins,
        rate: if n == 0 {
            0.0
        } else {
            round(wins as f64 / n as f64, 4)
        },
        ci: (round(ci.0, 4), round(ci.1, 4)),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TeamRow {
    pub name: String,
    pub overall: Rate,
    pub by_map: BTreeMap<String, Rate>,
    pub by_side: BTreeMap<String, Rate>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SideBalance {
    pub map: String,
    pub side: String,
    pub rate: Rate,
    pub imbalanced: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub players: Vec<PlayerRow>,
    pub teams: Vec<TeamRow>,
    pub side_balance: Vec<SideBalance>,
}

/// Aggregates everything. `boot` bootstrap resamples (seeded) for the KDA interval.
pub fn aggregate(d: &Data, z: f64, boot: usize, seed: u64) -> Result<Report> {
    if d.matches.is_empty() {
        return Err(invalid("no matches"));
    }
    // Per-player per-match lines (k, d, a, won).
    let mut per: BTreeMap<String, (String, Vec<(f64, f64, f64, bool)>, Line, f64, usize)> =
        BTreeMap::new();
    let mut teams: BTreeMap<
        String,
        (
            Vec<bool>,
            BTreeMap<String, Vec<bool>>,
            BTreeMap<String, Vec<bool>>,
        ),
    > = BTreeMap::new();
    let mut sides: BTreeMap<(String, String), Vec<bool>> = BTreeMap::new();
    for m in &d.matches {
        let mins = m.duration_s / 60.0;
        for t in &m.teams {
            let e = teams.entry(t.name.clone()).or_default();
            e.0.push(t.won);
            e.1.entry(m.map.clone()).or_default().push(t.won);
            e.2.entry(t.side.clone()).or_default().push(t.won);
            sides
                .entry((m.map.clone(), t.side.clone()))
                .or_default()
                .push(t.won);
            for p in &t.players {
                let r = per
                    .entry(p.name.clone())
                    .or_insert_with(|| (t.name.clone(), Vec::new(), Line::default(), 0.0, 0));
                r.0 = t.name.clone();
                r.1.push((p.kills, p.deaths, p.assists, t.won));
                r.2.kills += p.kills;
                r.2.deaths += p.deaths;
                r.2.assists += p.assists;
                r.2.damage += p.damage;
                r.2.objectives += p.objectives;
                r.3 += mins;
                r.4 += t.won as usize;
            }
        }
    }
    let mut rng = Rng::new(seed);
    let kda = |k: f64, d: f64, a: f64| (k + a) / d.max(1.0);
    let players = per
        .into_iter()
        .map(|(name, (team, games, tot, mins, wins))| {
            let n = games.len();
            let mut samples: Vec<f64> = (0..boot)
                .map(|_| {
                    let (mut k, mut dd, mut a) = (0.0, 0.0, 0.0);
                    for _ in 0..n {
                        let g = games[rng.below(n)];
                        k += g.0;
                        dd += g.1;
                        a += g.2;
                    }
                    kda(k, dd, a)
                })
                .collect();
            samples.sort_by(f64::total_cmp);
            let q = |f: f64| {
                if samples.is_empty() {
                    0.0
                } else {
                    samples[((samples.len() - 1) as f64 * f).round() as usize]
                }
            };
            let w = rate(wins, n, z);
            let m = mins.max(1e-9);
            PlayerRow {
                name,
                team,
                matches: n,
                minutes: round(mins, 1),
                kills_p10: round(tot.kills / m * 10.0, 3),
                deaths_p10: round(tot.deaths / m * 10.0, 3),
                damage_pm: round(tot.damage / m, 1),
                objectives_p10: round(tot.objectives / m * 10.0, 3),
                kda: round(kda(tot.kills, tot.deaths, tot.assists), 3),
                kda_ci: (round(q(0.025), 3), round(q(0.975), 3)),
                win_rate: w.rate,
                win_ci: w.ci,
            }
        })
        .collect();
    let teams = teams
        .into_iter()
        .map(|(name, (all, maps, sd))| {
            let r = |v: &Vec<bool>| rate(v.iter().filter(|x| **x).count(), v.len(), z);
            TeamRow {
                name,
                overall: r(&all),
                by_map: maps.iter().map(|(k, v)| (k.clone(), r(v))).collect(),
                by_side: sd.iter().map(|(k, v)| (k.clone(), r(v))).collect(),
            }
        })
        .collect();
    let side_balance = sides
        .into_iter()
        .map(|((map, side), v)| {
            let r = rate(v.iter().filter(|x| **x).count(), v.len(), z);
            let imbalanced = r.ci.0 > 0.5 || r.ci.1 < 0.5;
            SideBalance {
                map,
                side,
                rate: r,
                imbalanced,
            }
        })
        .collect();
    Ok(Report {
        players,
        teams,
        side_balance,
    })
}

pub const METRICS: [&str; 6] = [
    "kda",
    "kills_p10",
    "damage_pm",
    "objectives_p10",
    "win_rate",
    "deaths_p10",
];

fn metric(p: &PlayerRow, m: &str) -> f64 {
    match m {
        "kda" => p.kda,
        "kills_p10" => p.kills_p10,
        "damage_pm" => p.damage_pm,
        "objectives_p10" => p.objectives_p10,
        "win_rate" => p.win_rate,
        _ => -p.deaths_p10,
    }
}

/// Leaderboard rows sorted by `m` (desc; deaths ascending) for players with `min` matches.
pub fn leaderboard<'a>(r: &'a Report, m: &str, min: usize) -> Result<Vec<&'a PlayerRow>> {
    if !METRICS.contains(&m) {
        return Err(invalid(format!(
            "unknown metric {m:?} (one of {})",
            METRICS.join(", ")
        )));
    }
    let mut v: Vec<&PlayerRow> = r.players.iter().filter(|p| p.matches >= min).collect();
    v.sort_by(|a, b| {
        metric(b, m)
            .total_cmp(&metric(a, m))
            .then(a.name.cmp(&b.name))
    });
    Ok(v)
}

pub fn render_table(rows: &[&PlayerRow], format: &str) -> String {
    let head = [
        "rank",
        "player",
        "team",
        "matches",
        "kda",
        "kda_lo",
        "kda_hi",
        "kills_p10",
        "damage_pm",
        "objectives_p10",
        "win_rate",
    ];
    let cells: Vec<Vec<String>> = rows
        .iter()
        .enumerate()
        .map(|(i, p)| {
            vec![
                (i + 1).to_string(),
                p.name.clone(),
                p.team.clone(),
                p.matches.to_string(),
                format!("{:.3}", p.kda),
                format!("{:.3}", p.kda_ci.0),
                format!("{:.3}", p.kda_ci.1),
                format!("{:.3}", p.kills_p10),
                format!("{:.1}", p.damage_pm),
                format!("{:.3}", p.objectives_p10),
                format!("{:.3}", p.win_rate),
            ]
        })
        .collect();
    match format {
        "csv" => {
            let esc = |s: &str| {
                if s.contains([',', '"', '\n']) {
                    format!("\"{}\"", s.replace('"', "\"\""))
                } else {
                    s.to_string()
                }
            };
            let mut o = head.join(",") + "\n";
            for c in &cells {
                o.push_str(&c.iter().map(|x| esc(x)).collect::<Vec<_>>().join(","));
                o.push('\n');
            }
            o
        }
        "md" => {
            let mut o = format!("| {} |\n|{}\n", head.join(" | "), "---|".repeat(head.len()));
            for c in &cells {
                o.push_str(&format!(
                    "| {} |\n",
                    c.iter()
                        .map(|x| x.replace('|', "\\|"))
                        .collect::<Vec<_>>()
                        .join(" | ")
                ));
            }
            o
        }
        _ => {
            let mut w: Vec<usize> = head.iter().map(|h| h.len()).collect();
            for c in &cells {
                for (k, x) in c.iter().enumerate() {
                    w[k] = w[k].max(x.chars().count());
                }
            }
            let line = |c: &[String]| -> String {
                c.iter()
                    .enumerate()
                    .map(|(k, x)| format!("{:<width$}", x, width = w[k]))
                    .collect::<Vec<_>>()
                    .join("  ")
                    + "\n"
            };
            let mut o = line(&head.iter().map(|s| s.to_string()).collect::<Vec<_>>());
            for c in &cells {
                o.push_str(&line(c));
            }
            o
        }
    }
}

/// Synthetic season: 6 teams x 5 players, maps with built-in side bias.
pub fn generate(matches: usize, seed: u64) -> Data {
    let mut rng = Rng::new(seed);
    let teams = [
        "Copper Herons",
        "Velvet Anvils",
        "Static Orchard",
        "Lantern Moths",
        "Quiet Thunder",
        "Paper Comets",
    ];
    let first = [
        "Ash", "Bex", "Cy", "Dov", "Eir", "Fay", "Gus", "Hal", "Ivo", "Jun",
    ];
    let maps = [("Foundry", 0.5), ("Canal", 0.68), ("Orbit", 0.42)];
    let strength: Vec<f64> = (0..teams.len()).map(|_| rng.normal() * 0.4).collect();
    let roster = |t: usize, p: usize| format!("{}{}", first[(t * 5 + p) % first.len()], t * 5 + p);
    let mut out = Data::default();
    for i in 0..matches {
        let a = rng.below(teams.len());
        let mut b = rng.below(teams.len() - 1);
        if b >= a {
            b += 1;
        }
        let (map, bias) = maps[rng.below(maps.len())];
        let a_attack = rng.next_f64() < 0.5;
        let p_attack = crate::common::logistic(
            (if a_attack { 1.0 } else { -1.0 }) * (strength[a] - strength[b]),
        ) + (bias - 0.5);
        let attack_won = rng.next_f64() < p_attack;
        let a_won = attack_won == a_attack;
        let dur = 900.0 + 900.0 * rng.next_f64();
        let line = |t: usize, won: bool, rng: &mut Rng| -> Vec<Line> {
            (0..5)
                .map(|p| {
                    let lam =
                        dur / 60.0 * (0.35 + 0.1 * p as f64 / 4.0) * if won { 1.2 } else { 0.85 };
                    let k = (lam * (0.6 + 0.8 * rng.next_f64())).round();
                    Line {
                        name: roster(t, p),
                        kills: k,
                        deaths: (lam
                            * (if won { 0.8 } else { 1.2 })
                            * (0.6 + 0.8 * rng.next_f64()))
                        .round(),
                        assists: (k * (0.5 + rng.next_f64())).round(),
                        damage: (k * 650.0 + 2000.0 * rng.next_f64()).round(),
                        objectives: (rng.next_f64() * 4.0 * if won { 1.5 } else { 0.7 }).floor(),
                    }
                })
                .collect()
        };
        let la = line(a, a_won, &mut rng);
        let lb = line(b, !a_won, &mut rng);
        out.matches.push(Match {
            id: format!("m{:03}", i + 1),
            map: map.into(),
            duration_s: dur.round(),
            teams: vec![
                TeamLine {
                    name: teams[a].into(),
                    side: if a_attack { "attack" } else { "defense" }.into(),
                    won: a_won,
                    players: la,
                },
                TeamLine {
                    name: teams[b].into(),
                    side: if a_attack { "defense" } else { "attack" }.into(),
                    won: !a_won,
                    players: lb,
                },
            ],
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aggregates_and_ranks() {
        let d = generate(120, 3);
        assert!(validate(&d).is_empty());
        let r = aggregate(&d, 1.96, 200, 1).unwrap();
        assert_eq!(r.players.len(), 30);
        assert_eq!(r.teams.len(), 6);
        let total: usize = r.teams.iter().map(|t| t.overall.n).sum();
        assert_eq!(total, 240);
        for p in &r.players {
            assert!(
                p.kda_ci.0 <= p.kda + 1e-9 && p.kda <= p.kda_ci.1 + 1e-9,
                "{p:?}"
            );
        }
        let lb = leaderboard(&r, "kda", 5).unwrap();
        assert!(lb.windows(2).all(|w| w[0].kda >= w[1].kda));
        assert!(leaderboard(&r, "nope", 0).is_err());
        let csv = render_table(&lb[..3], "csv");
        assert_eq!(csv.lines().count(), 4);
    }

    #[test]
    fn side_bias_detected_and_validation() {
        let d = generate(600, 5);
        let r = aggregate(&d, 1.96, 0, 1).unwrap();
        assert!(r
            .side_balance
            .iter()
            .any(|s| s.map == "Canal" && s.imbalanced));
        let mut bad = generate(2, 1);
        bad.matches[0].teams[0].won = true;
        bad.matches[0].teams[1].won = true;
        bad.matches[1].teams[1].side = bad.matches[1].teams[0].side.clone();
        assert_eq!(validate(&bad).len(), 2);
    }
}
