//! Player control input for one simulation tick.

use serde::{Deserialize, Serialize};

/// One tick of input. Serialized in JSON as a compact `[throttle, steer, buttons]`.
///
/// * `throttle`: -127 (full brake/reverse) ..= 127 (full throttle)
/// * `steer`: -127 (full right) ..= 127 (full left; CCW positive)
/// * `buttons`: bitset of [`ControlInput::NITRO`], [`ControlInput::DRIFT`]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug, Serialize, Deserialize)]
#[serde(into = "[i16; 3]", try_from = "[i16; 3]")]
pub struct ControlInput {
    pub throttle: i8,
    pub steer: i8,
    pub buttons: u8,
}

impl ControlInput {
    pub const NITRO: u8 = 0b01;
    pub const DRIFT: u8 = 0b10;
    pub const VALID_BUTTONS: u8 = Self::NITRO | Self::DRIFT;
    pub const WIRE_SIZE: usize = 3;

    pub const fn new(throttle: i8, steer: i8, buttons: u8) -> Self {
        ControlInput {
            throttle,
            steer,
            buttons,
        }
    }
    #[inline]
    pub fn nitro(self) -> bool {
        self.buttons & Self::NITRO != 0
    }
    #[inline]
    pub fn drift(self) -> bool {
        self.buttons & Self::DRIFT != 0
    }
    /// Inputs a legitimate client can never produce (-128 axis values or
    /// unknown button bits) are rejected by the server and the verifier.
    pub fn validate(self) -> Result<(), String> {
        if self.throttle == i8::MIN || self.steer == i8::MIN {
            return Err("axis value -128 is outside the -127..=127 range".into());
        }
        if self.buttons & !Self::VALID_BUTTONS != 0 {
            return Err(format!("unknown button bits 0b{:08b}", self.buttons));
        }
        Ok(())
    }
    #[inline]
    pub fn to_bytes(self) -> [u8; 3] {
        [self.throttle as u8, self.steer as u8, self.buttons]
    }
    #[inline]
    pub fn from_bytes(b: [u8; 3]) -> Self {
        ControlInput::new(b[0] as i8, b[1] as i8, b[2])
    }
}

impl From<ControlInput> for [i16; 3] {
    fn from(c: ControlInput) -> Self {
        [c.throttle as i16, c.steer as i16, c.buttons as i16]
    }
}

impl TryFrom<[i16; 3]> for ControlInput {
    type Error = String;
    fn try_from(v: [i16; 3]) -> Result<Self, String> {
        let axis = |x: i16, name: &str| -> Result<i8, String> {
            if (-127..=127).contains(&x) {
                Ok(x as i8)
            } else {
                Err(format!("{name} {x} out of range -127..=127"))
            }
        };
        if !(0..=255).contains(&v[2]) {
            return Err(format!("buttons {} out of range 0..=255", v[2]));
        }
        Ok(ControlInput::new(
            axis(v[0], "throttle")?,
            axis(v[1], "steer")?,
            v[2] as u8,
        ))
    }
}
