//! Whittaker biome classification from elevation, temperature and precipitation fields.
//! Temperature falls with latitude and altitude (lapse rate); precipitation is noise
//! modulated by distance from the sea.

use crate::common::{fbm_heightmap, Grid, ValueNoise};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Biome {
    Ocean,
    Beach,
    Ice,
    Tundra,
    Taiga,
    ColdDesert,
    Grassland,
    TemperateForest,
    TemperateRainforest,
    HotDesert,
    Savanna,
    TropicalSeasonalForest,
    TropicalRainforest,
    Alpine,
}

pub const ALL: [Biome; 14] = [
    Biome::Ocean,
    Biome::Beach,
    Biome::Ice,
    Biome::Tundra,
    Biome::Taiga,
    Biome::ColdDesert,
    Biome::Grassland,
    Biome::TemperateForest,
    Biome::TemperateRainforest,
    Biome::HotDesert,
    Biome::Savanna,
    Biome::TropicalSeasonalForest,
    Biome::TropicalRainforest,
    Biome::Alpine,
];

impl Biome {
    pub fn color(self) -> [u8; 3] {
        match self {
            Biome::Ocean => [30, 60, 140],
            Biome::Beach => [230, 215, 160],
            Biome::Ice => [240, 248, 255],
            Biome::Tundra => [180, 190, 170],
            Biome::Taiga => [60, 110, 80],
            Biome::ColdDesert => [190, 180, 150],
            Biome::Grassland => [160, 200, 90],
            Biome::TemperateForest => [70, 150, 60],
            Biome::TemperateRainforest => [30, 120, 70],
            Biome::HotDesert => [235, 200, 120],
            Biome::Savanna => [200, 190, 80],
            Biome::TropicalSeasonalForest => [110, 170, 40],
            Biome::TropicalRainforest => [20, 100, 30],
            Biome::Alpine => [140, 130, 125],
        }
    }

    pub fn glyph(self) -> char {
        match self {
            Biome::Ocean => '~',
            Biome::Beach => '_',
            Biome::Ice => '*',
            Biome::Tundra => '-',
            Biome::Taiga => 'T',
            Biome::ColdDesert => 'c',
            Biome::Grassland => '"',
            Biome::TemperateForest => 'f',
            Biome::TemperateRainforest => 'F',
            Biome::HotDesert => 'd',
            Biome::Savanna => 's',
            Biome::TropicalSeasonalForest => 'j',
            Biome::TropicalRainforest => 'J',
            Biome::Alpine => '^',
        }
    }
}

/// Classic Whittaker diagram lookup. `temp_c` in °C, `precip_cm` annual precipitation.
pub fn whittaker(temp_c: f64, precip_cm: f64) -> Biome {
    if temp_c < -12.0 {
        Biome::Ice
    } else if temp_c < -3.0 {
        Biome::Tundra
    } else if temp_c < 4.0 {
        if precip_cm < 40.0 {
            Biome::Tundra
        } else {
            Biome::Taiga
        }
    } else if temp_c < 20.0 {
        match precip_cm {
            p if p < 40.0 => Biome::ColdDesert,
            p if p < 100.0 => Biome::Grassland,
            p if p < 220.0 => Biome::TemperateForest,
            _ => Biome::TemperateRainforest,
        }
    } else {
        match precip_cm {
            p if p < 50.0 => Biome::HotDesert,
            p if p < 140.0 => Biome::Savanna,
            p if p < 250.0 => Biome::TropicalSeasonalForest,
            _ => Biome::TropicalRainforest,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ClimateParams {
    pub width: usize,
    pub height: usize,
    pub seed: u64,
    pub scale: f64,
    pub sea_level: f64,
    /// Temperature at the equator at sea level (°C).
    pub equator_temp: f64,
    /// Temperature at the poles at sea level (°C).
    pub pole_temp: f64,
    /// °C lost per normalised height unit above the sea.
    pub lapse: f64,
    pub max_precip: f64,
}

impl Default for ClimateParams {
    fn default() -> Self {
        ClimateParams {
            width: 256,
            height: 128,
            seed: 1,
            scale: 64.0,
            sea_level: 0.4,
            equator_temp: 30.0,
            pole_temp: -18.0,
            lapse: 40.0,
            max_precip: 400.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BiomeMap {
    pub biomes: Grid<Biome>,
    pub temperature: Grid<f64>,
    pub precipitation: Grid<f64>,
}

pub fn generate(p: &ClimateParams) -> BiomeMap {
    let elev = fbm_heightmap(p.width, p.height, p.seed, p.scale, 6);
    let tnoise = ValueNoise::new(p.seed ^ 0x7E3D);
    let mnoise = ValueNoise::new(p.seed ^ 0x3A11);
    let mut biomes = Grid::new(p.width, p.height, Biome::Ocean);
    let mut temperature = Grid::new(p.width, p.height, 0.0);
    let mut precipitation = Grid::new(p.width, p.height, 0.0);
    for y in 0..p.height {
        // Latitude: 0 at the equator (middle row), 1 at the poles.
        let lat = ((y as f64 + 0.5) / p.height as f64 * 2.0 - 1.0).abs();
        for x in 0..p.width {
            let (fx, fy) = (x as f64 / p.scale, y as f64 / p.scale);
            let e = *elev.get(x, y);
            let above = (e - p.sea_level).max(0.0) / (1.0 - p.sea_level).max(1e-6);
            let t = p.equator_temp + (p.pole_temp - p.equator_temp) * lat.powf(1.3)
                - p.lapse * above
                + tnoise.fbm(fx, fy, 3, 2.0, 0.5) * 4.0;
            let m = (mnoise.fbm(fx * 1.3, fy * 1.3, 5, 2.0, 0.5) * 0.5 + 0.5).clamp(0.0, 1.0);
            // Drier inland and at high altitude.
            let precip = p.max_precip * m * (1.0 - 0.5 * above);
            temperature.set(x, y, t);
            precipitation.set(x, y, precip);
            let b = if e < p.sea_level {
                if t < -12.0 {
                    Biome::Ice
                } else {
                    Biome::Ocean
                }
            } else if e < p.sea_level + 0.02 && t > 0.0 {
                Biome::Beach
            } else if above > 0.8 {
                if t < -5.0 {
                    Biome::Ice
                } else {
                    Biome::Alpine
                }
            } else {
                whittaker(t, precip)
            };
            biomes.set(x, y, b);
        }
    }
    BiomeMap {
        biomes,
        temperature,
        precipitation,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LegendEntry {
    pub biome: Biome,
    pub glyph: char,
    pub color: String,
    pub fraction: f64,
}

pub fn legend(map: &BiomeMap) -> Vec<LegendEntry> {
    let mut counts = [0usize; 14];
    for b in &map.biomes.data {
        counts[*b as usize] += 1;
    }
    let n = map.biomes.data.len().max(1) as f64;
    ALL.iter()
        .map(|&b| {
            let c = b.color();
            LegendEntry {
                biome: b,
                glyph: b.glyph(),
                color: format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]),
                fraction: (counts[b as usize] as f64 / n * 10000.0).round() / 10000.0,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whittaker_corners() {
        assert_eq!(whittaker(-20.0, 100.0), Biome::Ice);
        assert_eq!(whittaker(25.0, 10.0), Biome::HotDesert);
        assert_eq!(whittaker(25.0, 350.0), Biome::TropicalRainforest);
        assert_eq!(whittaker(10.0, 150.0), Biome::TemperateForest);
        assert_eq!(whittaker(0.0, 100.0), Biome::Taiga);
    }

    #[test]
    fn deterministic_and_varied() {
        let p = ClimateParams {
            width: 96,
            height: 64,
            scale: 24.0,
            ..Default::default()
        };
        let a = generate(&p);
        let b = generate(&p);
        assert_eq!(a.biomes, b.biomes);
        let l = legend(&a);
        let total: f64 = l.iter().map(|e| e.fraction).sum();
        assert!((total - 1.0).abs() < 1e-3);
        assert!(l.iter().filter(|e| e.fraction > 0.01).count() >= 4);
    }

    #[test]
    fn poles_colder_than_equator() {
        let p = ClimateParams {
            width: 32,
            height: 64,
            scale: 16.0,
            ..Default::default()
        };
        let m = generate(&p);
        let row = |y: usize| (0..32).map(|x| *m.temperature.get(x, y)).sum::<f64>() / 32.0;
        assert!(row(0) < row(32) - 20.0);
    }
}
