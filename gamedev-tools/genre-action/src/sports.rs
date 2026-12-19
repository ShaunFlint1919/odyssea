//! Sports league simulator.
//!
//! Team ratings (attack, defense) drive Poisson scoring: the expected goals
//! for the home side are `base * attack_home / defense_away * home_advantage`.
//! A double round-robin season is simulated many times from a seed. One
//! season's table and Elo ratings are reported, along with Monte-Carlo
//! championship odds and competitive-balance metrics (Gini of points,
//! Noll-Scully ratio, Herfindahl index of titles).

use crate::common::{gini, stddev, GaError, Result, Rng};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Team {
    pub name: String,
    pub attack: f64,
    pub defense: f64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct League {
    pub name: String,
    #[serde(default = "base")]
    pub base_goals: f64,
    #[serde(default = "home")]
    pub home_advantage: f64,
    #[serde(default = "k")]
    pub elo_k: f64,
    pub teams: Vec<Team>,
}

fn base() -> f64 {
    1.35
}
fn home() -> f64 {
    1.1
}
fn k() -> f64 {
    20.0
}

impl League {
    pub fn validate(&self) -> Result<()> {
        if self.teams.len() < 2 {
            return Err(GaError::Invalid("need at least 2 teams".into()));
        }
        if self
            .teams
            .iter()
            .any(|t| t.attack <= 0.0 || t.defense <= 0.0)
            || self.base_goals <= 0.0
        {
            return Err(GaError::Invalid(
                "ratings and base_goals must be > 0".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Row {
    pub played: u32,
    pub won: u32,
    pub drawn: u32,
    pub lost: u32,
    pub gf: u32,
    pub ga: u32,
    pub points: u32,
}

/// Elo expected score of `a` against `b`.
pub fn elo_expected(a: f64, b: f64) -> f64 {
    1.0 / (1.0 + 10f64.powf((b - a) / 400.0))
}

/// Update two Elo ratings in place given the match result.
pub fn elo_update(ra: &mut f64, rb: &mut f64, ga: u32, gb: u32, k: f64) {
    let score = match ga.cmp(&gb) {
        std::cmp::Ordering::Greater => 1.0,
        std::cmp::Ordering::Equal => 0.5,
        std::cmp::Ordering::Less => 0.0,
    };
    let margin = 1.0 + ((ga as f64 - gb as f64).abs()).ln_1p() * 0.5;
    let delta = k * margin * (score - elo_expected(*ra, *rb));
    *ra += delta;
    *rb -= delta;
}

/// Play one double round-robin season into preallocated buffers.
pub fn play_season(l: &League, rng: &mut Rng, table: &mut [Row], elo: &mut [f64]) {
    table.fill(Row::default());
    elo.fill(1500.0);
    let n = l.teams.len();
    for h in 0..n {
        for a in 0..n {
            if h == a {
                continue;
            }
            let (th, ta) = (&l.teams[h], &l.teams[a]);
            let lh = l.base_goals * th.attack / ta.defense * l.home_advantage;
            let la = l.base_goals * ta.attack / th.defense;
            let (gh, ga) = (rng.poisson(lh), rng.poisson(la));
            for (i, gf, gag) in [(h, gh, ga), (a, ga, gh)] {
                let r = &mut table[i];
                r.played += 1;
                r.gf += gf;
                r.ga += gag;
                match gf.cmp(&gag) {
                    std::cmp::Ordering::Greater => {
                        r.won += 1;
                        r.points += 3
                    }
                    std::cmp::Ordering::Equal => {
                        r.drawn += 1;
                        r.points += 1
                    }
                    std::cmp::Ordering::Less => r.lost += 1,
                }
            }
            let (mut eh, mut ea) = (elo[h], elo[a]);
            elo_update(&mut eh, &mut ea, gh, ga, l.elo_k);
            elo[h] = eh;
            elo[a] = ea;
        }
    }
}

/// Index of the champion: points, then goal difference, then goals for, then index.
pub fn champion(table: &[Row]) -> usize {
    (0..table.len())
        .max_by_key(|&i| {
            let r = &table[i];
            (
                r.points,
                r.gf as i64 - r.ga as i64,
                r.gf,
                std::cmp::Reverse(i),
            )
        })
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize)]
pub struct TeamSummary {
    pub name: String,
    pub sample_row: Row,
    pub sample_elo: f64,
    pub avg_points: f64,
    pub title_odds: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LeagueReport {
    pub league: String,
    pub seed: u64,
    pub seasons: u32,
    pub teams: Vec<TeamSummary>,
    pub points_gini: f64,
    pub noll_scully: f64,
    pub title_hhi: f64,
}

pub fn simulate(l: &League, seed: u64, seasons: u32) -> LeagueReport {
    let n = l.teams.len();
    let mut rng = Rng::new(seed);
    let mut table = vec![Row::default(); n];
    let mut elo = vec![1500.0; n];
    let mut titles = vec![0u32; n];
    let mut pts_sum = vec![0u64; n];
    let mut sample_table = Vec::new();
    let mut sample_elo = Vec::new();
    let mut ns_sum = 0.0;
    let mut gini_sum = 0.0;
    let mut win_pct = vec![0.0; n];
    let mut pts_f = vec![0.0; n];
    let seasons = seasons.max(1);
    for s in 0..seasons {
        play_season(l, &mut rng, &mut table, &mut elo);
        titles[champion(&table)] += 1;
        for i in 0..n {
            pts_sum[i] += table[i].points as u64;
            let r = &table[i];
            win_pct[i] = (r.won as f64 + 0.5 * r.drawn as f64) / r.played as f64;
            pts_f[i] = r.points as f64;
        }
        let games = (2 * (n - 1)) as f64;
        ns_sum += stddev(&win_pct) / (0.5 / games.sqrt());
        gini_sum += gini(&pts_f);
        if s == 0 {
            sample_table = table.clone();
            sample_elo = elo.clone();
        }
    }
    let total = seasons as f64;
    let hhi = titles.iter().map(|&t| (t as f64 / total).powi(2)).sum();
    let mut teams: Vec<TeamSummary> = (0..n)
        .map(|i| TeamSummary {
            name: l.teams[i].name.clone(),
            sample_row: sample_table[i],
            sample_elo: (sample_elo[i] * 10.0).round() / 10.0,
            avg_points: pts_sum[i] as f64 / total,
            title_odds: titles[i] as f64 / total,
        })
        .collect();
    teams.sort_by(|a, b| b.avg_points.total_cmp(&a.avg_points));
    LeagueReport {
        league: l.name.clone(),
        seed,
        seasons,
        teams,
        points_gini: gini_sum / total,
        noll_scully: ns_sum / total,
        title_hhi: hhi,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn league(top: f64) -> League {
        League {
            name: "test".into(),
            base_goals: 1.35,
            home_advantage: 1.1,
            elo_k: 20.0,
            teams: (0..6)
                .map(|i| Team {
                    name: format!("t{i}"),
                    attack: if i == 0 { top } else { 1.0 },
                    defense: if i == 0 { top } else { 1.0 },
                })
                .collect(),
        }
    }

    #[test]
    fn elo_is_zero_sum() {
        let (mut a, mut b) = (1600.0, 1400.0);
        elo_update(&mut a, &mut b, 0, 2, 20.0);
        assert!((a + b - 3000.0).abs() < 1e-9);
        assert!(a < 1600.0);
        assert!((elo_expected(1500.0, 1500.0) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn deterministic_and_balanced() {
        let r1 = simulate(&league(1.0), 5, 200);
        let r2 = simulate(&league(1.0), 5, 200);
        assert_eq!(r1.teams[0].avg_points, r2.teams[0].avg_points);
        let total: f64 = r1.teams.iter().map(|t| t.title_odds).sum();
        assert!((total - 1.0).abs() < 1e-9);
        assert!(r1.teams.iter().all(|t| t.title_odds < 0.4));
    }

    #[test]
    fn superteam_dominates() {
        let r = simulate(&league(2.5), 5, 200);
        assert_eq!(r.teams[0].name, "t0");
        assert!(r.teams[0].title_odds > 0.8);
        assert!(r.title_hhi > 0.6);
    }
}
