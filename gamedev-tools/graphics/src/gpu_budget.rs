//! `gfx-gpu-budget`: estimates VRAM, draw calls, triangles and overdraw for a
//! scene description against per-platform tiers, failing when over budget.

use crate::common::{GfxError, Result};
use crate::mipgen::{chain_bytes, find_format, Format};
use serde::{Deserialize, Serialize};

fn one() -> u32 {
    1
}
fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct Texture {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub format: String,
    #[serde(default = "yes")]
    pub mips: bool,
    #[serde(default = "one")]
    pub count: u32,
    /// Array layers / cube faces.
    #[serde(default = "one")]
    pub layers: u32,
    /// Mips dropped on lower tiers are taken from the tier's `texture_lod_bias`.
    #[serde(default = "yes")]
    pub streamable: bool,
}

#[derive(Debug, Deserialize)]
pub struct MeshEntry {
    pub name: String,
    pub vertices: u64,
    pub triangles: u64,
    #[serde(default = "stride")]
    pub vertex_stride: u32,
    #[serde(default = "idx")]
    pub index_bytes: u32,
    #[serde(default = "one")]
    pub instances: u32,
    /// Sub-meshes / materials: one draw each.
    #[serde(default = "one")]
    pub materials: u32,
    /// GPU instancing: one draw per material regardless of instance count.
    #[serde(default)]
    pub instanced: bool,
    #[serde(default = "yes")]
    pub casts_shadows: bool,
    /// Fraction of the screen covered by transparent geometry (adds overdraw).
    #[serde(default)]
    pub transparent_coverage: f64,
}
fn stride() -> u32 {
    32
}
fn idx() -> u32 {
    2
}

#[derive(Debug, Deserialize)]
pub struct RenderTarget {
    pub name: String,
    pub format: String,
    /// Fraction of the tier's resolution (1.0 = full screen).
    #[serde(default = "full")]
    pub scale: f64,
    /// Absolute size overrides `scale` when given.
    pub width: Option<u32>,
    pub height: Option<u32>,
    #[serde(default = "one")]
    pub msaa: u32,
}
fn full() -> f64 {
    1.0
}

#[derive(Debug, Deserialize)]
pub struct Particles {
    pub name: String,
    pub max_particles: u64,
    /// Average fraction of the screen covered by one layer of particles.
    pub screen_coverage: f64,
    /// Average number of overlapping layers where present.
    #[serde(default = "one")]
    pub layers: u32,
}

#[derive(Debug, Deserialize)]
pub struct Scene {
    #[serde(default)]
    pub textures: Vec<Texture>,
    #[serde(default)]
    pub meshes: Vec<MeshEntry>,
    #[serde(default)]
    pub render_targets: Vec<RenderTarget>,
    #[serde(default)]
    pub particles: Vec<Particles>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct Tier {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub vram_mb: f64,
    pub draw_calls: u64,
    pub triangles: u64,
    pub overdraw: f64,
    #[serde(default)]
    pub shadow_cascades: u32,
    /// Top mips dropped from streamable textures on this tier.
    #[serde(default)]
    pub texture_lod_bias: u32,
}

#[derive(Debug, Deserialize)]
pub struct TierFile {
    pub tier: Vec<Tier>,
}

pub fn default_tiers() -> Vec<Tier> {
    let t = |name: &str, w, h, vram, dc, tris, od, sc, bias| Tier {
        name: name.into(),
        width: w,
        height: h,
        vram_mb: vram,
        draw_calls: dc,
        triangles: tris,
        overdraw: od,
        shadow_cascades: sc,
        texture_lod_bias: bias,
    };
    vec![
        t("mobile", 1280, 720, 512.0, 300, 300_000, 2.0, 1, 1),
        t("console", 1920, 1080, 4096.0, 3000, 4_000_000, 3.0, 3, 0),
        t("pc-high", 2560, 1440, 8192.0, 6000, 10_000_000, 4.0, 4, 0),
    ]
}

#[derive(Debug, Serialize)]
pub struct Line {
    pub name: String,
    pub bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct Metric {
    pub value: f64,
    pub budget: f64,
    pub pct: f64,
    pub over: bool,
}

impl Metric {
    fn new(value: f64, budget: f64) -> Self {
        Metric {
            value,
            budget,
            pct: if budget > 0.0 {
                100.0 * value / budget
            } else {
                0.0
            },
            over: value > budget,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct TierReport {
    pub tier: String,
    pub vram_mb: Metric,
    pub draw_calls: Metric,
    pub triangles: Metric,
    pub overdraw: Metric,
    pub texture_mb: f64,
    pub mesh_mb: f64,
    pub render_target_mb: f64,
    pub top_consumers: Vec<Line>,
    pub ok: bool,
}

fn fmt(name: &str) -> Result<Format> {
    find_format(name).ok_or_else(|| GfxError::invalid(format!("unknown format '{name}'")))
}

const MB: f64 = 1024.0 * 1024.0;

pub fn evaluate(scene: &Scene, tier: &Tier) -> Result<TierReport> {
    let mut lines = Vec::new();
    let mut tex = 0u64;
    for t in &scene.textures {
        let f = fmt(&t.format)?;
        let bias = if t.streamable && t.mips {
            tier.texture_lod_bias
        } else {
            0
        };
        let (w, h) = ((t.width >> bias).max(1), (t.height >> bias).max(1));
        let b = chain_bytes(&f, w, h, t.mips) * t.layers as u64 * t.count as u64;
        tex += b;
        lines.push(Line {
            name: format!("texture:{}", t.name),
            bytes: b,
        });
    }
    let mut mesh = 0u64;
    let (mut draws, mut tris) = (0u64, 0u64);
    let mut overdraw = 1.0; // opaque pass
    for m in &scene.meshes {
        let b = m.vertices * m.vertex_stride as u64 + m.triangles * 3 * m.index_bytes as u64;
        mesh += b;
        lines.push(Line {
            name: format!("mesh:{}", m.name),
            bytes: b,
        });
        let per_pass_draws = if m.instanced {
            m.materials as u64
        } else {
            m.materials as u64 * m.instances as u64
        };
        let per_pass_tris = m.triangles * m.instances as u64;
        let passes = 1 + if m.casts_shadows {
            tier.shadow_cascades as u64
        } else {
            0
        };
        draws += per_pass_draws * passes;
        tris += per_pass_tris * passes;
        overdraw += m.transparent_coverage;
    }
    for p in &scene.particles {
        draws += 1;
        tris += p.max_particles * 2;
        overdraw += p.screen_coverage * p.layers as f64;
        mesh += p.max_particles * 4 * 32;
    }
    let mut rt = 0u64;
    for r in &scene.render_targets {
        let f = fmt(&r.format)?;
        let w = r
            .width
            .unwrap_or(((tier.width as f64 * r.scale).round() as u32).max(1));
        let h = r
            .height
            .unwrap_or(((tier.height as f64 * r.scale).round() as u32).max(1));
        let b = chain_bytes(&f, w, h, false) * r.msaa.max(1) as u64;
        rt += b;
        lines.push(Line {
            name: format!("rt:{}", r.name),
            bytes: b,
        });
    }
    lines.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    lines.truncate(5);
    let vram = (tex + mesh + rt) as f64 / MB;
    let r = TierReport {
        tier: tier.name.clone(),
        vram_mb: Metric::new(vram, tier.vram_mb),
        draw_calls: Metric::new(draws as f64, tier.draw_calls as f64),
        triangles: Metric::new(tris as f64, tier.triangles as f64),
        overdraw: Metric::new(overdraw, tier.overdraw),
        texture_mb: tex as f64 / MB,
        mesh_mb: mesh as f64 / MB,
        render_target_mb: rt as f64 / MB,
        top_consumers: lines,
        ok: false,
    };
    let ok = !(r.vram_mb.over || r.draw_calls.over || r.triangles.over || r.overdraw.over);
    Ok(TierReport { ok, ..r })
}

pub fn parse_scene(text: &str, what: &str) -> Result<Scene> {
    serde_json::from_str(text).map_err(|e| GfxError::parse(what, e.to_string()))
}

pub fn parse_tiers(text: &str, what: &str) -> Result<Vec<Tier>> {
    let f: TierFile = toml::from_str(text).map_err(|e| GfxError::parse(what, e.to_string()))?;
    if f.tier.is_empty() {
        return Err(GfxError::parse(what, "no [[tier]] entries"));
    }
    Ok(f.tier)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCENE: &str = r#"{
      "textures": [{"name":"albedo","width":1024,"height":1024,"format":"BC7","count":2}],
      "meshes": [{"name":"rock","vertices":1000,"triangles":2000,"instances":10,"materials":2}],
      "render_targets": [{"name":"hdr","format":"RGBA16F"}],
      "particles": [{"name":"smoke","max_particles":100,"screen_coverage":0.5,"layers":2}]
    }"#;

    #[test]
    fn counts_draws_tris_and_memory() {
        let s = parse_scene(SCENE, "t").unwrap();
        let tier = &default_tiers()[1];
        let r = evaluate(&s, tier).unwrap();
        // 10 instances * 2 materials * (1 + 3 shadow cascades) + 1 particle draw
        assert_eq!(r.draw_calls.value, 81.0);
        assert_eq!(r.triangles.value, (2000.0 * 10.0 * 4.0) + 200.0);
        assert!((r.overdraw.value - 2.0).abs() < 1e-9);
        // BC7 1024² full chain ≈ 1.333 MB, two of them.
        assert!((r.texture_mb - 2.0 * 1398128.0 / MB).abs() < 1e-6);
        assert!((r.render_target_mb - 1920.0 * 1080.0 * 8.0 / MB).abs() < 1e-9);
        assert!(r.ok);
    }

    #[test]
    fn mobile_bias_and_over_budget() {
        let s = parse_scene(SCENE, "t").unwrap();
        let tiers = parse_tiers(
            "[[tier]]\nname='tiny'\nwidth=640\nheight=360\nvram_mb=1.0\ndraw_calls=10\ntriangles=1000\noverdraw=1.5\ntexture_lod_bias=1\n",
            "t",
        )
        .unwrap();
        let r = evaluate(&s, &tiers[0]).unwrap();
        assert!(!r.ok && r.vram_mb.over && r.draw_calls.over && r.overdraw.over);
        assert!(r.texture_mb < 0.7);
        assert!(parse_scene("{\"textures\":[{\"name\":1}]}", "t").is_err());
    }
}
