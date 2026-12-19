//! Vehicle & pickup tuning schema (designer-authored JSON/TOML).
//!
//! Authoring values are `f32` in human units; [`VehicleStats::to_params`]
//! converts them once into fixed-point [`VehicleParams`] for simulation.

use crate::fixed::{Ang, Fx};
use crate::physics::{PickupParams, VehicleParams};
use crate::track::Surface;
use serde::{Deserialize, Serialize};
use std::path::Path;
use thiserror::Error;

/// Schema version this build reads/writes: `MAJOR.MINOR`.
/// Major bumps are breaking; files with a newer minor are rejected because
/// they may contain fields this build would silently ignore.
pub const TUNING_SCHEMA: (u16, u16) = (1, 2);

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum VehicleClass {
    Rookie,
    Pro,
    Elite,
}

impl VehicleClass {
    pub const ALL: [VehicleClass; 3] =
        [VehicleClass::Rookie, VehicleClass::Pro, VehicleClass::Elite];
    pub fn as_str(self) -> &'static str {
        match self {
            VehicleClass::Rookie => "rookie",
            VehicleClass::Pro => "pro",
            VehicleClass::Elite => "elite",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum PickupKind {
    NitroCan,
    BoostPad,
    Shield,
}

impl PickupKind {
    pub const COUNT: usize = 3;
    pub const ALL: [PickupKind; 3] = [
        PickupKind::NitroCan,
        PickupKind::BoostPad,
        PickupKind::Shield,
    ];
    #[inline]
    pub fn index(self) -> usize {
        self as usize
    }
    pub fn from_u8(v: u8) -> Option<Self> {
        Self::ALL.get(v as usize).copied()
    }
    pub fn as_str(self) -> &'static str {
        match self {
            PickupKind::NitroCan => "nitro_can",
            PickupKind::BoostPad => "boost_pad",
            PickupKind::Shield => "shield",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TuningFile {
    pub schema_version: String,
    pub vehicles: Vec<VehicleDef>,
    #[serde(default)]
    pub pickups: Vec<PickupDef>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct VehicleDef {
    pub id: String,
    pub class: VehicleClass,
    #[serde(default)]
    pub unlock_level: u32,
    pub stats: VehicleStats,
}

/// Per-surface grip multipliers (1.0 = nominal).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct SurfaceGrip {
    pub asphalt: f32,
    pub dirt: f32,
    pub sand: f32,
    pub indoor: f32,
    pub verge: f32,
}

impl Default for SurfaceGrip {
    fn default() -> Self {
        SurfaceGrip {
            asphalt: 1.0,
            dirt: 0.8,
            sand: 0.65,
            indoor: 1.05,
            verge: 0.5,
        }
    }
}

impl SurfaceGrip {
    pub fn get(&self, s: Surface) -> f32 {
        match s {
            Surface::Asphalt => self.asphalt,
            Surface::Dirt => self.dirt,
            Surface::Sand => self.sand,
            Surface::IndoorFloor => self.indoor,
            Surface::Verge => self.verge,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct VehicleStats {
    /// m/s without nitro.
    pub top_speed: f32,
    /// m/s² at full throttle on nominal grip.
    pub acceleration: f32,
    /// m/s² at full brake.
    pub braking: f32,
    /// Linear drag coefficient, 1/s.
    pub drag: f32,
    /// Yaw rate at full lock, degrees/s.
    pub steer_rate_deg: f32,
    /// Lateral grip (slide damping), 1/s.
    pub grip: f32,
    /// Lateral grip while the drift button is held, 1/s.
    pub drift_grip: f32,
    /// Seconds of continuous boost a full tank provides.
    pub nitro_capacity: f32,
    /// Tank seconds regained per second while not boosting.
    pub nitro_recharge: f32,
    /// Extra m/s² while boosting.
    pub nitro_accel: f32,
    /// Top-speed multiplier while boosting.
    pub nitro_top_speed_mul: f32,
    #[serde(default)]
    pub surface_grip: SurfaceGrip,
}

impl VehicleStats {
    /// Scalar fields by name, for generic bounds checks and diffs.
    pub fn fields(&self) -> [(&'static str, f32); 11] {
        [
            ("top_speed", self.top_speed),
            ("acceleration", self.acceleration),
            ("braking", self.braking),
            ("drag", self.drag),
            ("steer_rate_deg", self.steer_rate_deg),
            ("grip", self.grip),
            ("drift_grip", self.drift_grip),
            ("nitro_capacity", self.nitro_capacity),
            ("nitro_recharge", self.nitro_recharge),
            ("nitro_accel", self.nitro_accel),
            ("nitro_top_speed_mul", self.nitro_top_speed_mul),
        ]
    }

    /// Absolute maximum speed the vehicle can legally reach (boosting).
    pub fn max_speed(&self) -> f32 {
        self.top_speed * self.nitro_top_speed_mul.max(1.0)
    }

    pub fn to_params(&self) -> VehicleParams {
        let mut surface_grip = [Fx::ONE; Surface::COUNT];
        for s in Surface::ALL {
            surface_grip[s as usize] = Fx::from_f32(self.surface_grip.get(s));
        }
        VehicleParams {
            top_speed: Fx::from_f32(self.top_speed),
            accel: Fx::from_f32(self.acceleration),
            brake: Fx::from_f32(self.braking),
            drag: Fx::from_f32(self.drag),
            // Angle units per second (65536 per turn); may exceed one turn/s.
            steer_rate: (self.steer_rate_deg as f64 / 360.0 * Ang::UNITS_PER_TURN as f64).round()
                as i32,
            grip: Fx::from_f32(self.grip),
            drift_grip: Fx::from_f32(self.drift_grip),
            nitro_capacity: Fx::from_f32(self.nitro_capacity),
            nitro_recharge: Fx::from_f32(self.nitro_recharge),
            nitro_accel: Fx::from_f32(self.nitro_accel),
            nitro_top_mul: Fx::from_f32(self.nitro_top_speed_mul.max(1.0)),
            reverse_max: Fx::from_f32(self.top_speed * 0.3),
            surface_grip,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PickupDef {
    pub kind: PickupKind,
    /// Nitro can: fraction of tank refilled. Boost pad: unused (duration
    /// matters). Shield: unused.
    pub magnitude: f32,
    /// Effect duration in seconds (boost pad / shield).
    pub duration_s: f32,
    /// Seconds until a collected spawn point reappears.
    pub respawn_s: f32,
    /// Per-car seconds before the same pickup kind can be collected again.
    pub cooldown_s: f32,
}

impl PickupDef {
    pub fn to_params(&self, tick_rate: u16) -> PickupParams {
        let ticks = |s: f32| (s.max(0.0) as f64 * tick_rate as f64).round() as u32;
        PickupParams {
            kind: self.kind,
            magnitude: Fx::from_f32(self.magnitude),
            duration_ticks: ticks(self.duration_s),
            respawn_ticks: ticks(self.respawn_s).max(1),
            cooldown_ticks: ticks(self.cooldown_s),
        }
    }
}

#[derive(Debug, Error)]
pub enum TuningError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("{path}:{line}:{column}: {message}")]
    Parse {
        path: String,
        line: usize,
        column: usize,
        message: String,
    },
    #[error("unsupported tuning file extension for {0} (use .json or .toml)")]
    UnknownFormat(String),
}

impl TuningFile {
    pub fn vehicle(&self, id: &str) -> Option<&VehicleDef> {
        self.vehicles.iter().find(|v| v.id == id)
    }
    pub fn pickup(&self, kind: PickupKind) -> Option<&PickupDef> {
        self.pickups.iter().find(|p| p.kind == kind)
    }
    /// Parses `"MAJOR.MINOR"`.
    pub fn schema(&self) -> Option<(u16, u16)> {
        let (a, b) = self.schema_version.split_once('.')?;
        Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
    }

    pub fn parse_str(text: &str, path: &str) -> Result<Self, TuningError> {
        let is_toml = path.ends_with(".toml");
        if is_toml {
            toml::from_str(text).map_err(|e| {
                let (line, column) = e.span().map(|s| line_col(text, s.start)).unwrap_or((0, 0));
                TuningError::Parse {
                    path: path.into(),
                    line,
                    column,
                    message: e.message().to_string(),
                }
            })
        } else if path.ends_with(".json") {
            serde_json::from_str(text).map_err(|e| TuningError::Parse {
                path: path.into(),
                line: e.line(),
                column: e.column(),
                message: e.to_string(),
            })
        } else {
            Err(TuningError::UnknownFormat(path.into()))
        }
    }

    pub fn load(path: &Path) -> Result<Self, TuningError> {
        let p = path.display().to_string();
        let text = std::fs::read_to_string(path).map_err(|source| TuningError::Io {
            path: p.clone(),
            source,
        })?;
        Self::parse_str(&text, &p)
    }

    /// Fixed-point pickup parameters indexed by [`PickupKind::index`].
    pub fn pickup_params(&self, tick_rate: u16) -> [Option<PickupParams>; PickupKind::COUNT] {
        let mut out = [None; PickupKind::COUNT];
        for p in &self.pickups {
            out[p.kind.index()] = Some(p.to_params(tick_rate));
        }
        out
    }
}

fn line_col(text: &str, offset: usize) -> (usize, usize) {
    let before = &text[..offset.min(text.len())];
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    (line, column)
}
