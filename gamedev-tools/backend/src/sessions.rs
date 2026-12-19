//! Session / token lifecycle: a virtual-clock auth server (access + refresh
//! tokens, rotation, reuse detection, revocation lists with cache lag, clock
//! skew between nodes), attack scenarios measuring replay windows, and an
//! auditor for real token event logs.

use crate::common::{invalid, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Policy {
    pub access_ttl_s: i64,
    pub refresh_ttl_s: i64,
    #[serde(default)]
    pub rotate_refresh: bool,
    /// Reuse of an already-rotated refresh token revokes the whole family.
    #[serde(default)]
    pub reuse_detection: bool,
    /// Whether access-token validation consults the revocation list at all.
    #[serde(default)]
    pub check_revocation: bool,
    /// Revocation list replication lag on validating nodes (seconds).
    #[serde(default)]
    pub revocation_cache_s: i64,
    /// Worst clock offset between nodes (seconds).
    #[serde(default)]
    pub max_clock_skew_s: i64,
    /// Leeway applied to exp / nbf checks.
    #[serde(default)]
    pub leeway_s: i64,
    /// Hard cap on session age across refreshes; 0 = unlimited.
    #[serde(default)]
    pub absolute_lifetime_s: i64,
}

impl Policy {
    pub fn validate(&self) -> Result<()> {
        if self.access_ttl_s <= 0
            || self.refresh_ttl_s <= 0
            || self.leeway_s < 0
            || self.max_clock_skew_s < 0
            || self.revocation_cache_s < 0
        {
            return Err(invalid(
                "ttls must be > 0; leeway, skew and cache must be >= 0",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Access,
    Refresh,
}

#[derive(Debug, Clone)]
struct Token {
    kind: Kind,
    family: u64,
    issued: i64,
    expires: i64,
    rotated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Reject {
    Unknown,
    Expired,
    NotYetValid,
    Revoked,
    Reused,
    TooOld,
}

/// Auth server on a virtual clock. `now` is true time; nodes see `now + skew`.
pub struct AuthServer {
    p: Policy,
    tokens: HashMap<u64, Token>,
    family_start: HashMap<u64, i64>,
    revoked_at: HashMap<u64, i64>,
    next: u64,
}

impl AuthServer {
    pub fn new(p: Policy) -> Self {
        AuthServer {
            p,
            tokens: HashMap::new(),
            family_start: HashMap::new(),
            revoked_at: HashMap::new(),
            next: 1,
        }
    }
    fn mint(&mut self, kind: Kind, family: u64, now: i64) -> u64 {
        let ttl = if kind == Kind::Access {
            self.p.access_ttl_s
        } else {
            self.p.refresh_ttl_s
        };
        let id = self.next;
        self.next += 1;
        self.tokens.insert(
            id,
            Token {
                kind,
                family,
                issued: now,
                expires: now + ttl,
                rotated: false,
            },
        );
        id
    }
    pub fn login(&mut self, now: i64) -> (u64, u64) {
        let fam = self.next;
        self.next += 1;
        self.family_start.insert(fam, now);
        (
            self.mint(Kind::Access, fam, now),
            self.mint(Kind::Refresh, fam, now),
        )
    }
    pub fn revoke_family_of(&mut self, token: u64, now: i64) {
        if let Some(t) = self.tokens.get(&token) {
            self.revoked_at.entry(t.family).or_insert(now);
        }
    }
    /// Revoked as seen by a node whose revocation list lags by the cache time.
    fn revoked_visible(&self, family: u64, now: i64, lag: i64) -> bool {
        self.revoked_at
            .get(&family)
            .is_some_and(|&at| now >= at + lag)
    }
    /// Validate an access token on a node with clock offset `skew`.
    pub fn validate(&self, token: u64, now: i64, skew: i64) -> std::result::Result<(), Reject> {
        let t = self
            .tokens
            .get(&token)
            .filter(|t| t.kind == Kind::Access)
            .ok_or(Reject::Unknown)?;
        let local = now + skew;
        if local + self.p.leeway_s < t.issued {
            return Err(Reject::NotYetValid);
        }
        if local - self.p.leeway_s >= t.expires {
            return Err(Reject::Expired);
        }
        if self.p.check_revocation && self.revoked_visible(t.family, now, self.p.revocation_cache_s)
        {
            return Err(Reject::Revoked);
        }
        Ok(())
    }
    /// Refresh on the central auth service (authoritative revocation list).
    pub fn refresh(&mut self, token: u64, now: i64) -> std::result::Result<(u64, u64), Reject> {
        let t = self
            .tokens
            .get(&token)
            .filter(|t| t.kind == Kind::Refresh)
            .cloned()
            .ok_or(Reject::Unknown)?;
        if self.revoked_visible(t.family, now, 0) {
            return Err(Reject::Revoked);
        }
        if now - self.p.leeway_s >= t.expires {
            return Err(Reject::Expired);
        }
        if self.p.absolute_lifetime_s > 0
            && now - self.family_start[&t.family] >= self.p.absolute_lifetime_s
        {
            return Err(Reject::TooOld);
        }
        if t.rotated {
            if self.p.reuse_detection {
                self.revoked_at.entry(t.family).or_insert(now);
                return Err(Reject::Reused);
            }
        } else if self.p.rotate_refresh {
            self.tokens.get_mut(&token).expect("exists").rotated = true;
        }
        let a = self.mint(Kind::Access, t.family, now);
        let r = if self.p.rotate_refresh {
            self.mint(Kind::Refresh, t.family, now)
        } else {
            token
        };
        Ok((a, r))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub scenario: &'static str,
    pub severity: &'static str,
    /// Seconds the attacker (or the bug) keeps working after the defensive event.
    pub window_s: i64,
    pub detail: String,
}

/// Run attack and availability scenarios; windows are measured by probing
/// every virtual second up to `horizon_s`.
pub fn audit(p: &Policy, max_replay_s: i64, horizon_s: i64) -> Result<Vec<Finding>> {
    p.validate()?;
    let mut out = vec![];
    let sev = |w: i64| if w > max_replay_s { "high" } else { "ok" };
    let worst_skew = -p.max_clock_skew_s; // node clock behind: tokens look fresher

    // 1. Stolen access token replayed after logout.
    {
        let mut s = AuthServer::new(p.clone());
        let (a, _) = s.login(0);
        let logout = 10;
        s.revoke_family_of(a, logout);
        let last = (logout..=logout + horizon_s)
            .take_while(|&t| s.validate(a, t, worst_skew).is_ok())
            .last();
        let w = last.map_or(0, |l| l - logout + 1);
        out.push(Finding { scenario: "access-replay-after-logout", severity: sev(w), window_s: w, detail: format!("stolen access token keeps working {w}s after logout (check_revocation={}, cache {}s)", p.check_revocation, p.revocation_cache_s) });
    }
    // 2. Stolen refresh token: legit client rotates first, attacker replays the old one and keeps refreshing.
    {
        let mut s = AuthServer::new(p.clone());
        let (_, r0) = s.login(0);
        let stolen = r0;
        let t_legit = p.access_ttl_s / 2;
        let legit = s.refresh(r0, t_legit).ok();
        let mut attacker = s.refresh(stolen, t_legit + 1).ok();
        let mut last_ok = if attacker.is_some() { t_legit + 1 } else { -1 };
        let mut t = t_legit + 1;
        // Attacker refreshes every half access TTL; legit client keeps its own chain.
        let mut legit_r = legit.map(|x| x.1);
        while let Some((acc, r)) = attacker {
            t += (p.access_ttl_s / 2).max(1);
            if t > horizon_s {
                break;
            }
            if let Some(lr) = legit_r {
                legit_r = s.refresh(lr, t).ok().map(|x| x.1);
            }
            last_ok = t;
            attacker = s.refresh(r, t).ok();
            if attacker.is_none() {
                // Whatever access token the attacker still holds keeps working until it dies.
                let tail = (t..=t + p.access_ttl_s + p.leeway_s + p.max_clock_skew_s)
                    .take_while(|&x| s.validate(acc, x, worst_skew).is_ok())
                    .last();
                last_ok = tail.unwrap_or(last_ok);
            }
        }
        let w = if last_ok < 0 { 0 } else { last_ok - t_legit };
        let capped = if w >= horizon_s - t_legit {
            " (unbounded within horizon)"
        } else {
            ""
        };
        out.push(Finding { scenario: "refresh-token-replay", severity: sev(w), window_s: w, detail: format!("attacker with a copied refresh token keeps a session {w}s after the legit rotation{capped} (rotate={}, reuse_detection={})", p.rotate_refresh, p.reuse_detection) });
    }
    // 3. Expired token accepted by a node whose clock is behind.
    {
        let mut s = AuthServer::new(p.clone());
        let (a, _) = s.login(0);
        let w = (p.access_ttl_s..p.access_ttl_s + horizon_s)
            .take_while(|&t| s.validate(a, t, worst_skew).is_ok())
            .count() as i64;
        out.push(Finding {
            scenario: "expired-token-grace",
            severity: sev(w),
            window_s: w,
            detail: format!(
                "expired access token accepted for {w}s (leeway {}s + skew {}s)",
                p.leeway_s, p.max_clock_skew_s
            ),
        });
    }
    // 4. Fresh token rejected by a node whose clock is ahead... of the issuer (nbf) — availability.
    {
        let mut s = AuthServer::new(p.clone());
        let (a, _) = s.login(100);
        let rejected = s.validate(a, 100, -p.max_clock_skew_s) == Err(Reject::NotYetValid);
        out.push(Finding {
            scenario: "fresh-token-rejected-by-skew",
            severity: if rejected { "medium" } else { "ok" },
            window_s: if rejected {
                p.max_clock_skew_s - p.leeway_s
            } else {
                0
            },
            detail: format!(
                "leeway {}s vs max skew {}s: fresh tokens {} on lagging nodes",
                p.leeway_s,
                p.max_clock_skew_s,
                if rejected { "REJECTED" } else { "accepted" }
            ),
        });
    }
    // 5. Session lifetime under continuous refreshing.
    {
        let mut s = AuthServer::new(p.clone());
        let (_, mut r) = s.login(0);
        let step = (p.refresh_ttl_s / 2).max(1);
        let mut t = 0;
        let hz = if p.absolute_lifetime_s > 0 {
            horizon_s.max(2 * p.absolute_lifetime_s + step)
        } else {
            horizon_s
        };
        let unbounded = loop {
            if t + step > hz {
                break true;
            }
            t += step;
            match s.refresh(r, t) {
                Ok((_, nr)) => r = nr,
                Err(_) => break false,
            }
        };
        out.push(Finding {
            scenario: "session-lifetime",
            severity: if unbounded { "medium" } else { "ok" },
            window_s: t,
            detail: if unbounded { format!("refreshing keeps a session alive past the {hz}s horizon (no absolute lifetime)") } else { format!("refresh refused at session age {t}s (absolute lifetime {}s, refresh ttl {}s)", p.absolute_lifetime_s, p.refresh_ttl_s) },
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------- log audit

/// One line of a token event log produced by a real auth service.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "ev", rename_all = "lowercase")]
pub enum LogEvent {
    Issue {
        t: i64,
        token: String,
        kind: String,
        family: String,
        exp: i64,
    },
    Use {
        t: i64,
        token: String,
        #[serde(default)]
        node_skew: i64,
        accepted: bool,
    },
    Refresh {
        t: i64,
        token: String,
        #[serde(default)]
        new: Vec<String>,
        accepted: bool,
    },
    Revoke {
        t: i64,
        family: String,
    },
}

#[derive(Debug, Clone, Serialize)]
pub struct LogViolation {
    pub line: usize,
    pub token: String,
    pub problem: String,
}

/// Re-check every accepted use/refresh against the policy.
pub fn audit_log(p: &Policy, events: &[LogEvent]) -> Vec<LogViolation> {
    struct T {
        kind: String,
        family: String,
        exp: i64,
        issued: i64,
    }
    let mut tokens: HashMap<&str, T> = HashMap::new();
    let mut revoked: HashMap<&str, i64> = HashMap::new();
    let mut rotated: HashSet<&str> = HashSet::new();
    let mut fam_start: HashMap<&str, i64> = HashMap::new();
    let mut out = vec![];
    for (i, ev) in events.iter().enumerate() {
        let mut flag = |token: &str, problem: String| {
            out.push(LogViolation {
                line: i + 1,
                token: token.to_string(),
                problem,
            })
        };
        match ev {
            LogEvent::Issue {
                t,
                token,
                kind,
                family,
                exp,
            } => {
                fam_start.entry(family.as_str()).or_insert(*t);
                tokens.insert(
                    token,
                    T {
                        kind: kind.clone(),
                        family: family.clone(),
                        exp: *exp,
                        issued: *t,
                    },
                );
            }
            LogEvent::Revoke { t, family } => {
                revoked.entry(family.as_str()).or_insert(*t);
            }
            LogEvent::Use {
                t,
                token,
                node_skew,
                accepted: true,
            } => match tokens.get(token.as_str()) {
                None => flag(token, "accepted unknown token".into()),
                Some(tk) => {
                    if tk.kind != "access" {
                        flag(token, format!("{} token accepted as access token", tk.kind));
                    }
                    if *t + node_skew - p.leeway_s >= tk.exp {
                        flag(
                            token,
                            format!(
                                "accepted {}s after expiry (leeway {}s)",
                                t - tk.exp,
                                p.leeway_s
                            ),
                        );
                    }
                    if let Some(&at) = revoked.get(tk.family.as_str()) {
                        if !p.check_revocation || *t >= at + p.revocation_cache_s {
                            flag(
                                token,
                                format!(
                                    "accepted {}s after family {} was revoked",
                                    t - at,
                                    tk.family
                                ),
                            );
                        }
                    }
                }
            },
            LogEvent::Refresh {
                t,
                token,
                accepted: true,
                ..
            } => match tokens.get(token.as_str()) {
                None => flag(token, "refreshed unknown token".into()),
                Some(tk) => {
                    if tk.kind != "refresh" {
                        flag(token, format!("{} token used to refresh", tk.kind));
                    }
                    if *t - p.leeway_s >= tk.exp {
                        flag(token, "expired refresh token accepted".into());
                    }
                    if revoked.contains_key(tk.family.as_str()) {
                        flag(
                            token,
                            format!("refresh accepted for revoked family {}", tk.family),
                        );
                    }
                    if p.rotate_refresh && !rotated.insert(token.as_str()) {
                        flag(token, "rotated refresh token reused (replay)".into());
                    }
                    let start = fam_start
                        .get(tk.family.as_str())
                        .copied()
                        .unwrap_or(tk.issued);
                    if p.absolute_lifetime_s > 0 && t - start >= p.absolute_lifetime_s {
                        flag(
                            token,
                            format!(
                                "refresh at session age {}s beyond absolute lifetime",
                                t - start
                            ),
                        );
                    }
                }
            },
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strict() -> Policy {
        Policy {
            access_ttl_s: 300,
            refresh_ttl_s: 86_400,
            rotate_refresh: true,
            reuse_detection: true,
            check_revocation: true,
            revocation_cache_s: 5,
            max_clock_skew_s: 10,
            leeway_s: 15,
            absolute_lifetime_s: 7 * 86_400,
        }
    }

    #[test]
    fn strict_policy_has_short_windows() {
        let f = audit(&strict(), 60, 30 * 86_400).unwrap();
        assert!(f.iter().all(|x| x.severity == "ok"), "{f:#?}");
    }

    #[test]
    fn lax_policy_allows_replay() {
        let mut p = strict();
        p.reuse_detection = false;
        p.check_revocation = false;
        let f = audit(&p, 60, 30 * 86_400).unwrap();
        let get = |n: &str| f.iter().find(|x| x.scenario == n).unwrap();
        assert_eq!(get("access-replay-after-logout").severity, "high");
        assert_eq!(get("refresh-token-replay").severity, "high");
    }

    #[test]
    fn reuse_detection_revokes_family() {
        let mut s = AuthServer::new(strict());
        let (_, r) = s.login(0);
        let (a2, _) = s.refresh(r, 10).unwrap();
        assert_eq!(s.refresh(r, 11), Err(Reject::Reused));
        assert_eq!(s.validate(a2, 20, 0), Err(Reject::Revoked));
    }

    #[test]
    fn log_audit_flags_reuse_and_expiry() {
        let log = r#"
{"ev":"issue","t":0,"token":"a1","kind":"access","family":"f","exp":300}
{"ev":"issue","t":0,"token":"r1","kind":"refresh","family":"f","exp":86400}
{"ev":"refresh","t":100,"token":"r1","accepted":true}
{"ev":"refresh","t":200,"token":"r1","accepted":true}
{"ev":"use","t":400,"token":"a1","accepted":true}
"#;
        let ev: Vec<LogEvent> = crate::common::parse_jsonl(log, "t").unwrap();
        let v = audit_log(&strict(), &ev);
        assert_eq!(v.len(), 2, "{v:#?}");
    }
}
