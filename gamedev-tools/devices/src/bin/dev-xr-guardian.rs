//! dev-xr-guardian: room-scale level footprint vs play-area / guardian fit checker.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use gdt_devices::cli::{emit, exit_with, verdict, write_optional};
use gdt_devices::guardian::{self, centroid, AreaReport, Config, P2};
use gdt_devices::io::load_toml;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "dev-xr-guardian",
    version,
    about = "Play-area / guardian fit checker with reach heights and suggested scaling"
)]
struct Cli {
    /// Emit JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Check a level TOML against every [[play_area]].
    Check {
        #[arg(short, long)]
        config: PathBuf,
        /// Rotation search step in degrees.
        #[arg(long, default_value_t = 15.0)]
        rot_step: f64,
        /// Also fail when optional (required = false) areas fail.
        #[arg(long)]
        strict: bool,
        /// Draw each placement as an ASCII floor plan.
        #[arg(long)]
        ascii: bool,
        /// Write an SVG of all placements.
        #[arg(long)]
        svg: Option<PathBuf>,
    },
}

fn bbox(polys: &[&[P2]]) -> (P2, P2) {
    let mut lo = [f64::INFINITY; 2];
    let mut hi = [f64::NEG_INFINITY; 2];
    for p in polys.iter().flat_map(|p| p.iter()) {
        for k in 0..2 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    (lo, hi)
}

fn placed(cfg: &Config, r: &AreaReport) -> Vec<P2> {
    let pivot = centroid(&cfg.level.bounds);
    cfg.level
        .bounds
        .iter()
        .map(|&p| r.fit.apply(p, pivot))
        .collect()
}

fn ascii(cfg: &Config, r: &AreaReport, area: &[P2]) -> String {
    let lvl = placed(cfg, r);
    let (lo, hi) = bbox(&[area, &lvl]);
    let (w, h) = (48usize, 20usize);
    let mut s = String::new();
    for row in 0..h {
        for col in 0..w {
            let p = [
                lo[0] + (col as f64 + 0.5) / w as f64 * (hi[0] - lo[0]),
                hi[1] - (row as f64 + 0.5) / h as f64 * (hi[1] - lo[1]),
            ];
            let (ia, il) = (
                guardian::point_in_polygon(p, area),
                guardian::point_in_polygon(p, &lvl),
            );
            s.push(match (ia, il) {
                (true, true) => '#',
                (false, true) => '!',
                (true, false) => '.',
                _ => ' ',
            });
        }
        s.push('\n');
    }
    s.push_str("  . play area   # level inside   ! level outside\n");
    s
}

fn svg(cfg: &Config, reps: &[AreaReport]) -> String {
    let cell = 260.0;
    let mut s = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\">\n<rect width=\"100%\" height=\"100%\" fill=\"#fff\"/>\n",
        cell * reps.len() as f64,
        cell + 30.0
    );
    for (i, (r, a)) in reps.iter().zip(&cfg.areas).enumerate() {
        let area = a.poly();
        let lvl = placed(cfg, r);
        let (lo, hi) = bbox(&[&area, &lvl]);
        let sc = (cell - 40.0) / (hi[0] - lo[0]).max(hi[1] - lo[1]).max(1e-6);
        let x0 = i as f64 * cell + 20.0;
        let pts = |poly: &[P2]| {
            poly.iter()
                .map(|p| {
                    format!(
                        "{:.1},{:.1}",
                        x0 + (p[0] - lo[0]) * sc,
                        40.0 + (hi[1] - p[1]) * sc
                    )
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        let _ = writeln!(
            s,
            "<text x=\"{x0}\" y=\"20\" font-size=\"13\">{} — {} (scale {:.2})</text>\n<polygon points=\"{}\" fill=\"#def\" stroke=\"#36c\"/>\n<polygon points=\"{}\" fill=\"{}\" fill-opacity=\"0.5\" stroke=\"#333\"/>",
            r.name,
            verdict(r.pass),
            r.fit.scale,
            pts(&area),
            pts(&lvl),
            if r.pass { "#6c6" } else { "#e66" }
        );
    }
    s.push_str("</svg>\n");
    s
}

fn run(cli: Cli) -> Result<bool> {
    let Cmd::Check {
        config,
        rot_step,
        strict,
        ascii: show,
        svg: svg_out,
    } = cli.cmd;
    let cfg: Config =
        load_toml(&config).with_context(|| format!("loading {}", config.display()))?;
    let reps = guardian::check(&cfg, rot_step)?;
    let pass = reps.iter().all(|r| r.pass || (!r.required && !strict));
    emit(cli.json, &reps, || {
        let mut s = format!(
            "level '{}' footprint {:.2} m²\n",
            cfg.level.name,
            guardian::area(&cfg.level.bounds)
        );
        for (r, a) in reps.iter().zip(&cfg.areas) {
            let _ = writeln!(
                s,
                "{} [{}] {:.2} m²: {}  rotation {:.0}°  scale {:.2}",
                r.name,
                if r.required { "required" } else { "optional" },
                r.area_m2,
                verdict(r.pass),
                r.fit.rotation_deg,
                r.suggested_scale
            );
            for i in &r.issues {
                let _ = writeln!(s, "  - {i}");
            }
            if show {
                s.push_str(&ascii(&cfg, r, &a.poly()));
            }
        }
        let _ = writeln!(s, "{}", verdict(pass));
        s
    })?;
    write_optional(svg_out.as_deref(), &svg(&cfg, &reps))?;
    Ok(pass)
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()))
}
