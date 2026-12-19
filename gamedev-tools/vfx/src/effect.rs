//! Particle effect definition format (TOML), shared by `vfx-particles` and
//! `vfx-budget`.

use crate::curve::{ColorKey, FloatKey, Interp};
use crate::error::{load_toml, Result, VfxError};
use serde::{Deserialize, Serialize};
use std::path::Path;

fn default_duration() -> f32 {
    3.0
}
fn default_up() -> [f32; 3] {
    [0.0, 1.0, 0.0]
}

/// Top-level effect file.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectDef {
    pub name: String,
    /// Seconds to simulate by default.
    #[serde(default = "default_duration")]
    pub duration: f32,
    #[serde(default)]
    pub view: ViewDef,
    #[serde(default, rename = "emitter")]
    pub emitters: Vec<EmitterDef>,
}

/// Orthographic preview camera looking down -Z at the XY plane.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ViewDef {
    /// World-space centre of the view.
    pub center: [f32; 2],
    /// Visible world width.
    pub extent: f32,
    /// Render resolution in pixels.
    pub resolution: [u32; 2],
}

impl Default for ViewDef {
    fn default() -> Self {
        Self {
            center: [0.0, 1.0],
            extent: 6.0,
            resolution: [256, 256],
        }
    }
}

impl ViewDef {
    /// Pixels per world unit.
    pub fn px_per_unit(&self) -> f32 {
        self.resolution[0] as f32 / self.extent
    }
}

/// A one-shot burst.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Burst {
    pub time: f32,
    pub count: u32,
}

/// Spawn shape.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Shape {
    /// Emit from the emitter position in all directions.
    #[default]
    Point,
    /// Emit from inside a sphere, outward in random directions.
    Sphere { radius: f32 },
    /// Emit from inside an axis-aligned box along `direction`.
    Box { half: [f32; 3] },
    /// Emit from a disc, within `angle_deg` of `direction`.
    Cone { radius: f32, angle_deg: f32 },
}

/// Blend mode (affects preview rendering and overdraw cost weighting).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Blend {
    #[default]
    Additive,
    Alpha,
}

/// Curl-noise turbulence module.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NoiseDef {
    /// Acceleration magnitude (units/s^2).
    pub strength: f32,
    /// Spatial frequency (1/units).
    pub frequency: f32,
    /// Vertical scroll speed of the noise field.
    #[serde(default)]
    pub scroll: f32,
}

/// One emitter.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmitterDef {
    pub name: String,
    /// Pool capacity: spawns beyond it are dropped.
    pub max_particles: u32,
    /// Continuous spawn rate (particles/s).
    #[serde(default)]
    pub rate: f32,
    #[serde(default)]
    pub bursts: Vec<Burst>,
    /// Continuous emission start time.
    #[serde(default)]
    pub start: f32,
    /// Continuous emission stop time (default: never).
    #[serde(default)]
    pub stop: Option<f32>,
    #[serde(default)]
    pub shape: Shape,
    #[serde(default)]
    pub position: [f32; 3],
    #[serde(default = "default_up")]
    pub direction: [f32; 3],
    /// Lifetime range in seconds.
    pub lifetime: [f32; 2],
    /// Initial speed range.
    pub speed: [f32; 2],
    /// Initial diameter range (world units).
    pub size: [f32; 2],
    #[serde(default)]
    pub gravity: [f32; 3],
    /// Linear drag coefficient (1/s).
    #[serde(default)]
    pub drag: f32,
    #[serde(default)]
    pub noise: Option<NoiseDef>,
    #[serde(default)]
    pub color_over_life: Vec<ColorKey>,
    #[serde(default)]
    pub color_interp: Interp,
    #[serde(default)]
    pub size_over_life: Vec<FloatKey>,
    #[serde(default)]
    pub size_interp: Interp,
    #[serde(default)]
    pub texture: Option<String>,
    /// GPU memory of the texture in KiB.
    #[serde(default)]
    pub texture_kb: u32,
    #[serde(default)]
    pub blend: Blend,
}

fn check_range(name: &str, what: &str, r: [f32; 2], min_exclusive: bool) -> Result<()> {
    let ok = r[0].is_finite()
        && r[1].is_finite()
        && r[0] <= r[1]
        && if min_exclusive {
            r[0] > 0.0
        } else {
            r[0] >= 0.0
        };
    if ok {
        Ok(())
    } else {
        Err(VfxError::Invalid(format!(
            "emitter '{name}': bad {what} range {r:?}"
        )))
    }
}

impl EmitterDef {
    /// Semantic validation.
    pub fn validate(&self) -> Result<()> {
        if self.max_particles == 0 {
            return Err(VfxError::Invalid(format!(
                "emitter '{}': max_particles is 0",
                self.name
            )));
        }
        if !(self.rate >= 0.0 && self.rate.is_finite()) || self.drag < 0.0 {
            return Err(VfxError::Invalid(format!(
                "emitter '{}': negative rate or drag",
                self.name
            )));
        }
        check_range(&self.name, "lifetime", self.lifetime, true)?;
        check_range(&self.name, "speed", self.speed, false)?;
        check_range(&self.name, "size", self.size, false)?;
        Ok(())
    }

    /// Mean lifetime.
    pub fn mean_lifetime(&self) -> f32 {
        0.5 * (self.lifetime[0] + self.lifetime[1])
    }

    /// Total particles requested by bursts.
    pub fn burst_total(&self) -> u32 {
        self.bursts.iter().map(|b| b.count).sum()
    }
}

impl EffectDef {
    /// Parse and validate an effect file.
    pub fn load(path: &Path) -> Result<Self> {
        let def: EffectDef = load_toml(path)?;
        def.validate()?;
        Ok(def)
    }

    /// Semantic validation.
    pub fn validate(&self) -> Result<()> {
        if self.emitters.is_empty() {
            return Err(VfxError::Invalid(format!(
                "effect '{}' has no [[emitter]]",
                self.name
            )));
        }
        if !(self.duration > 0.0 && self.duration.is_finite()) {
            return Err(VfxError::Invalid("duration must be > 0".into()));
        }
        let [w, h] = self.view.resolution;
        if self.view.extent <= 0.0 || w == 0 || h == 0 || w > 4096 || h > 4096 {
            return Err(VfxError::Invalid(
                "view extent/resolution out of range".into(),
            ));
        }
        self.emitters.iter().try_for_each(EmitterDef::validate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r##"
name = "t"
[[emitter]]
name = "a"
max_particles = 10
rate = 5.0
lifetime = [1.0, 2.0]
speed = [0.0, 1.0]
size = [0.1, 0.2]
shape = { kind = "cone", radius = 0.1, angle_deg = 20.0 }
color_over_life = [ { t = 0.0, c = "#ff0000" }, { t = 1.0, c = [0.0, 0.0, 1.0, 0.0] } ]
"##;

    #[test]
    fn parses_with_defaults() {
        let d: EffectDef = toml::from_str(SRC).unwrap();
        d.validate().unwrap();
        assert_eq!(d.view.resolution, [256, 256]);
        assert_eq!(d.emitters[0].direction, [0.0, 1.0, 0.0]);
        assert!((d.emitters[0].mean_lifetime() - 1.5).abs() < 1e-6);
    }

    #[test]
    fn rejects_bad_ranges_and_unknown_fields() {
        let bad = SRC.replace("lifetime = [1.0, 2.0]", "lifetime = [2.0, 1.0]");
        let d: EffectDef = toml::from_str(&bad).unwrap();
        assert!(d.validate().is_err());
        let unk = SRC.replace("rate = 5.0", "rate = 5.0\nratee = 1");
        assert!(toml::from_str::<EffectDef>(&unk).is_err());
    }
}
