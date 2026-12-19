//! CRT / scanline preview filter with integer upscaling.

use clap::Parser;
use gdt_retro::common::{emit, finish, load_png, save_png};
use gdt_retro::crt::{apply, Mask, Params};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "CRT preview filter for screenshots: integer upscale, beam scanlines, phosphor mask, bloom, curvature, vignette, seeded grain",
    long_about = "Works in linear light. --preset sharp|soft|arcade|plain sets defaults that individual flags override. \
--max-brightness-loss turns the tool into a readability check.\n\n\
Exit codes: 0 ok, 1 brightness loss above --max-brightness-loss, 2 usage/IO error."
)]
struct Cli {
    input: PathBuf,
    #[arg(short, long)]
    output: PathBuf,
    /// plain | sharp | soft | arcade
    #[arg(long, default_value = "soft")]
    preset: String,
    #[arg(long)]
    scale: Option<usize>,
    /// Scanline strength 0..1.
    #[arg(long)]
    scanlines: Option<f32>,
    /// none | aperture | slot | shadow
    #[arg(long)]
    mask: Option<String>,
    #[arg(long)]
    mask_strength: Option<f32>,
    /// Bloom amount 0..2.
    #[arg(long)]
    bloom: Option<f32>,
    /// Barrel curvature 0..0.5.
    #[arg(long)]
    curvature: Option<f32>,
    #[arg(long)]
    vignette: Option<f32>,
    /// Grain amplitude 0..0.2.
    #[arg(long)]
    grain: Option<f32>,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Fail if mean brightness drops by more than this fraction (0..1).
    #[arg(long)]
    max_brightness_loss: Option<f32>,
    #[arg(long)]
    json: bool,
}

fn preset(name: &str) -> anyhow::Result<Params> {
    let mut p = Params::plain(4);
    match name {
        "plain" => {}
        "sharp" => {
            p.scale = 3;
            p.scanlines = 0.45;
            p.mask = Mask::Aperture;
            p.mask_strength = 0.25;
        }
        "soft" => {
            p.scanlines = 0.55;
            p.mask = Mask::Shadow;
            p.mask_strength = 0.3;
            p.bloom = 0.35;
            p.curvature = 0.04;
            p.vignette = 0.25;
            p.grain = 0.02;
        }
        "arcade" => {
            p.scanlines = 0.7;
            p.mask = Mask::Slot;
            p.mask_strength = 0.4;
            p.bloom = 0.6;
            p.curvature = 0.08;
            p.vignette = 0.4;
            p.grain = 0.03;
        }
        _ => anyhow::bail!("unknown preset '{name}' (plain, sharp, soft, arcade)"),
    }
    Ok(p)
}

fn main() -> ExitCode {
    finish(real(Cli::parse()))
}

fn real(cli: Cli) -> anyhow::Result<bool> {
    let mut p = preset(&cli.preset)?;
    p.seed = cli.seed;
    if let Some(v) = cli.scale {
        p.scale = v;
    }
    if let Some(v) = cli.scanlines {
        p.scanlines = v.clamp(0.0, 1.0);
    }
    if let Some(m) = &cli.mask {
        p.mask = Mask::parse(m)?;
        if p.mask_strength == 0.0 {
            p.mask_strength = 0.3;
        }
    }
    if let Some(v) = cli.mask_strength {
        p.mask_strength = v.clamp(0.0, 1.0);
    }
    if let Some(v) = cli.bloom {
        p.bloom = v.clamp(0.0, 2.0);
    }
    if let Some(v) = cli.curvature {
        p.curvature = v.clamp(0.0, 0.5);
    }
    if let Some(v) = cli.vignette {
        p.vignette = v.clamp(0.0, 1.0);
    }
    if let Some(v) = cli.grain {
        p.grain = v.clamp(0.0, 0.2);
    }
    let src = load_png(&cli.input)?;
    let (out, st) = apply(&src, &p)?;
    save_png(&cli.output, &out)?;
    let ok = cli
        .max_brightness_loss
        .is_none_or(|m| st.brightness_loss <= m);
    let v = serde_json::json!({"params": p, "stats": st, "ok": ok});
    emit(cli.json, &v, || {
        format!(
            "{}x{} -> {}x{} ({:?} mask), mean luma {:.3} -> {:.3} (loss {:.1}%)\n{}\n",
            st.input[0],
            st.input[1],
            st.output[0],
            st.output[1],
            p.mask,
            st.mean_luma_in,
            st.mean_luma_out,
            st.brightness_loss * 100.0,
            if ok {
                "OK"
            } else {
                "FAIL: brightness loss above limit"
            }
        )
    });
    Ok(ok)
}
