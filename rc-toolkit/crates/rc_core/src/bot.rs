//! Deterministic autopilot used to generate fixtures, rival ghosts, load-test
//! traffic, and physics regression tests. Pure function of simulation state.

use crate::fixed::Fx;
use crate::input::ControlInput;
use crate::math::V2;
use crate::physics::Simulation;

#[derive(Clone, Copy, Debug)]
pub struct Autopilot {
    /// Base look-ahead distance along the centerline, metres.
    pub lookahead_base: Fx,
    /// Additional look-ahead per m/s of speed.
    pub lookahead_per_speed: Fx,
    /// Steering gain applied to sin(angle-to-target).
    pub steer_gain: Fx,
    /// Lift throttle above this speed when the target is off-axis.
    pub corner_speed: Fx,
}

impl Default for Autopilot {
    fn default() -> Self {
        Autopilot {
            lookahead_base: Fx::from_int(6),
            lookahead_per_speed: Fx::from_ratio(1, 2),
            steer_gain: Fx::from_int(3),
            corner_speed: Fx::from_int(13),
        }
    }
}

impl Autopilot {
    pub fn drive(&self, sim: &Simulation) -> ControlInput {
        let track = sim.track;
        let car = &sim.car;
        let Some(tp) = track.locate(car.pos) else {
            return ControlInput::default();
        };
        let look = self.lookahead_base + self.lookahead_per_speed * car.speed.abs();
        let n = track.samples.len();
        let mut idx = (tp.seg as usize + 1) % n;
        let mut acc = Fx::ZERO;
        for _ in 0..n {
            if acc >= look {
                break;
            }
            acc += track.samples[idx].len;
            idx = (idx + 1) % n;
        }
        let to = (track.samples[idx].pos - car.pos).normalize();
        let fwd = V2::from_angle(car.heading);
        let s = fwd.cross(to); // sin(angle), left positive
        let c = fwd.dot(to); // cos(angle)

        let steer = if c < Fx::ZERO {
            if s >= Fx::ZERO {
                Fx::ONE
            } else {
                -Fx::ONE
            }
        } else {
            (s * self.steer_gain).clamp(-Fx::ONE, Fx::ONE)
        };
        let throttle = if c < Fx::from_ratio(17, 20) && car.speed > self.corner_speed {
            20
        } else {
            127
        };
        let nitro = c > Fx::from_ratio(99, 100)
            && car.nitro > sim.params.nitro_capacity * Fx::from_ratio(1, 4)
            && car.speed > Fx::from_int(8);
        ControlInput::new(
            throttle,
            (steer.0 as i64 * 127 / 65536) as i8,
            if nitro { ControlInput::NITRO } else { 0 },
        )
    }
}
