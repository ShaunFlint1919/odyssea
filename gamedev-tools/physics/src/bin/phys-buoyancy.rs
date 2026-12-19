use anyhow::Result;
use clap::{Parser, ValueEnum};
use gdt_physics::buoyancy::Prepared;
use gdt_physics::common::{exit_with, load_obj};
use std::path::PathBuf;

#[derive(Clone, Copy, ValueEnum)]
enum Up {
    X,
    Y,
    Z,
}

/// Volume / center-of-buoyancy estimator for closed OBJ hulls at given
/// waterlines (tetrahedral decomposition), and float-height prediction for a
/// mass. Exit 1 if the hull is open or inverted, sinks, or has too little
/// freeboard.
#[derive(Parser)]
#[command(name = "phys-buoyancy", version)]
struct Cli {
    /// Closed hull mesh (OBJ, outward winding)
    input: PathBuf,
    /// Up axis
    #[arg(long, value_enum, default_value = "y")]
    up: Up,
    /// Fluid density (kg/m^3)
    #[arg(long, default_value_t = 1000.0)]
    density: f64,
    /// Object mass (kg) for float-height prediction
    #[arg(long)]
    mass: Option<f64>,
    /// Explicit waterlines to evaluate (repeatable)
    #[arg(long = "waterline", allow_hyphen_values = true)]
    waterlines: Vec<f64>,
    /// Number of evenly spaced waterlines to tabulate
    #[arg(long, default_value_t = 0)]
    samples: usize,
    /// Minimum freeboard (m) when floating; fail below
    #[arg(long)]
    min_freeboard: Option<f64>,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> Result<bool> {
    anyhow::ensure!(cli.density > 0.0, "--density must be > 0");
    let mesh = load_obj(&cli.input)?;
    let axis = match cli.up {
        Up::X => 0,
        Up::Y => 1,
        Up::Z => 2,
    };
    let (lo, hi) = mesh.bounds();
    let (bottom, top) = (lo.get(axis), hi.get(axis));
    let total = mesh.signed_volume();
    let open = mesh.open_edges();
    let mut problems = Vec::new();
    if open > 0 {
        problems.push(format!("mesh is not watertight ({open} open edges)"));
    }
    if total <= 0.0 {
        problems.push(format!(
            "non-positive volume {total:.5} (inverted winding?)"
        ));
    }
    let mut levels = cli.waterlines.clone();
    if cli.samples > 0 {
        for i in 0..=cli.samples {
            levels.push(bottom + (top - bottom) * i as f64 / cli.samples as f64);
        }
    }
    let prepared = Prepared::new(&mesh, axis);
    let table: Vec<_> = levels.iter().map(|&l| prepared.submerged(l)).collect();
    let mut float = None;
    if let Some(mass) = cli.mass {
        anyhow::ensure!(mass > 0.0, "--mass must be > 0");
        match prepared.float_level(mass, cli.density) {
            Some(f) => {
                let freeboard = top - f.level;
                if let Some(min) = cli.min_freeboard {
                    if freeboard < min {
                        problems.push(format!("freeboard {freeboard:.4} m < {min} m"));
                    }
                }
                float = Some((f, f.level - bottom, freeboard));
            }
            None => problems.push(format!(
                "sinks: mass {mass} kg > max displacement {:.3} kg",
                total * cli.density
            )),
        }
    }
    let ok = problems.is_empty();
    if cli.json {
        let r = serde_json::json!({
            "volume": total, "open_edges": open, "bounds": [bottom, top],
            "waterlines": table,
            "float": float.map(|(f, draft, freeboard)| serde_json::json!({
                "level": f.level, "draft": draft, "freeboard": freeboard,
                "displaced_volume": f.volume, "center_of_buoyancy": f.center})),
            "problems": problems, "ok": ok,
        });
        println!("{}", serde_json::to_string_pretty(&r)?);
    } else {
        println!(
            "{}: volume {:.5} m^3, max displacement {:.2} kg, {} open edges, extent [{bottom:.3}, {top:.3}]",
            cli.input.display(),
            total,
            total * cli.density,
            open
        );
        if !table.is_empty() {
            println!(
                "{:>10} {:>12} {:>9}  center of buoyancy",
                "waterline", "volume", "fraction"
            );
            for s in &table {
                println!(
                    "{:>10.4} {:>12.5} {:>8.1}%  ({:.4}, {:.4}, {:.4})",
                    s.level,
                    s.volume,
                    100.0 * s.volume / total.max(1e-15),
                    s.center[0],
                    s.center[1],
                    s.center[2]
                );
            }
        }
        if let Some((f, draft, freeboard)) = float {
            println!(
                "floats at {:.4} (draft {draft:.4} m, freeboard {freeboard:.4} m), CoB ({:.4}, {:.4}, {:.4})",
                f.level, f.center[0], f.center[1], f.center[2]
            );
        }
        for p in &problems {
            println!("FAIL: {p}");
        }
        println!("{}", if ok { "OK" } else { "FAIL" });
    }
    Ok(ok)
}

fn main() -> std::process::ExitCode {
    exit_with(run(Cli::parse()))
}
