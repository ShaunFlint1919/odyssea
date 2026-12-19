//! Leaderboard anomaly detection: robust z-scores (median/MAD) on log-score and
//! score rate, physically impossible score-per-second rates, and sudden jumps
//! between snapshots. Also a seeded generator with planted cheaters.

use crate::common::{mad, median, Error, Result, Rng};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Entry {
    pub player: String,
    pub score: f64,
    pub seconds_played: f64,
    pub prev_score: Option<f64>,
    pub prev_seconds_played: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct DetectParams {
    pub max_rate: f64,
    pub z_threshold: f64,
    pub jump_ratio: f64,
    pub jump_window_secs: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Flag {
    pub player: String,
    pub score: f64,
    pub severity: String,
    pub reasons: Vec<String>,
    pub z_score: f64,
    pub z_rate: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LeaderboardReport {
    pub entries: usize,
    pub median_score: f64,
    pub median_rate: f64,
    pub flagged: Vec<Flag>,
}

impl LeaderboardReport {
    pub fn count(&self, severity: &str) -> usize {
        self.flagged
            .iter()
            .filter(|f| f.severity == severity)
            .count()
    }
}

pub fn parse_csv(text: &str) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || (i == 0 && line.starts_with("player")) {
            continue;
        }
        let cols: Vec<&str> = line.split(',').map(str::trim).collect();
        if cols.len() < 3 {
            return Err(Error::Parse(format!(
                "line {}: need player,score,seconds_played[,prev_score,prev_seconds]",
                i + 1
            )));
        }
        let num = |s: &str| {
            s.parse::<f64>()
                .map_err(|_| Error::Parse(format!("line {}: bad number '{s}'", i + 1)))
        };
        let opt = |k: usize| -> Result<Option<f64>> {
            match cols.get(k) {
                Some(s) if !s.is_empty() => num(s).map(Some),
                _ => Ok(None),
            }
        };
        out.push(Entry {
            player: cols[0].to_string(),
            score: num(cols[1])?,
            seconds_played: num(cols[2])?,
            prev_score: opt(3)?,
            prev_seconds_played: opt(4)?,
        });
    }
    Ok(out)
}

/// Robust z-scores: 0.6745 * (x - median) / MAD, with a mean-abs-dev fallback when MAD = 0.
pub fn robust_z(xs: &[f64]) -> Vec<f64> {
    let m = median(xs);
    let d = mad(xs);
    if d <= 0.0 {
        let mean_ad = xs.iter().map(|x| (x - m).abs()).sum::<f64>() / xs.len().max(1) as f64;
        if mean_ad <= 0.0 {
            return vec![0.0; xs.len()];
        }
        return xs.iter().map(|x| (x - m) / (1.2533 * mean_ad)).collect();
    }
    xs.iter().map(|x| 0.6745 * (x - m) / d).collect()
}

pub fn detect(entries: &[Entry], p: &DetectParams) -> Result<LeaderboardReport> {
    if entries.len() < 5 {
        return Err(Error::Invalid(
            "need at least 5 entries for robust statistics".into(),
        ));
    }
    let rate = |e: &Entry| {
        if e.seconds_played > 0.0 {
            e.score / e.seconds_played
        } else {
            f64::INFINITY
        }
    };
    let logs: Vec<f64> = entries.iter().map(|e| e.score.max(0.0).ln_1p()).collect();
    let rates: Vec<f64> = entries.iter().map(rate).collect();
    let finite_rates: Vec<f64> = rates.iter().copied().filter(|r| r.is_finite()).collect();
    let zs = robust_z(&logs);
    let mr = median(&finite_rates);
    let rate_mad = mad(&finite_rates).max(1e-12);
    let mut flagged = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let mut reasons = Vec::new();
        let mut high = false;
        let z_rate = if rates[i].is_finite() {
            0.6745 * (rates[i] - mr) / rate_mad
        } else {
            f64::INFINITY
        };
        if e.score < 0.0 {
            reasons.push("negative score".to_string());
            high = true;
        }
        if rates[i] > p.max_rate {
            reasons.push(format!(
                "score rate {:.2}/s exceeds the possible max {}/s",
                rates[i], p.max_rate
            ));
            high = true;
        }
        if let (Some(ps), Some(pt)) = (e.prev_score, e.prev_seconds_played) {
            let (ds, dt) = (e.score - ps, e.seconds_played - pt);
            if dt < 0.0 {
                reasons.push("seconds_played decreased between snapshots".into());
                high = true;
            } else if ds > 0.0 && (dt == 0.0 || ds / dt > p.max_rate) {
                reasons.push(format!("gained {ds:.0} in {dt:.0}s (> {}/s)", p.max_rate));
                high = true;
            } else if ps > 0.0 && e.score / ps > p.jump_ratio && dt < p.jump_window_secs {
                reasons.push(format!("score x{:.1} within {dt:.0}s", e.score / ps));
            }
        }
        if zs[i] > p.z_threshold {
            reasons.push(format!("robust z(log score) = {:.1}", zs[i]));
        }
        if z_rate > p.z_threshold {
            reasons.push(format!("robust z(rate) = {z_rate:.1}"));
        }
        if !reasons.is_empty() {
            flagged.push(Flag {
                player: e.player.clone(),
                score: e.score,
                severity: if high { "high" } else { "medium" }.into(),
                reasons,
                z_score: zs[i],
                z_rate,
            });
        }
    }
    flagged.sort_by(|a, b| {
        (b.severity == "high")
            .cmp(&(a.severity == "high"))
            .then(b.score.total_cmp(&a.score))
    });
    let scores: Vec<f64> = entries.iter().map(|e| e.score).collect();
    Ok(LeaderboardReport {
        entries: entries.len(),
        median_score: median(&scores),
        median_rate: mr,
        flagged,
    })
}

/// Seeded leaderboard with `cheaters` planted anomalies (rate, jump, outlier in turn).
pub fn generate(players: usize, cheaters: usize, seed: u64) -> String {
    let mut rng = Rng::new(seed);
    let mut out = String::from("player,score,seconds_played,prev_score,prev_seconds_played\n");
    for i in 0..players {
        let skill = (0.3 * rng.normal()).exp() * 5.0; // points per second, median 5
        let secs = 3600.0 + rng.exp(20_000.0);
        let prev_secs = secs * (0.6 + 0.3 * rng.f64());
        let mut score = (skill * secs).round();
        let mut prev = (skill * prev_secs).round();
        let mut name = format!("p{i:05}");
        if i < cheaters {
            name = format!("x{i:05}");
            match i % 3 {
                0 => score = (secs * 80.0).round(),          // impossible rate
                1 => prev = (score / 12.0).round(),          // sudden jump
                _ => score = (score * 9.0).min(secs * 45.0), // extreme but possible
            }
        }
        out.push_str(&format!("{name},{score},{secs:.0},{prev},{prev_secs:.0}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> DetectParams {
        DetectParams {
            max_rate: 50.0,
            z_threshold: 3.5,
            jump_ratio: 5.0,
            jump_window_secs: 86_400.0,
        }
    }

    #[test]
    fn clean_board_has_no_high_flags() {
        let entries = parse_csv(&generate(300, 0, 4)).unwrap();
        let r = detect(&entries, &params()).unwrap();
        assert_eq!(r.count("high"), 0);
        assert!(r.flagged.len() < 6, "{}", r.flagged.len());
    }

    #[test]
    fn planted_cheaters_are_flagged() {
        let entries = parse_csv(&generate(300, 6, 4)).unwrap();
        let r = detect(&entries, &params()).unwrap();
        let caught = r
            .flagged
            .iter()
            .filter(|f| f.player.starts_with('x'))
            .count();
        assert_eq!(caught, 6, "{:?}", r.flagged);
        assert!(r.count("high") >= 4);
    }

    #[test]
    fn robust_z_ignores_single_outlier() {
        let z = robust_z(&[10.0, 11.0, 9.0, 10.5, 9.5, 1000.0]);
        assert!(z[5] > 100.0 && z[0].abs() < 1.0);
        assert!(parse_csv("player,score\nbad").is_err());
    }
}
