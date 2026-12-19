//! Swiss-system pairing with score groups, no rematches, side (colour) balance
//! and floats, found by ordered backtracking; standings with Buchholz,
//! Buchholz cut-1, Sonneborn–Berger and opponent match-win percentage.

use crate::common::{elo_expect, invalid, round, Result, Rng};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Player {
    pub name: String,
    #[serde(default)]
    pub rating: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Pairing {
    /// Side A (first pick / white / blue side).
    pub a: String,
    pub b: String,
    /// "1-0", "0-1", "1/2" (or "draw"); null when not yet played.
    #[serde(default)]
    pub result: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct RoundIn {
    #[serde(default)]
    pub pairings: Vec<Pairing>,
    #[serde(default)]
    pub byes: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Event {
    pub players: Vec<Player>,
    #[serde(default)]
    pub rounds: Vec<RoundIn>,
    #[serde(default = "one")]
    pub bye_points: f64,
}

fn one() -> f64 {
    1.0
}

/// Per-player history reconstructed from the rounds.
#[derive(Debug, Clone, Default)]
pub struct Hist {
    pub score: f64,
    /// (opponent, points scored against them)
    pub games: Vec<(usize, f64)>,
    /// +1 = side A, -1 = side B
    pub sides: Vec<i32>,
    pub byes: usize,
}

pub struct State {
    pub hist: Vec<Hist>,
    pub issues: Vec<String>,
    pub index: BTreeMap<String, usize>,
}

fn parse_result(r: &str) -> Option<(f64, f64)> {
    match r.trim() {
        "1-0" | "a" => Some((1.0, 0.0)),
        "0-1" | "b" => Some((0.0, 1.0)),
        "1/2" | "draw" | "0.5-0.5" | "½-½" => Some((0.5, 0.5)),
        "0-0" => Some((0.0, 0.0)),
        _ => None,
    }
}

/// Replays the rounds, collecting rule violations as issues.
pub fn replay(ev: &Event) -> Result<State> {
    let mut index = BTreeMap::new();
    for (i, p) in ev.players.iter().enumerate() {
        if index.insert(p.name.clone(), i).is_some() {
            return Err(invalid(format!("duplicate player {:?}", p.name)));
        }
    }
    let n = ev.players.len();
    let mut hist = vec![Hist::default(); n];
    let mut issues = Vec::new();
    let mut met = std::collections::BTreeSet::new();
    for (ri, r) in ev.rounds.iter().enumerate() {
        let rn = ri + 1;
        let mut seen = vec![false; n];
        let mut mark = |name: &str, issues: &mut Vec<String>| -> Option<usize> {
            match index.get(name) {
                None => {
                    issues.push(format!("round {rn}: unknown player {name:?}"));
                    None
                }
                Some(&i) => {
                    if seen[i] {
                        issues.push(format!("round {rn}: {name} appears twice"));
                    }
                    seen[i] = true;
                    Some(i)
                }
            }
        };
        for p in &r.pairings {
            let (Some(a), Some(b)) = (mark(&p.a, &mut issues), mark(&p.b, &mut issues)) else {
                continue;
            };
            if a == b {
                issues.push(format!("round {rn}: {} paired with themself", p.a));
                continue;
            }
            if !met.insert((a.min(b), a.max(b))) {
                issues.push(format!("round {rn}: rematch {} vs {}", p.a, p.b));
            }
            hist[a].sides.push(1);
            hist[b].sides.push(-1);
            match p.result.as_deref() {
                None => {
                    if rn != ev.rounds.len() {
                        issues.push(format!("round {rn}: {} vs {} has no result", p.a, p.b));
                    }
                }
                Some(res) => match parse_result(res) {
                    Some((sa, sb)) => {
                        hist[a].score += sa;
                        hist[b].score += sb;
                        hist[a].games.push((b, sa));
                        hist[b].games.push((a, sb));
                    }
                    None => issues.push(format!("round {rn}: bad result {res:?}")),
                },
            }
        }
        for by in &r.byes {
            if let Some(i) = mark(by, &mut issues) {
                if hist[i].byes > 0 {
                    issues.push(format!("round {rn}: {by} receives a second bye"));
                }
                hist[i].byes += 1;
                hist[i].score += ev.bye_points;
            }
        }
    }
    for (i, h) in hist.iter().enumerate() {
        let streak = h.sides.windows(3).any(|w| w[0] == w[1] && w[1] == w[2]);
        let diff: i32 = h.sides.iter().sum();
        if streak {
            issues.push(format!(
                "{}: same side three rounds in a row",
                ev.players[i].name
            ));
        }
        if diff.abs() > 2 {
            issues.push(format!("{}: side imbalance {diff:+}", ev.players[i].name));
        }
    }
    Ok(State {
        hist,
        issues,
        index,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct Standing {
    pub rank: usize,
    pub name: String,
    pub score: f64,
    pub buchholz: f64,
    pub buchholz_cut1: f64,
    pub sonneborn_berger: f64,
    pub omw_pct: f64,
    pub played: usize,
}

pub fn standings(ev: &Event, st: &State) -> Vec<Standing> {
    let h = &st.hist;
    let mwp = |i: usize| {
        let g = h[i].games.len() + h[i].byes;
        if g == 0 {
            0.0
        } else {
            (h[i].score / g as f64).max(1.0 / 3.0)
        }
    };
    let mut rows: Vec<Standing> = (0..h.len())
        .map(|i| {
            let mut opp: Vec<f64> = h[i].games.iter().map(|&(o, _)| h[o].score).collect();
            let buch: f64 = opp.iter().sum();
            opp.sort_by(f64::total_cmp);
            let cut: f64 = opp.iter().skip(1).sum();
            let sb: f64 = h[i].games.iter().map(|&(o, s)| s * h[o].score).sum();
            let omw = if h[i].games.is_empty() {
                0.0
            } else {
                h[i].games.iter().map(|&(o, _)| mwp(o)).sum::<f64>() / h[i].games.len() as f64
            };
            Standing {
                rank: 0,
                name: ev.players[i].name.clone(),
                score: h[i].score,
                buchholz: buch,
                buchholz_cut1: cut,
                sonneborn_berger: sb,
                omw_pct: round(omw * 100.0, 2),
                played: h[i].games.len(),
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(b.buchholz.total_cmp(&a.buchholz))
            .then(b.sonneborn_berger.total_cmp(&a.sonneborn_berger))
            .then(b.omw_pct.total_cmp(&a.omw_pct))
            .then(a.name.cmp(&b.name))
    });
    for (k, r) in rows.iter_mut().enumerate() {
        r.rank = k + 1;
    }
    rows
}

#[derive(Debug, Clone, Serialize)]
pub struct Board {
    pub board: usize,
    pub a: String,
    pub b: String,
    pub a_score: f64,
    pub b_score: f64,
    pub float: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct NextRound {
    pub round: usize,
    pub boards: Vec<Board>,
    pub bye: Option<String>,
    pub floats: usize,
    pub search_nodes: usize,
}

/// Side preference: (+1 wants A / -1 wants B / 0 none, absolute?)
fn side_pref(h: &Hist) -> (i32, bool) {
    let diff: i32 = h.sides.iter().sum();
    let n = h.sides.len();
    let last2 = n >= 2 && h.sides[n - 1] == h.sides[n - 2];
    if diff >= 2 || (last2 && h.sides[n - 1] == 1) {
        return (-1, true);
    }
    if diff <= -2 || (last2 && h.sides[n - 1] == -1) {
        return (1, true);
    }
    if diff != 0 {
        return (-diff.signum(), false);
    }
    match h.sides.last() {
        Some(&s) => (-s, false),
        None => (0, false),
    }
}

struct Search<'a> {
    hist: &'a [Hist],
    met: Vec<Vec<bool>>,
    nodes: usize,
    limit: usize,
}

impl Search<'_> {
    fn compatible(&self, p: usize, q: usize) -> bool {
        if self.met[p][q] {
            return false;
        }
        let (sp, ap) = side_pref(&self.hist[p]);
        let (sq, aq) = side_pref(&self.hist[q]);
        !(ap && aq && sp == sq)
    }

    /// Pairs `rest` (ranked order) completely, or returns None.
    fn pair(&mut self, rest: &[usize]) -> Option<Vec<(usize, usize)>> {
        if rest.is_empty() {
            return Some(Vec::new());
        }
        self.nodes += 1;
        if self.nodes > self.limit {
            return None;
        }
        let p = rest[0];
        let ps = self.hist[p].score;
        let group: Vec<usize> = rest
            .iter()
            .copied()
            .filter(|&q| self.hist[q].score == ps)
            .collect();
        let half = group.len() / 2;
        let mut cands: Vec<(i64, usize, i32, usize)> = Vec::new();
        for (pos, &q) in rest.iter().enumerate().skip(1) {
            if !self.compatible(p, q) {
                continue;
            }
            let float = ((ps - self.hist[q].score).abs() * 2.0).round() as i64;
            let dist = match group.iter().position(|&g| g == q) {
                Some(gp) if gp >= half => gp - half,
                Some(gp) => group.len() + (half - gp),
                None => pos,
            };
            let (sp, _) = side_pref(&self.hist[p]);
            let (sq, _) = side_pref(&self.hist[q]);
            let clash = (sp != 0 && sp == sq) as i32;
            cands.push((float, dist, clash, pos));
        }
        cands.sort();
        for &(_, _, _, pos) in &cands {
            let q = rest[pos];
            let others: Vec<usize> = rest
                .iter()
                .copied()
                .enumerate()
                .filter(|&(k, _)| k != 0 && k != pos)
                .map(|(_, x)| x)
                .collect();
            if let Some(mut tail) = self.pair(&others) {
                tail.insert(0, (p, q));
                return Some(tail);
            }
            if self.nodes > self.limit {
                return None;
            }
        }
        None
    }
}

/// Orders players by score, rating, then a seeded tie-break key.
fn ranked(ev: &Event, st: &State, seed: u64) -> Vec<usize> {
    let mut rng = Rng::new(seed);
    let keys: Vec<u64> = (0..ev.players.len()).map(|_| rng.next_u64()).collect();
    let mut order: Vec<usize> = (0..ev.players.len()).collect();
    order.sort_by(|&a, &b| {
        st.hist[b]
            .score
            .total_cmp(&st.hist[a].score)
            .then(ev.players[b].rating.total_cmp(&ev.players[a].rating))
            .then(keys[a].cmp(&keys[b]))
    });
    order
}

/// Computes the next round's pairings.
pub fn pair_next(ev: &Event, st: &State, seed: u64, limit: usize) -> Result<NextRound> {
    let n = ev.players.len();
    if n < 2 {
        return Err(invalid("need at least 2 players"));
    }
    let order = ranked(ev, st, seed);
    let mut met = vec![vec![false; n]; n];
    for (i, h) in st.hist.iter().enumerate() {
        for &(o, _) in &h.games {
            met[i][o] = true;
        }
    }
    // Pairings without results still count as meetings.
    for r in &ev.rounds {
        for p in &r.pairings {
            if let (Some(&a), Some(&b)) = (st.index.get(&p.a), st.index.get(&p.b)) {
                met[a][b] = true;
                met[b][a] = true;
            }
        }
    }
    let mut s = Search {
        hist: &st.hist,
        met,
        nodes: 0,
        limit,
    };
    let mut bye = None;
    let mut pairs = None;
    if n % 2 == 1 {
        for &cand in order.iter().rev() {
            if st.hist[cand].byes > 0 {
                continue;
            }
            let rest: Vec<usize> = order.iter().copied().filter(|&x| x != cand).collect();
            if let Some(p) = s.pair(&rest) {
                bye = Some(cand);
                pairs = Some(p);
                break;
            }
        }
    } else {
        pairs = s.pair(&order);
    }
    let pairs = pairs.ok_or_else(|| {
        invalid(format!(
            "no legal pairing exists (searched {} nodes, limit {limit})",
            s.nodes
        ))
    })?;
    let mut boards = Vec::new();
    let mut floats = 0;
    for (k, &(p, q)) in pairs.iter().enumerate() {
        let (sp, ap) = side_pref(&st.hist[p]);
        let (sq, aq) = side_pref(&st.hist[q]);
        let p_gets_a = if ap {
            sp == 1
        } else if aq {
            sq == -1
        } else if sp != sq {
            sp == 1 || sq == -1
        } else if sp == 0 {
            k % 2 == 0
        } else {
            // Same mild preference: the higher-ranked player gets it.
            sp == 1
        };
        let (a, b) = if p_gets_a { (p, q) } else { (q, p) };
        let float = st.hist[p].score != st.hist[q].score;
        floats += float as usize;
        boards.push(Board {
            board: k + 1,
            a: ev.players[a].name.clone(),
            b: ev.players[b].name.clone(),
            a_score: st.hist[a].score,
            b_score: st.hist[b].score,
            float,
        });
    }
    Ok(NextRound {
        round: ev.rounds.len() + 1,
        boards,
        bye: bye.map(|i| ev.players[i].name.clone()),
        floats,
        search_nodes: s.nodes,
    })
}

/// Plays `rounds` more rounds with Elo-based outcomes (draw band `draw`), returning the event.
pub fn simulate(mut ev: Event, rounds: usize, draw: f64, seed: u64, limit: usize) -> Result<Event> {
    let mut rng = Rng::new(seed);
    for r in 0..rounds {
        let st = replay(&ev)?;
        let next = pair_next(&ev, &st, seed.wrapping_add(r as u64), limit)?;
        let rating = |n: &str| ev.players[st.index[n]].rating;
        let mut round_in = RoundIn::default();
        for b in &next.boards {
            let e = elo_expect(rating(&b.a), rating(&b.b));
            let u = rng.next_f64();
            let res = if (u - e).abs() < draw / 2.0 {
                "1/2"
            } else if u < e {
                "1-0"
            } else {
                "0-1"
            };
            round_in.pairings.push(Pairing {
                a: b.a.clone(),
                b: b.b.clone(),
                result: Some(res.into()),
            });
        }
        round_in.byes.extend(next.bye);
        ev.rounds.push(round_in);
    }
    Ok(ev)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(n: usize) -> Event {
        Event {
            players: (0..n)
                .map(|i| Player {
                    name: format!("P{i}"),
                    rating: 2000.0 - i as f64 * 10.0,
                })
                .collect(),
            rounds: vec![],
            bye_points: 1.0,
        }
    }

    #[test]
    fn first_round_is_top_half_vs_bottom_half() {
        let ev = event(8);
        let st = replay(&ev).unwrap();
        let r = pair_next(&ev, &st, 1, 10_000).unwrap();
        let mut got: Vec<(String, String)> = r
            .boards
            .iter()
            .map(|b| {
                let mut v = [b.a.clone(), b.b.clone()];
                v.sort();
                (v[0].clone(), v[1].clone())
            })
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec![
                ("P0".into(), "P4".into()),
                ("P1".into(), "P5".into()),
                ("P2".into(), "P6".into()),
                ("P3".into(), "P7".into())
            ]
        );
    }

    #[test]
    fn simulated_event_has_no_rematches_or_side_streaks() {
        let ev = simulate(event(11), 6, 0.1, 42, 200_000).unwrap();
        let st = replay(&ev).unwrap();
        assert!(st.issues.is_empty(), "{:?}", st.issues);
        let byes: usize = st.hist.iter().map(|h| h.byes).sum();
        assert_eq!(byes, 6);
        let table = standings(&ev, &st);
        assert_eq!(table.len(), 11);
        assert!(table.windows(2).all(|w| w[0].score >= w[1].score));
    }

    #[test]
    fn rematch_detected() {
        let mut ev = event(2);
        for _ in 0..2 {
            ev.rounds.push(RoundIn {
                pairings: vec![Pairing {
                    a: "P0".into(),
                    b: "P1".into(),
                    result: Some("1-0".into()),
                }],
                byes: vec![],
            });
        }
        let st = replay(&ev).unwrap();
        assert!(st.issues.iter().any(|i| i.contains("rematch")));
        assert!(pair_next(&ev, &st, 1, 1000).is_err());
    }
}
