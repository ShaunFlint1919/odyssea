//! Card cost-vs-power regression.
//!
//! Fits `cost ≈ b0 + w_atk·attack + w_hp·health + Σ w_k·keyword_k` with
//! ridge-stabilised, Huber-robust (IRLS) least squares, then flags cards whose actual cost
//! deviates from the predicted cost by more than a tolerance.

use crate::common::{GsError, GsResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Deserialize)]
pub struct CardSet {
    #[serde(default = "default_tol")]
    pub tolerance: f64,
    #[serde(default = "default_ridge")]
    pub ridge: f64,
    pub cards: Vec<Card>,
}

fn default_tol() -> f64 {
    1.0
}
fn default_ridge() -> f64 {
    1e-6
}

#[derive(Debug, Clone, Deserialize)]
pub struct Card {
    pub name: String,
    pub cost: f64,
    #[serde(default)]
    pub attack: f64,
    #[serde(default)]
    pub health: f64,
    #[serde(default)]
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CardFit {
    pub name: String,
    pub cost: f64,
    pub predicted: f64,
    pub residual: f64,
    /// "under-costed" (too strong), "over-costed" (too weak) or "ok".
    pub verdict: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BalanceReport {
    pub intercept: f64,
    pub weights: Vec<(String, f64)>,
    pub r_squared: f64,
    pub rmse: f64,
    pub tolerance: f64,
    pub cards: Vec<CardFit>,
    pub flagged: usize,
    pub pass: bool,
}

/// Solve the dense system `a · x = b` with partial-pivot Gaussian elimination.
pub fn solve(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> GsResult<Vec<f64>> {
    let n = b.len();
    for col in 0..n {
        let piv = (col..n)
            .max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))
            .unwrap_or(col);
        if a[piv][col].abs() < 1e-12 {
            return Err(GsError::Invalid(
                "singular system: features are collinear; add cards or raise ridge".into(),
            ));
        }
        a.swap(col, piv);
        b.swap(col, piv);
        for row in col + 1..n {
            let f = a[row][col] / a[col][col];
            if f == 0.0 {
                continue;
            }
            let (top, bottom) = a.split_at_mut(row);
            for (dst, src) in bottom[0][col..n].iter_mut().zip(&top[col][col..n]) {
                *dst -= f * src;
            }
            b[row] -= f * b[col];
        }
    }
    let mut x = vec![0.0; n];
    for row in (0..n).rev() {
        let s: f64 = (row + 1..n).map(|k| a[row][k] * x[k]).sum();
        x[row] = (b[row] - s) / a[row][row];
    }
    Ok(x)
}

/// Weighted least squares with an L2 penalty (not applied to the intercept,
/// column 0). `weights` of `None` means ordinary least squares.
pub fn least_squares(
    rows: &[Vec<f64>],
    y: &[f64],
    weights: Option<&[f64]>,
    ridge: f64,
) -> GsResult<Vec<f64>> {
    let p = rows.first().map(|r| r.len()).unwrap_or(0);
    let mut ata = vec![vec![0.0; p]; p];
    let mut aty = vec![0.0; p];
    for (k, (r, &t)) in rows.iter().zip(y).enumerate() {
        let wt = weights.map(|w| w[k]).unwrap_or(1.0);
        for i in 0..p {
            aty[i] += wt * r[i] * t;
            for j in 0..p {
                ata[i][j] += wt * r[i] * r[j];
            }
        }
    }
    for (i, row) in ata.iter_mut().enumerate().skip(1) {
        row[i] += ridge;
    }
    solve(ata, aty)
}

/// Huber IRLS: residuals beyond `c` are down-weighted so a single broken
/// card cannot drag the whole cost curve (and flag innocent cards).
pub fn robust_fit(rows: &[Vec<f64>], y: &[f64], c: f64, ridge: f64) -> GsResult<Vec<f64>> {
    let c = c.max(1e-6);
    let mut w = least_squares(rows, y, None, ridge)?;
    let mut weights = vec![1.0; y.len()];
    for _ in 0..25 {
        for (k, (r, &t)) in rows.iter().zip(y).enumerate() {
            let pred: f64 = r.iter().zip(&w).map(|(a, b)| a * b).sum();
            let res = (t - pred).abs();
            weights[k] = if res <= c { 1.0 } else { c / res };
        }
        w = least_squares(rows, y, Some(&weights), ridge)?;
    }
    Ok(w)
}

pub fn analyze(set: &CardSet) -> GsResult<BalanceReport> {
    let keywords: Vec<String> = set
        .cards
        .iter()
        .flat_map(|c| c.keywords.iter().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut names = vec!["attack".to_string(), "health".to_string()];
    names.extend(keywords.iter().map(|k| format!("kw:{k}")));
    let p = names.len() + 1;
    if set.cards.len() < p {
        return Err(GsError::Invalid(format!(
            "{} cards cannot fit {} parameters; add more cards",
            set.cards.len(),
            p
        )));
    }
    let rows: Vec<Vec<f64>> = set
        .cards
        .iter()
        .map(|c| {
            let mut r = vec![1.0, c.attack, c.health];
            r.extend(
                keywords
                    .iter()
                    .map(|k| if c.keywords.contains(k) { 1.0 } else { 0.0 }),
            );
            r
        })
        .collect();
    let y: Vec<f64> = set.cards.iter().map(|c| c.cost).collect();
    let w = robust_fit(&rows, &y, set.tolerance, set.ridge)?;

    let mean_y = y.iter().sum::<f64>() / y.len() as f64;
    let (mut ss_res, mut ss_tot) = (0.0, 0.0);
    let mut cards = Vec::new();
    for (c, r) in set.cards.iter().zip(&rows) {
        let pred: f64 = r.iter().zip(&w).map(|(a, b)| a * b).sum();
        let resid = c.cost - pred;
        ss_res += resid * resid;
        ss_tot += (c.cost - mean_y) * (c.cost - mean_y);
        let verdict = if resid < -set.tolerance {
            "under-costed"
        } else if resid > set.tolerance {
            "over-costed"
        } else {
            "ok"
        };
        cards.push(CardFit {
            name: c.name.clone(),
            cost: c.cost,
            predicted: pred,
            residual: resid,
            verdict: verdict.into(),
        });
    }
    let flagged = cards.iter().filter(|c| c.verdict != "ok").count();
    Ok(BalanceReport {
        intercept: w[0],
        weights: names.into_iter().zip(w[1..].iter().copied()).collect(),
        r_squared: if ss_tot > 0.0 {
            1.0 - ss_res / ss_tot
        } else {
            1.0
        },
        rmse: (ss_res / y.len() as f64).sqrt(),
        tolerance: set.tolerance,
        cards,
        flagged,
        pass: flagged == 0,
    })
}

pub fn render(r: &BalanceReport) -> String {
    let mut s = format!(
        "fit: R^2 = {:.3}, RMSE = {:.3}, intercept {:+.3}\nvalues:\n",
        r.r_squared, r.rmse, r.intercept
    );
    for (n, v) in &r.weights {
        s += &format!("  {n:<16} {v:+.3}\n");
    }
    s += "cards (cost / predicted / residual):\n";
    for c in &r.cards {
        s += &format!(
            "  {:<20} {:>5.1} {:>6.2} {:>+6.2}  {}\n",
            c.name, c.cost, c.predicted, c.residual, c.verdict
        );
    }
    s += &format!(
        "{} card(s) outside ±{:.2}\nRESULT: {}\n",
        r.flagged,
        r.tolerance,
        if r.pass { "pass" } else { "fail" }
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(name: &str, atk: f64, hp: f64, kws: &[&str], cost: f64) -> Card {
        Card {
            name: name.into(),
            cost,
            attack: atk,
            health: hp,
            keywords: kws.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn recovers_exact_linear_weights() {
        // cost = 0.5 + 0.5 atk + 0.25 hp + 1.0 [swift]
        let f = |a: f64, h: f64, s: bool| 0.5 + 0.5 * a + 0.25 * h + if s { 1.0 } else { 0.0 };
        let cards = vec![
            card("a", 1.0, 2.0, &[], f(1.0, 2.0, false)),
            card("b", 2.0, 2.0, &["swift"], f(2.0, 2.0, true)),
            card("c", 3.0, 5.0, &[], f(3.0, 5.0, false)),
            card("d", 4.0, 1.0, &["swift"], f(4.0, 1.0, true)),
            card("e", 5.0, 6.0, &[], f(5.0, 6.0, false)),
        ];
        let r = analyze(&CardSet {
            tolerance: 0.1,
            ridge: 0.0,
            cards,
        })
        .unwrap();
        assert!((r.intercept - 0.5).abs() < 1e-6);
        assert!((r.weights[0].1 - 0.5).abs() < 1e-6);
        assert!((r.weights[2].1 - 1.0).abs() < 1e-6);
        assert!(r.pass);
    }

    #[test]
    fn flags_an_undercosted_card() {
        let mut cards: Vec<Card> = (1..=8)
            .map(|n: usize| {
                let i = n as f64;
                card(&format!("c{i}"), i, ((n * 3) % 5) as f64 + 1.0, &[], i)
            })
            .collect();
        cards.push(card("bargain", 7.0, 8.0, &[], 2.0));
        let r = analyze(&CardSet {
            tolerance: 1.0,
            ridge: 1e-6,
            cards,
        })
        .unwrap();
        assert!(!r.pass);
        let b = r.cards.iter().find(|c| c.name == "bargain").unwrap();
        assert_eq!(b.verdict, "under-costed");
    }

    #[test]
    fn too_few_cards_is_an_error() {
        let r = analyze(&CardSet {
            tolerance: 1.0,
            ridge: 0.0,
            cards: vec![card("x", 1.0, 1.0, &[], 1.0)],
        });
        assert!(r.is_err());
    }
}
