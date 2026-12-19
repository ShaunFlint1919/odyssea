//! Checkpoint/lap rules and pickup spawn rules (deterministic, tick-based).

use crate::fixed::Fx;
use crate::math::{crosses_gate, V2};
use crate::physics::{PickupParams, StepEvents};
use crate::track::Track;
use crate::vehicle::PickupKind;

/// Tracks ordered checkpoint progress and lap times for one car.
///
/// The car starts just past gate 0 (start/finish). A lap completes when gate 0
/// is crossed forward after every other gate was crossed in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LapTracker {
    pub next_cp: u16,
    pub lap_start_tick: u32,
    pub lap_ticks: Vec<u32>,
    pub target_laps: u8,
    pub finished_tick: Option<u32>,
}

impl LapTracker {
    pub fn new(target_laps: u8) -> Self {
        LapTracker {
            next_cp: 1,
            lap_start_tick: 0,
            lap_ticks: Vec::with_capacity(target_laps as usize),
            target_laps,
            finished_tick: None,
        }
    }

    pub fn current_lap(&self) -> u16 {
        self.lap_ticks.len() as u16 + 1
    }

    pub fn best_lap(&self) -> Option<u32> {
        self.lap_ticks.iter().copied().min()
    }

    /// Evaluates the motion `prev -> cur` during `tick` against every gate.
    pub fn on_move(&mut self, track: &Track, prev: V2, cur: V2, tick: u32, ev: &mut StepEvents) {
        if self.finished_tick.is_some() || prev == cur {
            return;
        }
        let n = track.checkpoints.len() as u16;
        let motion = cur - prev;
        for (i, cp) in track.checkpoints.iter().enumerate() {
            if !crosses_gate(prev, cur, cp.a, cp.b) {
                continue;
            }
            let i = i as u16;
            if motion.dot_raw(track.samples[cp.sample as usize].dir) <= 0 {
                ev.reverse_gate = Some(i);
                continue;
            }
            if i == self.next_cp {
                ev.checkpoint = Some(i);
                if i == 0 {
                    let lap = tick + 1 - self.lap_start_tick;
                    self.lap_ticks.push(lap);
                    self.lap_start_tick = tick + 1;
                    ev.lap_completed = Some(lap);
                    if self.lap_ticks.len() >= self.target_laps as usize {
                        self.finished_tick = Some(tick + 1);
                        ev.finished = true;
                    }
                }
                self.next_cp = (i + 1) % n;
            } else if i == 0 {
                ev.missed_checkpoint = Some(self.next_cp);
            } else {
                ev.wrong_checkpoint = Some((self.next_cp, i));
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PickupSlot {
    pub pos: V2,
    pub kind: PickupKind,
    /// Tick at which this slot is available again (0 = available now).
    pub available_at: u32,
}

/// Pickup spawn points and respawn timers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickupField {
    pub slots: Vec<PickupSlot>,
    pub radius: Fx,
}

impl PickupField {
    pub fn from_track(track: &Track) -> Self {
        PickupField {
            slots: track
                .pickups
                .iter()
                .map(|p| PickupSlot {
                    pos: p.pos,
                    kind: p.kind,
                    available_at: 0,
                })
                .collect(),
            radius: Fx::from_ratio(5, 2),
        }
    }

    /// Collects at most one available pickup within `radius` of `pos`.
    /// `cooldown_until` is the car's per-kind cooldown.
    pub fn try_collect(
        &mut self,
        pos: V2,
        tick: u32,
        params: &[Option<PickupParams>; PickupKind::COUNT],
        cooldown_until: &mut [u32; PickupKind::COUNT],
    ) -> Option<(PickupKind, PickupParams)> {
        let r2 = (self.radius.0 as i64) * (self.radius.0 as i64);
        for slot in &mut self.slots {
            if tick < slot.available_at || tick < cooldown_until[slot.kind.index()] {
                continue;
            }
            let Some(p) = params[slot.kind.index()] else {
                continue;
            };
            if slot.pos.dist2_raw(pos) <= r2 {
                slot.available_at = tick + p.respawn_ticks;
                cooldown_until[slot.kind.index()] = tick + p.cooldown_ticks;
                return Some((slot.kind, p));
            }
        }
        None
    }
}
