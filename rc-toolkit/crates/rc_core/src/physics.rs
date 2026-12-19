//! Deterministic fixed-timestep arcade vehicle model.
//!
//! The client predicts with this, the server simulates authoritatively with
//! this, and `replay-verifier` re-runs recorded inputs through this. One tick
//! is a pure function of (state, params, track, input): integer math only,
//! no allocation, no randomness.

use crate::fixed::{Ang, Fx};
use crate::hash::Fnv64;
use crate::input::ControlInput;
use crate::math::V2;
use crate::rules::{LapTracker, PickupField};
use crate::track::{Surface, Track};
use crate::vehicle::{PickupDef, PickupKind, VehicleStats};

/// Fixed-point vehicle parameters (see [`VehicleStats`] for units).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VehicleParams {
    pub top_speed: Fx,
    pub accel: Fx,
    pub brake: Fx,
    pub drag: Fx,
    /// Angle units (65536/turn) per second at full lock.
    pub steer_rate: i32,
    pub grip: Fx,
    pub drift_grip: Fx,
    pub nitro_capacity: Fx,
    pub nitro_recharge: Fx,
    pub nitro_accel: Fx,
    pub nitro_top_mul: Fx,
    pub reverse_max: Fx,
    pub surface_grip: [Fx; Surface::COUNT],
}

impl VehicleParams {
    /// Highest speed the model can ever produce (boost on best surface).
    pub fn max_speed(&self) -> Fx {
        self.top_speed * self.nitro_top_mul
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PickupParams {
    pub kind: PickupKind,
    pub magnitude: Fx,
    pub duration_ticks: u32,
    pub respawn_ticks: u32,
    pub cooldown_ticks: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct CarState {
    pub pos: V2,
    pub heading: Ang,
    /// Forward speed, m/s (negative = reversing).
    pub speed: Fx,
    /// Sideways slide speed, m/s (positive = to the car's right).
    pub lateral: Fx,
    /// Nitro tank in seconds of boost.
    pub nitro: Fx,
    pub boost_ticks: u32,
    pub shield_ticks: u32,
}

impl CarState {
    /// Stable hash of every field that affects future simulation.
    pub fn state_hash(&self) -> u64 {
        let mut h = Fnv64::new();
        h.write_i32(self.pos.x.0);
        h.write_i32(self.pos.y.0);
        h.write_u16(self.heading.0);
        h.write_i32(self.speed.0);
        h.write_i32(self.lateral.0);
        h.write_i32(self.nitro.0);
        h.write_u32(self.boost_ticks);
        h.write_u32(self.shield_ticks);
        h.finish()
    }
}

/// Everything that happened during one tick. Fixed size, no allocation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StepEvents {
    pub checkpoint: Option<u16>,
    pub lap_completed: Option<u32>,
    pub finished: bool,
    /// Crossed gate 0 while still expecting this checkpoint.
    pub missed_checkpoint: Option<u16>,
    /// (expected, crossed)
    pub wrong_checkpoint: Option<(u16, u16)>,
    pub reverse_gate: Option<u16>,
    pub wall_hit: bool,
    pub surface: Option<Surface>,
    pub pickup: Option<PickupKind>,
    /// The car left the spatial index (should be impossible with walls).
    pub escaped: bool,
}

/// Single-car deterministic simulation bound to a track.
#[derive(Clone, Debug)]
pub struct Simulation<'t> {
    pub track: &'t Track,
    pub params: VehicleParams,
    pub pickup_params: [Option<PickupParams>; PickupKind::COUNT],
    pub car: CarState,
    pub laps: LapTracker,
    pub pickups: PickupField,
    pub cooldown_until: [u32; PickupKind::COUNT],
    pub tick: u32,
    pub dt: Fx,
    /// dt-scaled constants hoisted out of the tick loop.
    tick_rate: u16,
}

// 2*pi in Q16.
const TAU_Q16: i64 = 411_775;
const WALL_SPEED_KEEP: Fx = Fx(45_875); // 0.7
const VERGE_SPEED_CAP: Fx = Fx(39_322); // 0.6
const STEER_FULL_AUTHORITY_SPEED: Fx = Fx::from_int(5);
const DRIFT_STEER_BOOST: Fx = Fx(81_920); // 1.25

impl<'t> Simulation<'t> {
    pub fn new(
        track: &'t Track,
        stats: &VehicleStats,
        pickups: &[PickupDef],
        tick_rate: u16,
    ) -> Self {
        let params = stats.to_params();
        let mut pickup_params = [None; PickupKind::COUNT];
        for p in pickups {
            pickup_params[p.kind.index()] = Some(p.to_params(tick_rate));
        }
        let car = CarState {
            pos: track.start_pos,
            heading: track.start_heading,
            nitro: params.nitro_capacity,
            ..CarState::default()
        };
        Simulation {
            track,
            params,
            pickup_params,
            car,
            laps: LapTracker::new(track.meta.laps.max(1)),
            pickups: PickupField::from_track(track),
            cooldown_until: [0; PickupKind::COUNT],
            tick: 0,
            dt: Fx::from_ratio(1, tick_rate as i32),
            tick_rate,
        }
    }

    pub fn tick_rate(&self) -> u16 {
        self.tick_rate
    }

    /// Advances one fixed tick. Never allocates.
    pub fn step(&mut self, input: ControlInput) -> StepEvents {
        let mut ev = StepEvents::default();
        let p = &self.params;
        let dt = self.dt;
        let car = &mut self.car;
        let prev_pos = car.pos;

        let surface = self.track.surface_at(car.pos);
        ev.surface = Some(surface);
        let sgrip = p.surface_grip[surface as usize];
        let throttle = Fx::from_ratio(input.throttle as i32, 127);
        let steer = Fx::from_ratio(input.steer as i32, 127);

        // --- Longitudinal -------------------------------------------------
        if throttle > Fx::ZERO {
            car.speed += p.accel * throttle * sgrip * dt;
        } else if throttle < Fx::ZERO {
            if car.speed > Fx::ZERO {
                car.speed = (car.speed + p.brake * throttle * dt).max(Fx::ZERO);
            } else {
                car.speed =
                    (car.speed + p.accel * throttle * sgrip * dt * Fx::HALF).max(-p.reverse_max);
            }
        }

        // --- Nitro --------------------------------------------------------
        let wants_nitro = input.nitro() && car.speed > Fx::ZERO;
        let tank_boost = wants_nitro && car.nitro > Fx::ZERO;
        if tank_boost {
            car.nitro = (car.nitro - dt).max(Fx::ZERO);
        } else if !input.nitro() {
            car.nitro = (car.nitro + p.nitro_recharge * dt).min(p.nitro_capacity);
        }
        let boosting = tank_boost || car.boost_ticks > 0;
        if boosting {
            car.speed += p.nitro_accel * dt;
        }
        car.boost_ticks = car.boost_ticks.saturating_sub(1);
        car.shield_ticks = car.shield_ticks.saturating_sub(1);

        // --- Drag & caps --------------------------------------------------
        car.speed -= car.speed * p.drag * dt;
        let mut cap = if boosting {
            p.top_speed * p.nitro_top_mul
        } else {
            p.top_speed
        };
        if surface == Surface::Verge {
            cap = cap * VERGE_SPEED_CAP;
        }
        if car.speed > cap {
            // Bleed down smoothly instead of snapping when boost ends.
            car.speed = cap.max(car.speed - p.brake * dt);
        }

        // --- Steering (speed-scaled authority, inverted in reverse) --------
        let authority = (car.speed.abs() / STEER_FULL_AUTHORITY_SPEED).min(Fx::ONE);
        let mut factor = steer * authority;
        if input.drift() {
            factor = factor * DRIFT_STEER_BOOST;
        }
        if car.speed < Fx::ZERO {
            factor = -factor;
        }
        let dheading = (((p.steer_rate as i64 * factor.0 as i64) >> 16) * dt.0 as i64) >> 16;
        car.heading = car.heading.wrapping_add(dheading as i32);

        // --- Lateral slide -------------------------------------------------
        // Momentum keeps pointing the old way, so turning left pushes the
        // velocity to the car's right; grip damps it back to zero.
        let dtheta = Fx(((dheading * TAU_Q16) >> 16) as i32);
        car.lateral += car.speed * dtheta;
        let lat_grip = if input.drift() { p.drift_grip } else { p.grip } * sgrip;
        car.lateral -= car.lateral * (lat_grip * dt).min(Fx::ONE);

        // --- Integrate ---------------------------------------------------------
        let fwd = V2::from_angle(car.heading);
        let right = V2::new(fwd.y, -fwd.x);
        car.pos += fwd.scale(car.speed * dt) + right.scale(car.lateral * dt);

        // --- Walls ---------------------------------------------------------------
        match self.track.locate(car.pos) {
            Some(tp) => {
                let limit = tp.half_width + self.track.meta.wall_margin;
                if tp.lateral.abs() > limit {
                    let out = (car.pos - tp.closest).normalize();
                    car.pos = tp.closest + out.scale(limit);
                    car.speed = car.speed * WALL_SPEED_KEEP;
                    car.lateral = Fx::ZERO;
                    ev.wall_hit = true;
                }
            }
            None => {
                car.pos = prev_pos;
                car.speed = Fx::ZERO;
                car.lateral = Fx::ZERO;
                ev.escaped = true;
            }
        }

        // --- Rules ---------------------------------------------------------------
        let tick = self.tick;
        let cur = car.pos;
        if let Some((kind, pp)) =
            self.pickups
                .try_collect(cur, tick, &self.pickup_params, &mut self.cooldown_until)
        {
            ev.pickup = Some(kind);
            let car = &mut self.car;
            match kind {
                PickupKind::NitroCan => {
                    car.nitro = (car.nitro + self.params.nitro_capacity * pp.magnitude)
                        .min(self.params.nitro_capacity)
                }
                PickupKind::BoostPad => car.boost_ticks = car.boost_ticks.max(pp.duration_ticks),
                PickupKind::Shield => car.shield_ticks = car.shield_ticks.max(pp.duration_ticks),
            }
        }
        self.laps.on_move(self.track, prev_pos, cur, tick, &mut ev);
        self.tick += 1;
        ev
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bot::Autopilot;
    use crate::track::test_util::oval_track;
    use crate::vehicle::SurfaceGrip;

    pub(crate) fn stats() -> VehicleStats {
        VehicleStats {
            top_speed: 24.0,
            acceleration: 14.0,
            braking: 26.0,
            drag: 0.35,
            steer_rate_deg: 170.0,
            grip: 9.0,
            drift_grip: 2.5,
            nitro_capacity: 2.5,
            nitro_recharge: 0.25,
            nitro_accel: 10.0,
            nitro_top_speed_mul: 1.25,
            surface_grip: SurfaceGrip::default(),
        }
    }

    fn run(track: &Track, ticks: u32) -> (CarState, Vec<u32>) {
        let st = stats();
        let mut sim = Simulation::new(track, &st, &[], 60);
        let bot = Autopilot::default();
        for _ in 0..ticks {
            let input = bot.drive(&sim);
            sim.step(input);
            if sim.laps.finished_tick.is_some() {
                break;
            }
        }
        (sim.car, sim.laps.lap_ticks.clone())
    }

    #[test]
    fn deterministic_and_completes_laps() {
        let track = oval_track();
        let (a, laps_a) = run(&track, 60 * 120);
        let (b, laps_b) = run(&track, 60 * 120);
        assert_eq!(a, b);
        assert_eq!(laps_a, laps_b);
        assert_eq!(
            laps_a.len(),
            2,
            "bot should finish both laps, got {laps_a:?}"
        );
        assert!(track.in_bounds(a.pos));
    }

    #[test]
    fn respects_speed_cap() {
        let track = oval_track();
        let st = stats();
        let mut sim = Simulation::new(&track, &st, &[], 60);
        let max = sim.params.max_speed();
        for _ in 0..600 {
            sim.step(ControlInput::new(127, 0, ControlInput::NITRO));
            assert!(sim.car.speed <= max);
        }
    }
}
