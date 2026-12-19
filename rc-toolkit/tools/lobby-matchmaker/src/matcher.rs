//! Pure skill-bucket matcher: no I/O, explicit clock, deterministic ordering.

use rc_core::VehicleClass;
use rc_proto::lobby::GameMode;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct MatchConfig {
    pub room_min: usize,
    pub room_max: usize,
    /// Initial rating window (± points).
    pub base_window: u32,
    /// Window growth per second waited.
    pub widen_per_sec: u32,
    pub max_window: u32,
    /// After this wait, start a room with fewer than `room_max` players.
    pub fill_wait_ms: u64,
    pub ready_timeout_ms: u64,
    pub countdown_ms: u64,
    pub reconnect_grace_ms: u64,
    /// Game server instances assigned round-robin.
    pub instances: Vec<String>,
}

impl Default for MatchConfig {
    fn default() -> Self {
        MatchConfig {
            room_min: 2,
            room_max: 6,
            base_window: 100,
            widen_per_sec: 30,
            max_window: 600,
            fill_wait_ms: 8_000,
            ready_timeout_ms: 15_000,
            countdown_ms: 5_000,
            reconnect_grace_ms: 15_000,
            instances: vec!["127.0.0.1:7777".into(), "127.0.0.1:7778".into()],
        }
    }
}

impl MatchConfig {
    pub fn window(&self, waited_ms: u64) -> u32 {
        let grow = (waited_ms / 1000).min(u32::MAX as u64) as u32;
        self.base_window
            .saturating_add(self.widen_per_sec.saturating_mul(grow))
            .min(self.max_window)
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.room_min < 1 || self.room_min > self.room_max {
            return Err(format!(
                "room_min {} must be in 1..=room_max {}",
                self.room_min, self.room_max
            ));
        }
        if self.instances.is_empty() {
            return Err("at least one game instance is required".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub player_id: String,
    pub rating: u32,
    pub class: VehicleClass,
    pub mode: GameMode,
    pub enqueued_at: u64,
}

pub type BucketKey = (GameMode, VehicleClass);

#[derive(Default, Debug)]
pub struct Matcher {
    buckets: BTreeMap<BucketKey, Vec<Ticket>>,
}

impl Matcher {
    pub fn enqueue(&mut self, t: Ticket) {
        self.buckets.entry((t.mode, t.class)).or_default().push(t);
    }

    pub fn remove(&mut self, player_id: &str) -> Option<Ticket> {
        for v in self.buckets.values_mut() {
            if let Some(i) = v.iter().position(|t| t.player_id == player_id) {
                return Some(v.remove(i));
            }
        }
        None
    }

    pub fn queue_size(&self, key: BucketKey) -> usize {
        self.buckets.get(&key).map_or(0, Vec::len)
    }

    pub fn len(&self) -> usize {
        self.buckets.values().map(Vec::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Forms as many rooms as the rules allow at time `now`.
    ///
    /// Oldest ticket anchors a group; it takes the closest-rated candidates
    /// within its (wait-widened) window. A full room forms immediately; a
    /// partial one only once the anchor has waited `fill_wait_ms`.
    pub fn form(&mut self, now: u64, cfg: &MatchConfig) -> Vec<Vec<Ticket>> {
        let mut rooms = Vec::new();
        for v in self.buckets.values_mut() {
            v.sort_by(|a, b| {
                a.enqueued_at
                    .cmp(&b.enqueued_at)
                    .then_with(|| a.player_id.cmp(&b.player_id))
            });
            'restart: loop {
                for ai in 0..v.len() {
                    let anchor = &v[ai];
                    let waited = now.saturating_sub(anchor.enqueued_at);
                    let window = cfg.window(waited);
                    let mut cands: Vec<(u32, usize)> = v
                        .iter()
                        .enumerate()
                        .filter(|(j, t)| *j != ai && t.rating.abs_diff(anchor.rating) <= window)
                        .map(|(j, t)| (t.rating.abs_diff(anchor.rating), j))
                        .collect();
                    cands.sort(); // by Δrating, then queue age (index order)
                    cands.truncate(cfg.room_max - 1);
                    let size = cands.len() + 1;
                    if size == cfg.room_max || (size >= cfg.room_min && waited >= cfg.fill_wait_ms)
                    {
                        let mut idx: Vec<usize> =
                            cands.into_iter().map(|c| c.1).chain([ai]).collect();
                        idx.sort_unstable_by(|a, b| b.cmp(a));
                        let mut group: Vec<Ticket> = idx.into_iter().map(|i| v.remove(i)).collect();
                        group.sort_by(|a, b| {
                            b.rating
                                .cmp(&a.rating)
                                .then_with(|| a.player_id.cmp(&b.player_id))
                        });
                        rooms.push(group);
                        continue 'restart;
                    }
                }
                break;
            }
        }
        rooms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str, rating: u32, at: u64) -> Ticket {
        Ticket {
            player_id: id.into(),
            rating,
            class: VehicleClass::Pro,
            mode: GameMode::Race,
            enqueued_at: at,
        }
    }

    #[test]
    fn full_room_forms_immediately_with_close_ratings() {
        let cfg = MatchConfig {
            room_max: 3,
            ..Default::default()
        };
        let mut m = Matcher::default();
        for (i, r) in [1500, 1520, 2400, 1490, 1510].iter().enumerate() {
            m.enqueue(t(&format!("p{i}"), *r, i as u64));
        }
        let rooms = m.form(10, &cfg);
        assert_eq!(rooms.len(), 1);
        let ids: Vec<&str> = rooms[0].iter().map(|t| t.player_id.as_str()).collect();
        assert_eq!(
            ids,
            ["p4", "p0", "p3"],
            "anchor p0 takes the two closest ratings"
        );
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn window_widens_and_partial_rooms_wait() {
        let cfg = MatchConfig {
            room_max: 4,
            room_min: 2,
            fill_wait_ms: 8000,
            ..Default::default()
        };
        let mut m = Matcher::default();
        m.enqueue(t("a", 1500, 0));
        m.enqueue(t("b", 1750, 0));
        assert!(
            m.form(1_000, &cfg).is_empty(),
            "outside initial window, and not full"
        );
        assert!(
            m.form(7_000, &cfg).is_empty(),
            "in window (100+30*7=310) but fill wait not reached"
        );
        let rooms = m.form(8_000, &cfg);
        assert_eq!(rooms.len(), 1);
        assert_eq!(rooms[0].len(), 2);
    }

    #[test]
    fn buckets_are_isolated() {
        let cfg = MatchConfig {
            room_max: 2,
            ..Default::default()
        };
        let mut m = Matcher::default();
        m.enqueue(t("a", 1500, 0));
        m.enqueue(Ticket {
            class: VehicleClass::Rookie,
            ..t("b", 1500, 0)
        });
        assert!(m.form(60_000, &cfg).is_empty());
    }
}
