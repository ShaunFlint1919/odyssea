//! dev-deadzone: analog stick deadzone / response-curve designer and checker.

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use gdt_devices::cli::{emit, exit_with, verdict, write_optional};
use gdt_devices::deadzone::{self, Curve, Label, Limits, Params, Sample, Shape};
use gdt_devices::io::Table;
use serde::Serialize;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "dev-deadzone",
    version,
    about = "Analog stick deadzone and response-curve designer"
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
    /// Generate a seeded synthetic stick recording (t,x,y,label CSV).
    Gen {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 4000)]
        samples: usize,
        #[arg(long, default_value_t = 250.0)]
        rate: f64,
        /// Resting drift magnitude of the simulated stick.
        #[arg(long, default_value_t = 0.06)]
        drift: f64,
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Apply one deadzone configuration to a recording and check it.
    Analyze {
        #[arg(short, long)]
        input: PathBuf,
        #[command(flatten)]
        params: ParamArgs,
        #[command(flatten)]
        limits: LimitArgs,
        /// Print ASCII response curve and 2D map.
        #[arg(long)]
        ascii: bool,
        /// Write an SVG of the warped input grid and response curve.
        #[arg(long)]
        svg: Option<PathBuf>,
    },
    /// Compare every shape with the same inner/outer/curve settings.
    Compare {
        #[arg(short, long)]
        input: PathBuf,
        #[command(flatten)]
        params: ParamArgs,
        #[command(flatten)]
        limits: LimitArgs,
    },
}

#[derive(Args)]
struct ParamArgs {
    #[arg(long, value_enum, default_value = "scaled-radial")]
    shape: Shape,
    #[arg(long, default_value_t = 0.12)]
    inner: f64,
    #[arg(long, default_value_t = 0.95)]
    outer: f64,
    /// Anti-deadzone: minimum output once outside the inner zone.
    #[arg(long, default_value_t = 0.0)]
    anti: f64,
    #[arg(long, value_enum, default_value = "linear")]
    curve: Curve,
    #[arg(long, default_value_t = 1.5)]
    exponent: f64,
    /// Hybrid shape: sloped axial snap width.
    #[arg(long, default_value_t = 0.15)]
    axis_snap: f64,
}

impl ParamArgs {
    fn params(&self) -> Params {
        Params {
            shape: self.shape,
            inner: self.inner,
            outer: self.outer,
            anti: self.anti,
            curve: self.curve,
            exponent: self.exponent,
            axis_snap: self.axis_snap,
        }
    }
}

#[derive(Args)]
struct LimitArgs {
    #[arg(long, default_value_t = 0.99)]
    min_drift_rejection: f64,
    #[arg(long, default_value_t = 2.0)]
    max_angle_error: f64,
    #[arg(long, default_value_t = 0.98)]
    min_reach: f64,
    #[arg(long, default_value_t = 0.05)]
    max_edge_jump: f64,
}

impl LimitArgs {
    fn limits(&self) -> Limits {
        Limits {
            min_drift_rejection: self.min_drift_rejection,
            max_angle_error_deg: self.max_angle_error,
            min_reach: self.min_reach,
            max_edge_jump: self.max_edge_jump,
        }
    }
}

#[derive(Serialize)]
struct Report {
    params: Params,
    metrics: deadzone::Metrics,
    failures: Vec<String>,
    pass: bool,
}

fn load(path: &Path) -> Result<Vec<Sample>> {
    let t = Table::load(path)?;
    let (ts, xs, ys) = (t.f64_col("t")?, t.f64_col("x")?, t.f64_col("y")?);
    let ls = t.str_col("label")?;
    Ok((0..ts.len())
        .map(|i| Sample {
            t: ts[i],
            x: xs[i],
            y: ys[i],
            label: Label::parse(ls[i]),
        })
        .collect())
}

fn ascii_plot(p: &Params) -> String {
    let (w, h) = (60usize, 14usize);
    let mut grid = vec![vec![' '; w]; h];
    for (c, cell) in (0..w).map(|c| (c, c as f64 / (w - 1) as f64)) {
        let a = 30f64.to_radians();
        let (ox, oy) = p.apply(cell * a.cos(), cell * a.sin());
        let r = ((1.0 - ox.hypot(oy).min(1.0)) * (h - 1) as f64).round() as usize;
        grid[r][c] = '*';
    }
    let mut s = String::from("response (input magnitude → output magnitude, 30° direction)\n");
    for (i, row) in grid.iter().enumerate() {
        let lab = if i == 0 {
            "1.0"
        } else if i == h - 1 {
            "0.0"
        } else {
            "   "
        };
        let _ = writeln!(s, "{lab} |{}", row.iter().collect::<String>());
    }
    let _ = writeln!(s, "    +{}\n     0.0{:>55}", "-".repeat(w), "1.0");
    s.push_str("2D map (. = zero output, digits = output magnitude tenths)\n");
    for r in 0..21 {
        let y = 1.0 - r as f64 / 10.0;
        let mut line = String::from("  ");
        for c in 0..41 {
            let x = c as f64 / 20.0 - 1.0;
            if x.hypot(y) > 1.0 {
                line.push(' ');
                continue;
            }
            let (ox, oy) = p.apply(x, y);
            let m = ox.hypot(oy);
            line.push(if m == 0.0 {
                '.'
            } else {
                char::from_digit(((m * 10.0) as u32).min(9), 10).unwrap_or('9')
            });
        }
        let _ = writeln!(s, "{line}");
    }
    s
}

fn svg(p: &Params) -> String {
    let size = 420.0;
    let c = size / 2.0;
    let sc = 180.0;
    let mut s = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{size}\" viewBox=\"0 0 {w} {size}\">\n<rect width=\"100%\" height=\"100%\" fill=\"#fff\"/>\n<circle cx=\"{c}\" cy=\"{c}\" r=\"{sc}\" fill=\"none\" stroke=\"#bbb\"/>\n",
        w = size * 2.0
    );
    for k in -8i32..=8 {
        let fixed = k as f64 / 8.0;
        for vertical in [true, false] {
            let mut pts = String::new();
            for i in 0..=80 {
                let v = i as f64 / 40.0 - 1.0;
                let (x, y) = if vertical { (fixed, v) } else { (v, fixed) };
                if x.hypot(y) > 1.0 {
                    continue;
                }
                let (ox, oy) = p.apply(x, y);
                let _ = write!(pts, "{:.1},{:.1} ", c + ox * sc, c - oy * sc);
            }
            let _ = writeln!(
                s,
                "<polyline points=\"{pts}\" fill=\"none\" stroke=\"#2a6\" stroke-width=\"1\"/>"
            );
        }
    }
    let mut curve = String::new();
    for i in 0..=200 {
        let m = i as f64 / 200.0;
        let (ox, oy) = p.apply(m * 0.866, m * 0.5);
        let _ = write!(
            curve,
            "{:.1},{:.1} ",
            size + 20.0 + m * 380.0,
            size - 20.0 - ox.hypot(oy) * 380.0
        );
    }
    let _ = writeln!(
        s,
        "<rect x=\"{x}\" y=\"20\" width=\"380\" height=\"380\" fill=\"none\" stroke=\"#bbb\"/>\n<polyline points=\"{curve}\" fill=\"none\" stroke=\"#c33\" stroke-width=\"2\"/>\n<text x=\"10\" y=\"16\" font-size=\"12\">warped input grid ({:?})</text><text x=\"{x}\" y=\"14\" font-size=\"12\">response curve</text>\n</svg>",
        p.shape,
        x = size + 20.0
    );
    s
}

fn text_report(r: &Report) -> String {
    let m = &r.metrics;
    format!(
        "shape {:?} inner {:.3} outer {:.3} anti {:.3} curve {:?}\n  samples {}  rest {}  drift rejection {:.3}\n  angle error mean {:.2}° max {:.2}° over {} deflected samples\n  reach {:.3}  edge jump {:.3}\n{}{}\n",
        r.params.shape,
        r.params.inner,
        r.params.outer,
        r.params.anti,
        r.params.curve,
        m.samples,
        m.rest_samples,
        m.drift_rejection,
        m.mean_angle_error_deg,
        m.max_angle_error_deg,
        m.deflected_samples,
        m.reach,
        m.edge_jump,
        r.failures.iter().map(|f| format!("  - {f}\n")).collect::<String>(),
        verdict(r.pass)
    )
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Gen {
            seed,
            samples,
            rate,
            drift,
            out,
        } => {
            let data = deadzone::generate(seed, samples, rate, drift);
            let mut s = String::from("t,x,y,label\n");
            for d in &data {
                let _ = writeln!(s, "{:.4},{:.5},{:.5},{}", d.t, d.x, d.y, d.label.name());
            }
            write_optional(Some(&out), &s)?;
            Ok(true)
        }
        Cmd::Analyze {
            input,
            params,
            limits,
            ascii,
            svg: svg_path,
        } => {
            let p = params.params();
            p.validate()?;
            let samples = load(&input).with_context(|| format!("loading {}", input.display()))?;
            let metrics = deadzone::evaluate(&p, &samples);
            let failures = deadzone::failures(&p, &metrics, &limits.limits());
            let rep = Report {
                params: p,
                metrics,
                pass: failures.is_empty(),
                failures,
            };
            emit(cli.json, &rep, || {
                let mut t = text_report(&rep);
                if ascii {
                    t.push_str(&ascii_plot(&p));
                }
                t
            })?;
            write_optional(svg_path.as_deref(), &svg(&p))?;
            Ok(rep.pass)
        }
        Cmd::Compare {
            input,
            params,
            limits,
        } => {
            let samples = load(&input)?;
            let lim = limits.limits();
            let mut reps = Vec::new();
            for shape in [
                Shape::Axial,
                Shape::Radial,
                Shape::ScaledRadial,
                Shape::Hybrid,
            ] {
                let p = Params {
                    shape,
                    ..params.params()
                };
                p.validate()?;
                let metrics = deadzone::evaluate(&p, &samples);
                let failures = deadzone::failures(&p, &metrics, &lim);
                reps.push(Report {
                    params: p,
                    metrics,
                    pass: failures.is_empty(),
                    failures,
                });
            }
            let any = reps.iter().any(|r| r.pass);
            emit(cli.json, &reps, || {
                let mut s = format!(
                    "{:<14} {:>8} {:>9} {:>9} {:>7} {:>7}  verdict\n",
                    "shape", "drift", "angle°", "maxang°", "reach", "jump"
                );
                for r in &reps {
                    let m = &r.metrics;
                    let _ = writeln!(
                        s,
                        "{:<14} {:>8.3} {:>9.2} {:>9.2} {:>7.3} {:>7.3}  {}",
                        format!("{:?}", r.params.shape),
                        m.drift_rejection,
                        m.mean_angle_error_deg,
                        m.max_angle_error_deg,
                        m.reach,
                        m.edge_jump,
                        verdict(r.pass)
                    );
                }
                s
            })?;
            Ok(any)
        }
    }
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()))
}
