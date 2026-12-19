//! Single / double elimination brackets: standard seeding (1 vs N, balanced
//! halves), byes for the top seeds, result advancement, integrity checks and
//! final placements.

use crate::common::{invalid, Result, Rng};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    #[default]
    Single,
    Double,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TeamIn {
    pub name: String,
    #[serde(default)]
    pub seed: Option<usize>,
    #[serde(default)]
    pub rating: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EventIn {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub format: Format,
    #[serde(default = "yes")]
    pub grand_final_reset: bool,
    pub teams: Vec<TeamIn>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResultIn {
    #[serde(rename = "match")]
    pub id: String,
    pub winner: String,
    #[serde(default)]
    pub score: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ResultsFile {
    #[serde(default)]
    pub results: Vec<ResultIn>,
}

/// Where a match slot is filled from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// 1-based seed; a seed above the team count is a bye.
    Seed(usize),
    Winner(usize),
    Loser(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
pub enum Side {
    W,
    L,
    GF,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Match {
    pub id: String,
    pub side: Side,
    pub round: usize,
    /// Elimination stage: a team that loses here (and is out) is ranked by it.
    pub stage: usize,
    pub a: Source,
    pub b: Source,
    #[serde(default)]
    pub if_necessary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bracket {
    pub format: Format,
    pub teams: Vec<String>,
    pub matches: Vec<Match>,
}

/// Bracket positions for `size` (a power of two): `[1, 8, 4, 5, 2, 7, 3, 6]` for 8.
pub fn seed_order(size: usize) -> Vec<usize> {
    let mut v = vec![1usize];
    while v.len() < size {
        let n = v.len() * 2 + 1;
        v = v.iter().flat_map(|&s| [s, n - s]).collect();
    }
    v
}

/// Orders teams by explicit seed, then rating (desc); unseeded unrated teams are drawn with `seed`.
pub fn seed_teams(teams: &[TeamIn], seed: u64) -> Result<Vec<String>> {
    if teams.len() < 2 {
        return Err(invalid("a bracket needs at least 2 teams"));
    }
    let mut names = std::collections::BTreeSet::new();
    for t in teams {
        if !names.insert(t.name.as_str()) {
            return Err(invalid(format!("duplicate team {:?}", t.name)));
        }
    }
    let n = teams.len();
    let mut slots: Vec<Option<String>> = vec![None; n];
    for t in teams {
        if let Some(s) = t.seed {
            if s == 0 || s > n {
                return Err(invalid(format!("seed {s} of {:?} outside 1..={n}", t.name)));
            }
            if slots[s - 1].is_some() {
                return Err(invalid(format!("seed {s} used twice")));
            }
            slots[s - 1] = Some(t.name.clone());
        }
    }
    let mut rated: Vec<&TeamIn> = teams
        .iter()
        .filter(|t| t.seed.is_none() && t.rating.is_some())
        .collect();
    rated.sort_by(|a, b| b.rating.unwrap().total_cmp(&a.rating.unwrap()));
    let mut open: Vec<&TeamIn> = teams
        .iter()
        .filter(|t| t.seed.is_none() && t.rating.is_none())
        .collect();
    Rng::new(seed).shuffle(&mut open);
    let mut rest = rated.into_iter().chain(open);
    for s in slots.iter_mut() {
        if s.is_none() {
            *s = rest.next().map(|t| t.name.clone());
        }
    }
    Ok(slots.into_iter().map(|s| s.unwrap()).collect())
}

fn add(
    m: &mut Vec<Match>,
    side: Side,
    round: usize,
    stage: usize,
    pairs: Vec<(Source, Source)>,
) -> Vec<usize> {
    let mut ids = Vec::new();
    for (i, (a, b)) in pairs.into_iter().enumerate() {
        let id = match side {
            Side::GF => format!("GF{round}"),
            Side::W => format!("W{round}-{}", i + 1),
            Side::L => format!("L{round}-{}", i + 1),
        };
        ids.push(m.len());
        m.push(Match {
            id,
            side,
            round,
            stage,
            a,
            b,
            if_necessary: side == Side::GF && round == 2,
        });
    }
    ids
}

/// Builds the match graph. `teams` is already in seed order.
pub fn build(format: Format, teams: Vec<String>, reset: bool) -> Result<Bracket> {
    let n = teams.len();
    if format == Format::Double && n < 3 {
        return Err(invalid("double elimination needs at least 3 teams"));
    }
    let size = n.next_power_of_two().max(2);
    let rounds = size.trailing_zeros() as usize;
    let order = seed_order(size);
    let mut matches: Vec<Match> = Vec::new();
    let mut wb: Vec<Vec<usize>> = Vec::new();
    let first: Vec<(Source, Source)> = (0..size / 2)
        .map(|i| (Source::Seed(order[2 * i]), Source::Seed(order[2 * i + 1])))
        .collect();
    // Stages: single elimination uses the WB round; double uses LB rounds (+1 for GF).
    let ids = add(&mut matches, Side::W, 1, 1, first);
    wb.push(ids);
    for r in 2..=rounds {
        let prev = &wb[r - 2];
        let pairs = (0..prev.len() / 2)
            .map(|i| (Source::Winner(prev[2 * i]), Source::Winner(prev[2 * i + 1])))
            .collect();
        let ids = add(&mut matches, Side::W, r, r, pairs);
        wb.push(ids);
    }
    if format == Format::Double {
        let mut lround = 1;
        let w0 = wb[0].clone();
        let pairs = (0..w0.len() / 2)
            .map(|i| (Source::Loser(w0[2 * i]), Source::Loser(w0[2 * i + 1])))
            .collect();
        let mut prev = add(&mut matches, Side::L, lround, lround, pairs);
        for k in 1..rounds {
            lround += 1;
            let mut drops = wb[k].clone();
            if k % 2 == 1 {
                drops.reverse();
            }
            let pairs = prev
                .iter()
                .zip(&drops)
                .map(|(&l, &w)| (Source::Winner(l), Source::Loser(w)))
                .collect();
            let ids = add(&mut matches, Side::L, lround, lround, pairs);
            prev = ids;
            if k < rounds - 1 {
                lround += 1;
                let pairs = (0..prev.len() / 2)
                    .map(|i| (Source::Winner(prev[2 * i]), Source::Winner(prev[2 * i + 1])))
                    .collect();
                let ids = add(&mut matches, Side::L, lround, lround, pairs);
                prev = ids;
            }
        }
        // WB-only match stages are never elimination stages in double elim.
        for m in matches.iter_mut().filter(|m| m.side == Side::W) {
            m.stage = 0;
        }
        let wf = *wb.last().unwrap().first().unwrap();
        let lf = prev[0];
        let gf = add(
            &mut matches,
            Side::GF,
            1,
            lround + 1,
            vec![(Source::Winner(wf), Source::Winner(lf))],
        );
        if reset {
            add(
                &mut matches,
                Side::GF,
                2,
                lround + 1,
                vec![(Source::Winner(gf[0]), Source::Loser(gf[0]))],
            );
        }
    }
    Ok(Bracket {
        format,
        teams,
        matches,
    })
}

/// Structural integrity problems (empty = sound).
pub fn integrity(b: &Bracket) -> Vec<String> {
    let mut issues = Vec::new();
    let n = b.teams.len();
    let mut seeds = BTreeMap::new();
    let mut won = vec![0usize; b.matches.len()];
    let mut lost = vec![0usize; b.matches.len()];
    let mut ids = std::collections::BTreeSet::new();
    for (i, m) in b.matches.iter().enumerate() {
        if !ids.insert(m.id.as_str()) {
            issues.push(format!("duplicate match id {}", m.id));
        }
        if m.a == m.b {
            issues.push(format!("{}: both slots come from the same source", m.id));
        }
        for s in [m.a, m.b] {
            match s {
                Source::Seed(k) => *seeds.entry(k).or_insert(0) += 1,
                Source::Winner(j) | Source::Loser(j) if j >= i => {
                    issues.push(format!("{}: depends on a later or same match #{j}", m.id))
                }
                Source::Winner(j) => won[j] += 1,
                Source::Loser(j) => lost[j] += 1,
            }
        }
    }
    for k in 1..=n {
        match seeds.get(&k) {
            None => issues.push(format!("seed {k} ({}) never placed", b.teams[k - 1])),
            Some(&c) if c > 1 => issues.push(format!("seed {k} placed {c} times")),
            _ => {}
        }
    }
    let last = b.matches.len().saturating_sub(1);
    for (i, m) in b.matches.iter().enumerate() {
        if won[i] > 1 || lost[i] > 1 {
            issues.push(format!(
                "{}: winner/loser routed to more than one match",
                m.id
            ));
        }
        if won[i] == 0 && i != last {
            issues.push(format!("{}: winner goes nowhere", m.id));
        }
        if b.format == Format::Double && m.side == Side::W && lost[i] == 0 {
            issues.push(format!(
                "{}: loser is not dropped to the losers bracket",
                m.id
            ));
        }
    }
    issues
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    Team(usize),
    Bye,
}

#[derive(Debug, Clone, Serialize)]
pub struct MatchState {
    pub id: String,
    pub side: Side,
    pub round: usize,
    pub a: Option<String>,
    pub b: Option<String>,
    pub winner: Option<String>,
    pub score: Option<String>,
    /// pending | ready | played | bye | skipped
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Placement {
    pub place: usize,
    pub team: String,
    pub out_in: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Resolved {
    pub matches: Vec<MatchState>,
    pub champion: Option<String>,
    pub placements: Vec<Placement>,
    pub issues: Vec<String>,
}

/// Plays the bracket forward: byes auto-advance, results fill in winners.
pub fn resolve(b: &Bracket, results: &[ResultIn]) -> Resolved {
    let n = b.teams.len();
    let name_of = |s: Slot| match s {
        Slot::Team(t) => b.teams[t].clone(),
        Slot::Bye => "(bye)".to_string(),
    };
    let mut issues = Vec::new();
    let mut by_id: BTreeMap<&str, &ResultIn> = BTreeMap::new();
    for r in results {
        if by_id.insert(r.id.as_str(), r).is_some() {
            issues.push(format!("duplicate result for {}", r.id));
        }
        if !b.matches.iter().any(|m| m.id == r.id) {
            issues.push(format!("result for unknown match {}", r.id));
        }
    }
    let mut win: Vec<Option<Slot>> = vec![None; b.matches.len()];
    let mut lose: Vec<Option<Slot>> = vec![None; b.matches.len()];
    let mut out_stage: Vec<Option<(usize, String)>> = vec![None; n];
    let mut states = Vec::new();
    for (i, m) in b.matches.iter().enumerate() {
        let get = |s: Source, win: &[Option<Slot>], lose: &[Option<Slot>]| match s {
            Source::Seed(k) => Some(if k <= n { Slot::Team(k - 1) } else { Slot::Bye }),
            Source::Winner(j) => win.get(j).copied().flatten(),
            Source::Loser(j) => lose.get(j).copied().flatten(),
        };
        let (a, bb) = (get(m.a, &win, &lose), get(m.b, &win, &lose));
        let mut st = MatchState {
            id: m.id.clone(),
            side: m.side,
            round: m.round,
            a: a.map(name_of),
            b: bb.map(name_of),
            winner: None,
            score: None,
            status: "pending".into(),
        };
        let res = by_id.get(m.id.as_str());
        match (a, bb) {
            (Some(x), Some(y)) => {
                let skip = m.if_necessary
                    && matches!(m.a, Source::Winner(j) if b.matches[j].side == Side::GF && Some(x) == get(b.matches[j].a, &win, &lose));
                if skip {
                    st.status = "skipped".into();
                    win[i] = Some(x);
                    lose[i] = Some(Slot::Bye);
                    st.winner = Some(name_of(x));
                    if res.is_some() {
                        issues.push(format!(
                            "{}: result given for a reset final that is not needed",
                            m.id
                        ));
                    }
                } else if x == Slot::Bye || y == Slot::Bye {
                    let w = if x == Slot::Bye { y } else { x };
                    win[i] = Some(w);
                    lose[i] = Some(Slot::Bye);
                    st.status = "bye".into();
                    st.winner = (w != Slot::Bye).then(|| name_of(w));
                    if res.is_some() {
                        issues.push(format!("{}: result given for a bye", m.id));
                    }
                } else if let Some(r) = res {
                    let (wt, lt) = if name_of(x) == r.winner {
                        (x, y)
                    } else if name_of(y) == r.winner {
                        (y, x)
                    } else {
                        issues.push(format!(
                            "{}: winner {:?} is not one of {} / {}",
                            m.id,
                            r.winner,
                            name_of(x),
                            name_of(y)
                        ));
                        states.push(st);
                        continue;
                    };
                    win[i] = Some(wt);
                    lose[i] = Some(lt);
                    st.winner = Some(r.winner.clone());
                    st.score = r.score.clone();
                    st.status = "played".into();
                    let eliminated = b.format == Format::Single || m.side != Side::W;
                    if let (true, Slot::Team(t)) = (eliminated, lt) {
                        out_stage[t] = Some((m.stage, m.id.clone()));
                    }
                } else {
                    st.status = "ready".into();
                }
            }
            _ => {
                if res.is_some() {
                    issues.push(format!(
                        "{}: result given before both teams are known",
                        m.id
                    ));
                }
            }
        }
        states.push(st);
    }
    // Champion: winner of the last decided match.
    let mut champion = None;
    if let Some(last) = b.matches.len().checked_sub(1) {
        if let Some(Slot::Team(t)) = win[last] {
            champion = Some(t);
        }
    }
    let mut placements = Vec::new();
    if let Some(c) = champion {
        let top = b.matches.iter().map(|m| m.stage).max().unwrap_or(0) + 1;
        out_stage[c] = Some((top, "champion".into()));
        // A grand-final reset loser keeps the GF stage; GF1 loser in a skipped reset too.
        let stages: Vec<usize> = out_stage.iter().flatten().map(|s| s.0).collect();
        for (t, s) in out_stage.iter().enumerate() {
            if let Some((stage, label)) = s {
                let place = 1 + stages.iter().filter(|&&x| x > *stage).count();
                placements.push(Placement {
                    place,
                    team: b.teams[t].clone(),
                    out_in: label.clone(),
                });
            }
        }
        placements.sort_by(|a, b| a.place.cmp(&b.place).then(a.team.cmp(&b.team)));
    }
    Resolved {
        matches: states,
        champion: champion.map(|t| b.teams[t].clone()),
        placements,
        issues,
    }
}

/// ASCII rendering grouped by bracket side and round.
pub fn render(b: &Bracket, r: &Resolved) -> String {
    let seed_of = |name: &str| b.teams.iter().position(|t| t == name).map(|p| p + 1);
    let fmt = |s: &Option<String>| match s {
        None => "TBD".to_string(),
        Some(x) => match seed_of(x) {
            Some(k) => format!("({k}) {x}"),
            None => x.clone(),
        },
    };
    let mut out = String::new();
    let mut cur: Option<(Side, usize)> = None;
    for m in &r.matches {
        if cur != Some((m.side, m.round)) {
            let title = match m.side {
                Side::W if b.format == Format::Single => format!("Round {}", m.round),
                Side::W => format!("Upper round {}", m.round),
                Side::L => format!("Lower round {}", m.round),
                Side::GF => format!("Grand final{}", if m.round == 2 { " (reset)" } else { "" }),
            };
            out.push_str(&format!("{title}\n"));
            cur = Some((m.side, m.round));
        }
        let res = match (&m.winner, m.status.as_str()) {
            (_, "skipped") => "not needed".to_string(),
            (Some(w), _) => format!(
                "-> {w}{}",
                m.score
                    .as_ref()
                    .map(|s| format!(" [{s}]"))
                    .unwrap_or_default()
            ),
            (None, s) => s.to_string(),
        };
        out.push_str(&format!(
            "  {:<6} {:<24} vs {:<24} {res}\n",
            m.id,
            fmt(&m.a),
            fmt(&m.b)
        ));
    }
    match &r.champion {
        Some(c) => out.push_str(&format!("Champion: {c}\n")),
        None => out.push_str("Champion: undecided\n"),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(n: usize) -> Vec<String> {
        (1..=n).map(|i| format!("T{i}")).collect()
    }

    #[test]
    fn seed_order_balances_halves() {
        assert_eq!(seed_order(8), vec![1, 8, 4, 5, 2, 7, 3, 6]);
        let o = seed_order(16);
        // seeds 1 and 2 are in opposite halves, 1..4 in different quarters.
        assert!(o[..8].contains(&1) && o[8..].contains(&2));
        for q in 0..4 {
            assert_eq!(o[q * 4..q * 4 + 4].iter().filter(|&&s| s <= 4).count(), 1);
        }
    }

    #[test]
    fn byes_go_to_top_seeds_and_auto_advance() {
        let b = build(Format::Single, names(6), true).unwrap();
        assert!(integrity(&b).is_empty());
        let r = resolve(&b, &[]);
        let byes: Vec<_> = r.matches.iter().filter(|m| m.status == "bye").collect();
        assert_eq!(byes.len(), 2);
        assert!(byes
            .iter()
            .all(|m| matches!(m.winner.as_deref(), Some("T1") | Some("T2"))));
    }

    #[test]
    fn double_elim_structure_and_reset() {
        for n in [3, 4, 5, 8, 13, 16] {
            let b = build(Format::Double, names(n), true).unwrap();
            assert!(integrity(&b).is_empty(), "n={n}: {:?}", integrity(&b));
        }
        let b = build(Format::Double, names(4), true).unwrap();
        let res = |m: &str, w: &str| ResultIn {
            id: m.into(),
            winner: w.into(),
            score: None,
        };
        let results = vec![
            res("W1-1", "T1"),
            res("W1-2", "T2"),
            res("W2-1", "T1"),
            res("L1-1", "T3"),
            res("L2-1", "T3"),
            res("GF1", "T1"),
        ];
        let r = resolve(&b, &results);
        assert!(r.issues.is_empty(), "{:?}", r.issues);
        assert_eq!(r.champion.as_deref(), Some("T1"));
        assert_eq!(r.placements[0].team, "T1");
        assert_eq!(r.placements[1].team, "T3");
        assert_eq!(r.placements.len(), 4);
    }

    #[test]
    fn bad_results_are_reported() {
        let b = build(Format::Single, names(4), true).unwrap();
        let r = resolve(
            &b,
            &[
                ResultIn {
                    id: "W1-1".into(),
                    winner: "T2".into(),
                    score: None,
                },
                ResultIn {
                    id: "W2-1".into(),
                    winner: "T1".into(),
                    score: None,
                },
                ResultIn {
                    id: "X9".into(),
                    winner: "T1".into(),
                    score: None,
                },
            ],
        );
        assert_eq!(r.issues.len(), 3, "{:?}", r.issues);
    }
}
