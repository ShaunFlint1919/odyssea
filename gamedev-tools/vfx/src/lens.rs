//! Thin-lens depth-of-field and field-of-view maths. All lengths are in
//! millimetres internally; angles in degrees at the API surface.

use crate::error::{Result, VfxError};
use serde::Serialize;

/// Sensor / film-back dimensions in mm.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Sensor {
    pub w: f64,
    pub h: f64,
}

impl Sensor {
    /// Resolve a preset name or a `WxH` string (mm).
    pub fn parse(s: &str) -> Result<Self> {
        let preset = match s.to_ascii_lowercase().as_str() {
            "full-frame" | "ff" | "35mm" => Some((36.0, 24.0)),
            "aps-c" | "apsc" => Some((23.6, 15.6)),
            "super35" | "s35" => Some((24.89, 18.66)),
            "mft" | "m43" => Some((17.3, 13.0)),
            "1inch" => Some((13.2, 8.8)),
            "imax" => Some((70.41, 52.63)),
            _ => None,
        };
        if let Some((w, h)) = preset {
            return Ok(Self { w, h });
        }
        let (a, b) = s
            .split_once(['x', 'X'])
            .ok_or_else(|| VfxError::Invalid(format!("unknown sensor '{s}' (preset or WxH mm)")))?;
        let parse = |v: &str| v.trim().parse::<f64>().ok().filter(|x| *x > 0.0);
        match (parse(a), parse(b)) {
            (Some(w), Some(h)) => Ok(Self { w, h }),
            _ => Err(VfxError::Invalid(format!("bad sensor size '{s}'"))),
        }
    }

    /// Diagonal in mm.
    pub fn diagonal(&self) -> f64 {
        self.w.hypot(self.h)
    }

    /// Conventional circle of confusion: diagonal / 1500.
    pub fn default_coc(&self) -> f64 {
        self.diagonal() / 1500.0
    }

    /// Area actually used for an output `aspect` (w/h), cropping to fit.
    pub fn crop(&self, aspect: f64) -> Self {
        if aspect >= self.w / self.h {
            Self {
                w: self.w,
                h: self.w / aspect,
            }
        } else {
            Self {
                w: self.h * aspect,
                h: self.h,
            }
        }
    }
}

/// Parse `"16:9"`, `"2.39"` or `"2.39:1"` into a ratio.
pub fn parse_aspect(s: &str) -> Result<f64> {
    let v = match s.split_once(':') {
        Some((a, b)) => a
            .trim()
            .parse::<f64>()
            .ok()
            .zip(b.trim().parse::<f64>().ok())
            .map(|(a, b)| a / b),
        None => s.trim().parse::<f64>().ok(),
    };
    v.filter(|x| x.is_finite() && *x > 0.0)
        .ok_or_else(|| VfxError::Invalid(format!("bad aspect '{s}'")))
}

/// Depth-of-field result (mm; `far` may be infinite).
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Dof {
    pub hyperfocal: f64,
    pub near: f64,
    pub far: f64,
    pub total: f64,
}

/// Hyperfocal distance `H = f^2 / (N c) + f`.
pub fn hyperfocal(f: f64, n: f64, c: f64) -> f64 {
    f * f / (n * c) + f
}

/// Near/far limits of acceptable sharpness focusing at `s`.
pub fn dof(f: f64, n: f64, s: f64, c: f64) -> Result<Dof> {
    if f <= 0.0 || n <= 0.0 || c <= 0.0 || s <= f {
        return Err(VfxError::Invalid(
            "need focal > 0, f-stop > 0, coc > 0 and focus beyond focal length".into(),
        ));
    }
    let h = hyperfocal(f, n, c);
    let near = s * (h - f) / (h + s - 2.0 * f);
    let far = if s < h {
        s * (h - f) / (h - s)
    } else {
        f64::INFINITY
    };
    Ok(Dof {
        hyperfocal: h,
        near,
        far,
        total: far - near,
    })
}

/// Blur-circle diameter on the sensor (mm) for an object at depth `d`.
pub fn coc_at(f: f64, n: f64, s: f64, d: f64) -> f64 {
    (d - s).abs() / d * f * f / (n * (s - f))
}

/// Field of view in degrees.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Fov {
    pub horizontal: f64,
    pub vertical: f64,
    pub diagonal: f64,
    pub sensor_used: Sensor,
}

fn angle(size: f64, f: f64) -> f64 {
    2.0 * (size / (2.0 * f)).atan().to_degrees()
}

/// FOV of `focal` mm on `sensor`, optionally cropped to `aspect`.
pub fn fov(sensor: Sensor, focal: f64, aspect: Option<f64>) -> Fov {
    let s = aspect.map_or(sensor, |a| sensor.crop(a));
    Fov {
        horizontal: angle(s.w, focal),
        vertical: angle(s.h, focal),
        diagonal: angle(s.diagonal(), focal),
        sensor_used: s,
    }
}

/// Vertical FOV from horizontal FOV at `aspect` (w/h).
pub fn h_to_v(hfov: f64, aspect: f64) -> f64 {
    2.0 * ((hfov.to_radians() * 0.5).tan() / aspect)
        .atan()
        .to_degrees()
}

/// Horizontal FOV from vertical FOV at `aspect` (w/h).
pub fn v_to_h(vfov: f64, aspect: f64) -> f64 {
    2.0 * ((vfov.to_radians() * 0.5).tan() * aspect)
        .atan()
        .to_degrees()
}

/// Focal length that yields `hfov` on a film-back of width `w` mm.
pub fn focal_for_hfov(w: f64, hfov: f64) -> f64 {
    w / (2.0 * (hfov.to_radians() * 0.5).tan())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dof_matches_reference() {
        let d = dof(50.0, 2.8, 3000.0, 0.029).unwrap();
        assert!((d.hyperfocal - 30838.0).abs() < 1.0, "{}", d.hyperfocal);
        assert!((d.near - 2737.7).abs() < 1.0, "{}", d.near);
        assert!((d.far - 3317.9).abs() < 1.0, "{}", d.far);
        let inf = dof(50.0, 2.8, 40000.0, 0.029).unwrap();
        assert!(inf.far.is_infinite());
        assert!(coc_at(50.0, 2.8, 3000.0, 3000.0) == 0.0);
        // At the near limit the blur equals the CoC criterion.
        assert!((coc_at(50.0, 2.8, 3000.0, d.near) - 0.029).abs() < 1e-4);
        assert!(dof(50.0, 2.8, 10.0, 0.03).is_err());
    }

    #[test]
    fn fov_conversions_round_trip() {
        let ff = Sensor::parse("full-frame").unwrap();
        let f = fov(ff, 50.0, None);
        assert!((f.horizontal - 39.6).abs() < 0.05);
        let v = h_to_v(90.0, 16.0 / 9.0);
        assert!((v - 58.72).abs() < 0.05);
        assert!((v_to_h(v, 16.0 / 9.0) - 90.0).abs() < 1e-9);
        assert!((focal_for_hfov(36.0, f.horizontal) - 50.0).abs() < 1e-9);
        assert!((parse_aspect("2.39:1").unwrap() - 2.39).abs() < 1e-12);
        assert_eq!(Sensor::parse("10x5").unwrap(), Sensor { w: 10.0, h: 5.0 });
        assert!(Sensor::parse("potato").is_err());
        let cropped = ff.crop(2.39);
        assert!((cropped.w - 36.0).abs() < 1e-9 && cropped.h < 24.0);
    }
}
