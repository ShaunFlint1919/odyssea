//! Fighting-game frame data analyzer.
//!
//! Conventions: `startup` is the frame number of the first active frame (a 5f
//! move hits on frame 5). Advantage is measured as if the move connects on its
//! first active frame: `blockstun - (active - 1) - recovery`. A cancelled move
//! skips its recovery. Punishes are computed against the defender's move list
//! (the same character by default, i.e. a mirror match).

use crate::common::{GaError, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Move {
    pub name: String,
    pub startup: u32,
    pub active: u32,
    pub recovery: u32,
    #[serde(default)]
    pub hitstun: u32,
    #[serde(default)]
    pub blockstun: u32,
    #[serde(default)]
    pub damage: u32,
    /// Designer intent: this move should not be punishable on block.
    #[serde(default)]
    pub safe: Option<bool>,
    /// Moves that cannot be used as punishers (e.g. charge or install moves).
    #[serde(default = "yes")]
    pub punisher: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct StringDef {
    pub name: String,
    pub moves: Vec<String>,
    /// Cancel each move into the next (skips recovery).
    #[serde(default)]
    pub cancel: bool,
    /// Designer intent: "blockstring" (no gaps), "frametrap" or "any".
    #[serde(default = "any")]
    pub expect: String,
}

fn any() -> String {
    "any".into()
}

#[derive(Debug, Clone, Deserialize)]
pub struct Character {
    pub name: String,
    pub moves: Vec<Move>,
    #[serde(default)]
    pub strings: Vec<StringDef>,
}

impl Character {
    pub fn validate(&self) -> Result<()> {
        if self.moves.is_empty() {
            return Err(GaError::Invalid("character has no moves".into()));
        }
        for m in &self.moves {
            if m.startup == 0 || m.active == 0 {
                return Err(GaError::Invalid(format!(
                    "{}: startup and active must be >= 1",
                    m.name
                )));
            }
        }
        for s in &self.strings {
            for n in &s.moves {
                if self.get(n).is_none() {
                    return Err(GaError::Invalid(format!(
                        "string {} uses unknown move {n}",
                        s.name
                    )));
                }
            }
            if !["blockstring", "frametrap", "any"].contains(&s.expect.as_str()) {
                return Err(GaError::Invalid(format!(
                    "string {}: bad expect {}",
                    s.name, s.expect
                )));
            }
        }
        Ok(())
    }
    pub fn get(&self, n: &str) -> Option<&Move> {
        self.moves.iter().find(|m| m.name == n)
    }
}

pub fn on_block(m: &Move) -> i64 {
    m.blockstun as i64 - (m.active as i64 - 1) - m.recovery as i64
}
pub fn on_hit(m: &Move) -> i64 {
    m.hitstun as i64 - (m.active as i64 - 1) - m.recovery as i64
}
pub fn total_frames(m: &Move) -> u32 {
    m.startup + m.active - 1 + m.recovery
}

#[derive(Debug, Clone, Serialize)]
pub struct MoveRow {
    pub name: String,
    pub startup: u32,
    pub total: u32,
    pub on_hit: i64,
    pub on_block: i64,
    pub punishable: bool,
    pub fastest_punish: Option<String>,
    pub best_punish: Option<(String, u32)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Gap {
    pub after: String,
    pub before: String,
    pub advantage: i64,
    pub gap: i64,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct StringReport {
    pub name: String,
    pub expect: String,
    pub gaps: Vec<Gap>,
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FrameReport {
    pub character: String,
    pub fastest_defender_startup: u32,
    pub moves: Vec<MoveRow>,
    pub strings: Vec<StringReport>,
    pub violations: Vec<String>,
}

/// Classify a gap between two blocked hits given the defender's fastest move.
pub fn classify_gap(gap: i64, fastest: u32) -> &'static str {
    if gap <= 0 {
        "blockstring"
    } else if gap < fastest as i64 {
        "frametrap"
    } else {
        "interruptible"
    }
}

pub fn analyze(att: &Character, def: &Character, max_unsafe: Option<i64>) -> FrameReport {
    let punishers: Vec<&Move> = def.moves.iter().filter(|m| m.punisher).collect();
    let fastest = punishers
        .iter()
        .map(|m| m.startup)
        .min()
        .unwrap_or(u32::MAX);
    let mut violations = Vec::new();
    let mut rows = Vec::new();
    for m in &att.moves {
        let ob = on_block(m);
        // A defender move punishes if it hits before the attacker recovers.
        let window = -ob;
        let fitting: Vec<&&Move> = punishers
            .iter()
            .filter(|p| (p.startup as i64) <= window)
            .collect();
        let fastest_p = fitting
            .iter()
            .min_by_key(|p| (p.startup, p.name.as_str()))
            .map(|p| p.name.clone());
        let best_p = fitting
            .iter()
            .max_by_key(|p| (p.damage, std::cmp::Reverse(p.startup)))
            .map(|p| (p.name.clone(), p.damage));
        let punishable = fastest_p.is_some();
        if m.safe == Some(true) && punishable {
            violations.push(format!(
                "{} is marked safe but is {ob} on block (punished by {})",
                m.name,
                fastest_p.clone().unwrap_or_default()
            ));
        }
        if m.safe == Some(false) && !punishable {
            violations.push(format!(
                "{} is marked unsafe but nothing punishes it ({ob} on block)",
                m.name
            ));
        }
        if let Some(limit) = max_unsafe {
            if ob < -limit {
                violations.push(format!(
                    "{} is {ob} on block, beyond the -{limit} limit",
                    m.name
                ));
            }
        }
        rows.push(MoveRow {
            name: m.name.clone(),
            startup: m.startup,
            total: total_frames(m),
            on_hit: on_hit(m),
            on_block: ob,
            punishable,
            fastest_punish: fastest_p,
            best_punish: best_p,
        });
    }
    let mut strings = Vec::new();
    for s in &att.strings {
        let mut gaps = Vec::new();
        for pair in s.moves.windows(2) {
            let (a, b) = (att.get(&pair[0]), att.get(&pair[1]));
            let (Some(a), Some(b)) = (a, b) else { continue };
            let adv = if s.cancel {
                a.blockstun as i64 - (a.active as i64 - 1)
            } else {
                on_block(a)
            };
            let gap = b.startup as i64 - (adv + 1);
            gaps.push(Gap {
                after: a.name.clone(),
                before: b.name.clone(),
                advantage: adv,
                gap,
                kind: classify_gap(gap, fastest).into(),
            });
        }
        let ok = match s.expect.as_str() {
            "blockstring" => gaps.iter().all(|g| g.kind == "blockstring"),
            "frametrap" => {
                gaps.iter().all(|g| g.kind != "interruptible")
                    && gaps.iter().any(|g| g.kind == "frametrap")
            }
            _ => true,
        };
        if !ok {
            violations.push(format!(
                "string {} expected {} but has gaps {:?}",
                s.name,
                s.expect,
                gaps.iter().map(|g| g.gap).collect::<Vec<_>>()
            ));
        }
        strings.push(StringReport {
            name: s.name.clone(),
            expect: s.expect.clone(),
            gaps,
            ok,
        });
    }
    FrameReport {
        character: att.name.clone(),
        fastest_defender_startup: fastest,
        moves: rows,
        strings,
        violations,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mv(name: &str, s: u32, a: u32, r: u32, bs: u32, dmg: u32) -> Move {
        Move {
            name: name.into(),
            startup: s,
            active: a,
            recovery: r,
            hitstun: bs + 4,
            blockstun: bs,
            damage: dmg,
            safe: None,
            punisher: true,
        }
    }

    fn ch() -> Character {
        Character {
            name: "test".into(),
            moves: vec![
                mv("jab", 4, 2, 7, 9, 20),
                mv("sweep", 8, 3, 20, 12, 90),
                mv("lunge", 12, 4, 30, 14, 140),
            ],
            strings: vec![StringDef {
                name: "jj".into(),
                moves: vec!["jab".into(), "jab".into()],
                cancel: false,
                expect: "blockstring".into(),
            }],
        }
    }

    #[test]
    fn advantage_math() {
        let c = ch();
        assert_eq!(on_block(&c.moves[0]), 9 - 1 - 7);
        assert_eq!(on_block(&c.moves[1]), 12 - 2 - 20);
        assert_eq!(total_frames(&c.moves[2]), 12 + 3 + 30);
    }

    #[test]
    fn punish_table() {
        let c = ch();
        let r = analyze(&c, &c, None);
        assert!(!r.moves[0].punishable);
        // sweep is -10: jab (4) and sweep (8) punish; sweep does more damage.
        assert_eq!(r.moves[1].fastest_punish.as_deref(), Some("jab"));
        assert_eq!(r.moves[1].best_punish.as_ref().unwrap().0, "sweep");
    }

    #[test]
    fn string_gaps() {
        let c = ch();
        let r = analyze(&c, &c, None);
        // jab +1 on block, next jab hits on frame 4: gap = 4 - 2 = 2 < 4 -> frametrap
        assert_eq!(r.strings[0].gaps[0].kind, "frametrap");
        assert!(!r.strings[0].ok);
        assert_eq!(classify_gap(0, 4), "blockstring");
        assert_eq!(classify_gap(5, 4), "interruptible");
    }
}
