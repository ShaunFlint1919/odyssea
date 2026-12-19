//! `ui-contrast`: WCAG 2.x contrast checks for theme color pairs and
//! color-vision-deficiency (CVD) simulation of palettes and PNG screenshots.

use crate::common::{Issue, UiError};
use serde::Deserialize;
use std::collections::BTreeMap;

/// An sRGB color with alpha, components in 0..=255.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    /// Parse `#RGB`, `#RRGGBB` or `#RRGGBBAA` (leading `#` optional).
    pub fn parse(s: &str) -> Result<Rgba, UiError> {
        let h = s.trim().trim_start_matches('#');
        let bad = || UiError::Invalid(format!("bad color '{s}' (expected #RRGGBB[AA])"));
        if !h.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(bad());
        }
        let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).map_err(|_| bad());
        match h.len() {
            3 => {
                let d = |i: usize| {
                    u8::from_str_radix(&h[i..i + 1], 16)
                        .map(|v| v * 17)
                        .map_err(|_| bad())
                };
                Ok(Rgba {
                    r: d(0)?,
                    g: d(1)?,
                    b: d(2)?,
                    a: 255,
                })
            }
            6 => Ok(Rgba {
                r: byte(0)?,
                g: byte(2)?,
                b: byte(4)?,
                a: 255,
            }),
            8 => Ok(Rgba {
                r: byte(0)?,
                g: byte(2)?,
                b: byte(4)?,
                a: byte(6)?,
            }),
            _ => Err(bad()),
        }
    }

    pub fn hex(&self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Alpha-composite `self` over an opaque background.
    pub fn over(&self, bg: Rgba) -> Rgba {
        let a = self.a as f64 / 255.0;
        let mix = |f: u8, b: u8| (f as f64 * a + b as f64 * (1.0 - a)).round() as u8;
        Rgba {
            r: mix(self.r, bg.r),
            g: mix(self.g, bg.g),
            b: mix(self.b, bg.b),
            a: 255,
        }
    }

    pub fn linear(&self) -> [f64; 3] {
        [
            srgb_to_lin(self.r),
            srgb_to_lin(self.g),
            srgb_to_lin(self.b),
        ]
    }

    pub fn from_linear(l: [f64; 3], a: u8) -> Rgba {
        Rgba {
            r: lin_to_srgb(l[0]),
            g: lin_to_srgb(l[1]),
            b: lin_to_srgb(l[2]),
            a,
        }
    }
}

pub fn srgb_to_lin(v: u8) -> f64 {
    let c = v as f64 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub fn lin_to_srgb(l: f64) -> u8 {
    let l = l.clamp(0.0, 1.0);
    let c = if l <= 0.003_130_8 {
        l * 12.92
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    };
    (c * 255.0).round().clamp(0.0, 255.0) as u8
}

/// WCAG relative luminance.
pub fn luminance(c: Rgba) -> f64 {
    let [r, g, b] = c.linear();
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// WCAG contrast ratio in 1..=21.
pub fn contrast_ratio(a: Rgba, b: Rgba) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, serde::Serialize)]
pub enum Cvd {
    Protanopia,
    Deuteranopia,
    Tritanopia,
    Achromatopsia,
}

impl Cvd {
    pub const ALL: [Cvd; 4] = [
        Cvd::Protanopia,
        Cvd::Deuteranopia,
        Cvd::Tritanopia,
        Cvd::Achromatopsia,
    ];

    /// Machado, Oliveira & Fernandes (2009) matrices, severity 1.0, linear RGB.
    fn matrix(self) -> [[f64; 3]; 3] {
        match self {
            Cvd::Protanopia => [
                [0.152_286, 1.052_583, -0.204_868],
                [0.114_503, 0.786_281, 0.099_216],
                [-0.003_882, -0.048_116, 1.051_998],
            ],
            Cvd::Deuteranopia => [
                [0.367_322, 0.860_646, -0.227_968],
                [0.280_085, 0.672_501, 0.047_413],
                [-0.011_820, 0.042_940, 0.968_881],
            ],
            Cvd::Tritanopia => [
                [1.255_528, -0.076_749, -0.178_779],
                [-0.078_411, 0.930_809, 0.147_602],
                [0.004_733, 0.691_367, 0.303_900],
            ],
            Cvd::Achromatopsia => [
                [0.2126, 0.7152, 0.0722],
                [0.2126, 0.7152, 0.0722],
                [0.2126, 0.7152, 0.0722],
            ],
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Cvd::Protanopia => "protanopia",
            Cvd::Deuteranopia => "deuteranopia",
            Cvd::Tritanopia => "tritanopia",
            Cvd::Achromatopsia => "achromatopsia",
        }
    }
}

/// Simulate how a color appears with the given deficiency.
pub fn simulate(c: Rgba, cvd: Cvd) -> Rgba {
    let l = c.linear();
    let m = cvd.matrix();
    let o = [0, 1, 2].map(|i| m[i][0] * l[0] + m[i][1] * l[1] + m[i][2] * l[2]);
    Rgba::from_linear(o, c.a)
}

/// CIE L*a*b* (D65) from sRGB.
pub fn lab(c: Rgba) -> [f64; 3] {
    let [r, g, b] = c.linear();
    let x = (0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.95047;
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let z = (0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.08883;
    let f = |t: f64| {
        if t > 0.008856 {
            t.cbrt()
        } else {
            7.787 * t + 16.0 / 116.0
        }
    };
    let (fx, fy, fz) = (f(x), f(y), f(z));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// CIE76 color difference.
pub fn delta_e(a: Rgba, b: Rgba) -> f64 {
    let (p, q) = (lab(a), lab(b));
    ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, serde::Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Level {
    #[value(name = "AA")]
    AA,
    #[value(name = "AAA")]
    AAA,
}

/// Required ratio for a level and text size (WCAG 1.4.3 / 1.4.6, 1.4.11 for UI).
pub fn required(level: Level, large: bool) -> f64 {
    match (level, large) {
        (Level::AA, false) => 4.5,
        (Level::AA, true) => 3.0,
        (Level::AAA, false) => 7.0,
        (Level::AAA, true) => 4.5,
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Pair {
    pub fg: String,
    pub bg: String,
    #[serde(default)]
    pub large: bool,
    /// non-text UI component (icons, focus rings): needs 3:1
    #[serde(default)]
    pub ui: bool,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Distinct {
    pub name: String,
    pub colors: Vec<String>,
    #[serde(default = "default_de")]
    pub min_delta_e: f64,
}

fn default_de() -> f64 {
    10.0
}

#[derive(Debug, Clone, Deserialize)]
pub struct Theme {
    pub colors: BTreeMap<String, String>,
    #[serde(default)]
    pub pairs: Vec<Pair>,
    /// groups of colors that must stay distinguishable under every CVD type
    #[serde(default)]
    pub distinct: Vec<Distinct>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct PairResult {
    pub name: String,
    pub fg: String,
    pub bg: String,
    pub ratio: f64,
    pub required: f64,
    pub pass: bool,
}

impl Theme {
    pub fn color(&self, name: &str) -> Result<Rgba, UiError> {
        // allow literal hex values in pairs too
        let raw = self.colors.get(name).map(String::as_str).unwrap_or(name);
        Rgba::parse(raw).map_err(|_| UiError::Invalid(format!("unknown color '{name}'")))
    }
}

/// Evaluate all pairs and distinct groups.
pub fn check_theme(theme: &Theme, level: Level) -> Result<(Vec<PairResult>, Vec<Issue>), UiError> {
    let mut results = Vec::new();
    let mut issues = Vec::new();
    for p in &theme.pairs {
        let bg = theme.color(&p.bg)?;
        let bg = if bg.a < 255 {
            bg.over(Rgba {
                r: 0,
                g: 0,
                b: 0,
                a: 255,
            })
        } else {
            bg
        };
        let fg = theme.color(&p.fg)?.over(bg);
        let ratio = (contrast_ratio(fg, bg) * 100.0).round() / 100.0;
        let req = if p.ui { 3.0 } else { required(level, p.large) };
        let name = p
            .name
            .clone()
            .unwrap_or_else(|| format!("{} on {}", p.fg, p.bg));
        let pass = ratio + 1e-9 >= req;
        if !pass {
            issues.push(Issue::error(
                "contrast",
                name.clone(),
                format!(
                    "{ratio:.2}:1 < {req}:1 ({} {} over {})",
                    fg.hex(),
                    p.fg,
                    bg.hex()
                ),
            ));
        }
        results.push(PairResult {
            name,
            fg: fg.hex(),
            bg: bg.hex(),
            ratio,
            required: req,
            pass,
        });
    }
    for d in &theme.distinct {
        let cols: Vec<(String, Rgba)> = d
            .colors
            .iter()
            .map(|n| theme.color(n).map(|c| (n.clone(), c)))
            .collect::<Result<_, _>>()?;
        for i in 0..cols.len() {
            for j in i + 1..cols.len() {
                for cvd in Cvd::ALL {
                    let de = delta_e(simulate(cols[i].1, cvd), simulate(cols[j].1, cvd));
                    if de < d.min_delta_e {
                        issues.push(Issue::error(
                            "cvd-confusable",
                            d.name.clone(),
                            format!(
                                "{} vs {} under {}: ΔE {:.1} < {}",
                                cols[i].0,
                                cols[j].0,
                                cvd.name(),
                                de,
                                d.min_delta_e
                            ),
                        ));
                    }
                }
            }
        }
    }
    Ok((results, issues))
}

/// Simulate CVD on an RGBA image buffer in place.
///
/// Results are memoised per RGB colour in a dense 2^24-entry table (zero-initialised,
/// so only pages for colours actually present are touched), and the sRGB->linear step
/// uses a 256-entry table of [`srgb_to_lin`] values. Every pixel gets exactly what
/// [`simulate`] returns for its colour.
pub fn simulate_image(img: &mut image::RgbaImage, cvd: Cvd) {
    const DONE: u32 = 1 << 24;
    let lin: [f64; 256] = std::array::from_fn(|v| srgb_to_lin(v as u8));
    let m = cvd.matrix();
    let mut cache = vec![0u32; 1 << 24];
    for p in img.pixels_mut() {
        let key = (p.0[0] as usize) << 16 | (p.0[1] as usize) << 8 | p.0[2] as usize;
        let mut v = cache[key];
        if v == 0 {
            // Same arithmetic as `simulate` (Rgba::linear + matrix + from_linear).
            let l = [
                lin[p.0[0] as usize],
                lin[p.0[1] as usize],
                lin[p.0[2] as usize],
            ];
            let o = [0, 1, 2].map(|i| m[i][0] * l[0] + m[i][1] * l[1] + m[i][2] * l[2]);
            let s = [lin_to_srgb(o[0]), lin_to_srgb(o[1]), lin_to_srgb(o[2])];
            v = DONE | (s[0] as u32) << 16 | (s[1] as u32) << 8 | s[2] as u32;
            cache[key] = v;
        }
        p.0[0] = (v >> 16) as u8;
        p.0[1] = (v >> 8) as u8;
        p.0[2] = v as u8;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_simulation_matches_per_color_simulate() {
        let mut img = image::RgbaImage::new(64, 4);
        for (i, p) in img.pixels_mut().enumerate() {
            let i = i as u32;
            p.0 = [
                (i * 37) as u8,
                (i * 91 + 7) as u8,
                (i * 13) as u8,
                (i * 5) as u8,
            ];
        }
        for cvd in Cvd::ALL {
            let mut out = img.clone();
            simulate_image(&mut out, cvd);
            for (a, b) in img.pixels().zip(out.pixels()) {
                let s = simulate(
                    Rgba {
                        r: a.0[0],
                        g: a.0[1],
                        b: a.0[2],
                        a: 255,
                    },
                    cvd,
                );
                assert_eq!(b.0, [s.r, s.g, s.b, a.0[3]]);
            }
        }
    }

    #[test]
    fn wcag_ratios() {
        let w = Rgba::parse("#FFF").unwrap();
        let k = Rgba::parse("#000000").unwrap();
        assert!((contrast_ratio(w, k) - 21.0).abs() < 1e-9);
        let g = Rgba::parse("#777777").unwrap();
        let r = contrast_ratio(g, w);
        assert!((r - 4.48).abs() < 0.01, "{r}");
        assert!(Rgba::parse("#12345").is_err());
        assert!(Rgba::parse("#GGGGGG").is_err());
    }

    #[test]
    fn red_green_confusable_for_deuteranopes() {
        let red = Rgba::parse("#D03030").unwrap();
        let green = Rgba::parse("#6A8A2A").unwrap();
        let normal = delta_e(red, green);
        let deut = delta_e(
            simulate(red, Cvd::Deuteranopia),
            simulate(green, Cvd::Deuteranopia),
        );
        assert!(normal > 40.0);
        assert!(deut < normal / 2.0, "normal {normal} deut {deut}");
        // grey stays grey
        let grey = Rgba::parse("#808080").unwrap();
        let s = simulate(grey, Cvd::Protanopia);
        assert!((s.r as i32 - 128).abs() <= 2 && (s.b as i32 - 128).abs() <= 2);
    }

    #[test]
    fn theme_check_and_alpha() {
        let theme: Theme = toml::from_str(
            r##"
            [colors]
            bg = "#202020"
            text = "#FFFFFF"
            dim = "#FFFFFF40"
            [[pairs]]
            fg = "text"
            bg = "bg"
            [[pairs]]
            fg = "dim"
            bg = "bg"
            "##,
        )
        .unwrap();
        let (res, issues) = check_theme(&theme, Level::AA).unwrap();
        assert!(res[0].pass);
        assert!(!res[1].pass);
        assert_eq!(issues.len(), 1);
    }
}
