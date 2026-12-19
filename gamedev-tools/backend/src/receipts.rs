//! Store receipt ↔ grant reconciliation: joins platform purchase receipts with
//! the game's grant ledger and flags lost purchases, unbacked grants, receipt
//! replays across accounts, product/price mismatches, sandbox receipts in
//! production and refunds whose grants were never revoked.

use crate::common::FastMap;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Receipt {
    pub transaction_id: String,
    pub platform: String,
    pub product: String,
    pub price: f64,
    pub currency: String,
    /// Unix seconds.
    pub purchased_at: i64,
    #[serde(default)]
    pub refunded_at: Option<i64>,
    #[serde(default)]
    pub sandbox: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Grant {
    pub transaction_id: String,
    pub player: String,
    pub product: String,
    pub granted_at: i64,
    #[serde(default)]
    pub revoked_at: Option<i64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Product {
    /// Allowed price per currency (exact list price).
    pub prices: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Catalog {
    #[serde(default)]
    pub production: bool,
    /// Max seconds between purchase and grant before it counts as late.
    #[serde(default = "d300")]
    pub grant_deadline_s: i64,
    /// Max seconds between refund and revocation.
    #[serde(default = "d86400")]
    pub revoke_deadline_s: i64,
    /// Relative tolerance on price (taxes / rounding).
    #[serde(default = "d001")]
    pub price_tolerance: f64,
    pub products: BTreeMap<String, Product>,
}

fn d300() -> i64 {
    300
}
fn d86400() -> i64 {
    86_400
}
fn d001() -> f64 {
    0.01
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Issue {
    /// Paid receipt with no grant: the player paid and got nothing.
    LostPurchase,
    /// Grant with no receipt behind it.
    UnbackedGrant,
    /// One transaction granted more than once (possibly to several accounts).
    ReceiptReplay,
    ProductMismatch,
    UnknownProduct,
    PriceMismatch,
    SandboxInProduction,
    DuplicateReceipt,
    LateGrant,
    RefundNotRevoked,
}

impl Issue {
    pub fn severity(&self) -> &'static str {
        match self {
            Issue::LostPurchase
            | Issue::UnbackedGrant
            | Issue::ReceiptReplay
            | Issue::SandboxInProduction
            | Issue::RefundNotRevoked => "high",
            Issue::ProductMismatch
            | Issue::UnknownProduct
            | Issue::PriceMismatch
            | Issue::DuplicateReceipt => "medium",
            Issue::LateGrant => "low",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub issue: Issue,
    pub transaction_id: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub receipts: usize,
    pub grants: usize,
    pub revenue: BTreeMap<String, f64>,
    pub refunded: BTreeMap<String, f64>,
    pub counts: BTreeMap<String, usize>,
    pub findings: Vec<Finding>,
}

impl Report {
    pub fn count(&self, min_severity: &str) -> usize {
        let rank = |s: &str| match s {
            "high" => 3,
            "medium" => 2,
            _ => 1,
        };
        self.findings
            .iter()
            .filter(|f| rank(f.issue.severity()) >= rank(min_severity))
            .count()
    }
}

/// Reconcile receipts against grants. `now` is the audit time (unix seconds).
pub fn reconcile(cat: &Catalog, receipts: &[Receipt], grants: &[Grant], now: i64) -> Report {
    let mut findings = vec![];
    let mut add = |issue: Issue, tx: &str, detail: String| {
        findings.push(Finding {
            issue,
            transaction_id: tx.to_string(),
            detail,
        })
    };
    let mut by_tx: FastMap<&str, &Receipt> = FastMap::default();
    let (mut revenue, mut refunded) = (BTreeMap::new(), BTreeMap::new());
    for r in receipts {
        if by_tx.insert(&r.transaction_id, r).is_some() {
            add(
                Issue::DuplicateReceipt,
                &r.transaction_id,
                "receipt submitted more than once".into(),
            );
            continue;
        }
        if r.sandbox && cat.production {
            add(
                Issue::SandboxInProduction,
                &r.transaction_id,
                format!("sandbox {} receipt accepted in production", r.platform),
            );
        }
        match cat.products.get(&r.product) {
            None => add(
                Issue::UnknownProduct,
                &r.transaction_id,
                format!("product {} not in catalog", r.product),
            ),
            Some(p) => match p.prices.get(&r.currency) {
                None => add(
                    Issue::PriceMismatch,
                    &r.transaction_id,
                    format!("{} has no {} price", r.product, r.currency),
                ),
                Some(&list) if (r.price - list).abs() > cat.price_tolerance * list.max(1e-9) => {
                    add(
                        Issue::PriceMismatch,
                        &r.transaction_id,
                        format!(
                            "{} paid {:.2} {} vs list {:.2}",
                            r.product, r.price, r.currency, list
                        ),
                    )
                }
                _ => {}
            },
        }
        if !r.sandbox {
            *revenue.entry(r.currency.clone()).or_insert(0.0) += r.price;
            if r.refunded_at.is_some() {
                *refunded.entry(r.currency.clone()).or_insert(0.0) += r.price;
            }
        }
    }
    let mut grants_by_tx: FastMap<&str, Vec<&Grant>> = FastMap::default();
    for g in grants {
        grants_by_tx.entry(&g.transaction_id).or_default().push(g);
    }
    for g in grants {
        let Some(r) = by_tx.get(g.transaction_id.as_str()) else {
            add(
                Issue::UnbackedGrant,
                &g.transaction_id,
                format!("{} granted {} without a receipt", g.player, g.product),
            );
            continue;
        };
        if g.product != r.product {
            add(
                Issue::ProductMismatch,
                &g.transaction_id,
                format!("receipt for {} but granted {}", r.product, g.product),
            );
        }
        if g.granted_at - r.purchased_at > cat.grant_deadline_s {
            add(
                Issue::LateGrant,
                &g.transaction_id,
                format!("granted {}s after purchase", g.granted_at - r.purchased_at),
            );
        }
        if let Some(rf) = r.refunded_at {
            let revoked_in_time = g
                .revoked_at
                .is_some_and(|v| v - rf <= cat.revoke_deadline_s);
            if !revoked_in_time && now - rf > cat.revoke_deadline_s {
                add(
                    Issue::RefundNotRevoked,
                    &g.transaction_id,
                    format!(
                        "refunded {}s ago, grant to {} still active",
                        now - rf,
                        g.player
                    ),
                );
            }
        }
    }
    let mut txs: Vec<&&str> = grants_by_tx.keys().collect();
    txs.sort();
    for tx in txs {
        let gs = &grants_by_tx[*tx];
        if gs.len() > 1 && by_tx.contains_key(*tx) {
            let mut players: Vec<&str> = gs.iter().map(|g| g.player.as_str()).collect();
            players.sort_unstable();
            players.dedup();
            add(
                Issue::ReceiptReplay,
                tx,
                format!("granted {} times to {}", gs.len(), players.join(",")),
            );
        }
    }
    for r in receipts {
        if !r.sandbox
            && r.refunded_at.is_none()
            && !grants_by_tx.contains_key(r.transaction_id.as_str())
            && now - r.purchased_at > cat.grant_deadline_s
        {
            add(
                Issue::LostPurchase,
                &r.transaction_id,
                format!(
                    "paid {:.2} {} for {} but nothing was granted",
                    r.price, r.currency, r.product
                ),
            );
        }
    }
    findings.sort_by(|a, b| {
        a.issue
            .cmp(&b.issue)
            .then_with(|| a.transaction_id.cmp(&b.transaction_id))
    });
    let mut counts = BTreeMap::new();
    for f in &findings {
        *counts
            .entry(
                serde_json::to_value(&f.issue)
                    .ok()
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default(),
            )
            .or_insert(0) += 1;
    }
    Report {
        receipts: receipts.len(),
        grants: grants.len(),
        revenue,
        refunded,
        counts,
        findings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cat() -> Catalog {
        toml::from_str(
            r#"
            production = true
            [products.gems_100]
            prices = { USD = 0.99, EUR = 0.99 }
            "#,
        )
        .unwrap()
    }

    fn rc(tx: &str, price: f64) -> Receipt {
        Receipt {
            transaction_id: tx.into(),
            platform: "ios".into(),
            product: "gems_100".into(),
            price,
            currency: "USD".into(),
            purchased_at: 0,
            refunded_at: None,
            sandbox: false,
        }
    }

    fn gr(tx: &str, player: &str) -> Grant {
        Grant {
            transaction_id: tx.into(),
            player: player.into(),
            product: "gems_100".into(),
            granted_at: 5,
            revoked_at: None,
        }
    }

    #[test]
    fn clean_ledger_has_no_findings() {
        let r = reconcile(
            &cat(),
            &[rc("a", 0.99), rc("b", 0.99)],
            &[gr("a", "p1"), gr("b", "p2")],
            1000,
        );
        assert!(r.findings.is_empty(), "{:?}", r.findings);
        assert!((r.revenue["USD"] - 1.98).abs() < 1e-9);
    }

    #[test]
    fn fraud_patterns_are_flagged() {
        let mut refunded = rc("c", 0.99);
        refunded.refunded_at = Some(100);
        let mut sandbox = rc("d", 0.99);
        sandbox.sandbox = true;
        let receipts = [
            rc("a", 0.99),
            rc("b", 0.10),
            refunded,
            sandbox,
            rc("lost", 0.99),
        ];
        let grants = [
            gr("a", "p1"),
            gr("a", "p2"),
            gr("b", "p3"),
            gr("c", "p4"),
            gr("d", "p5"),
            gr("ghost", "p6"),
        ];
        let r = reconcile(&cat(), &receipts, &grants, 200_000);
        let has = |i: Issue| r.findings.iter().any(|f| f.issue == i);
        for i in [
            Issue::ReceiptReplay,
            Issue::PriceMismatch,
            Issue::RefundNotRevoked,
            Issue::SandboxInProduction,
            Issue::LostPurchase,
            Issue::UnbackedGrant,
        ] {
            assert!(has(i.clone()), "missing {i:?}: {:#?}", r.findings);
        }
        assert!(r.count("high") >= 5);
    }
}
