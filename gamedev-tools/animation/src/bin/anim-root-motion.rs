//! anim-root-motion: extract root motion and detect foot sliding.

use clap::Parser;
use gdt_animation::bvh::{self, load_clip};
use gdt_animation::common::{to_json_pretty, write_text};
use gdt_animation::root_motion::{self, Extract, RootMotionOptions};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "anim-root-motion",
    version,
    about = "Extract root motion (horizontal/vertical/full + yaw), report speed and turn rate, detect foot sliding from contact heights"
)]
struct Cli {
    input: PathBuf,
    /// Root joint (default: first joint).
    #[arg(long)]
    root: Option<String>,
    #[arg(long, value_enum, default_value_t = Extract::Horizontal)]
    extract: Extract,
    /// Also extract yaw rotation.
    #[arg(long)]
    rotation: bool,
    /// Foot joints checked for sliding (comma separated).
    #[arg(long, value_delimiter = ',', default_value = "LeftFoot,RightFoot")]
    feet: Vec<String>,
    /// Height above the lowest foot sample that counts as contact.
    #[arg(long, default_value_t = 0.5)]
    contact_height: f64,
    /// Planted-foot horizontal speed (units/s) tolerated.
    #[arg(long, default_value_t = 15.0)]
    slide_speed: f64,
    /// Total slide distance per foot (units) that fails the check.
    #[arg(long, default_value_t = 1.0)]
    max_slide: f64,
    /// Write the root-motion curve (JSON).
    #[arg(long)]
    curve_out: Option<PathBuf>,
    /// Write an in-place clip with the extracted motion removed (.bvh or .json).
    #[arg(long)]
    in_place_out: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

fn run(cli: Cli) -> anyhow::Result<u8> {
    let clip = load_clip(&cli.input)?;
    let opt = RootMotionOptions {
        root: cli.root.clone(),
        extract: cli.extract,
        rotation: cli.rotation,
        feet: cli.feet.clone(),
        contact_height: cli.contact_height,
        slide_speed: cli.slide_speed,
        max_slide: cli.max_slide,
    };
    let rep = root_motion::analyze(&clip, &opt)?;
    let mut notes = rep.notes.clone();
    if let Some(p) = &cli.curve_out {
        write_text(p, &to_json_pretty(&rep.curve))?;
    }
    if let Some(p) = &cli.in_place_out {
        let (ip, n) = root_motion::make_in_place(&clip, &rep, &opt);
        notes.extend(n);
        let text = if p.extension().and_then(|e| e.to_str()) == Some("bvh") {
            bvh::write_bvh(&ip)
        } else {
            to_json_pretty(&ip)
        };
        write_text(p, &text)?;
    }
    if cli.json {
        let mut v = serde_json::to_value(&rep)?;
        v["curve"] = serde_json::json!(rep.curve.len());
        v["notes"] = serde_json::json!(notes);
        println!("{}", to_json_pretty(&v));
    } else {
        println!(
            "root motion of '{}' (root '{}', {:?}{})",
            clip.name,
            rep.root,
            cli.extract,
            if cli.rotation { " + yaw" } else { "" }
        );
        println!("  frames        {} ({:.3} s)", rep.frames, rep.duration);
        let d = rep.displacement;
        println!(
            "  displacement  [{:.2}, {:.2}, {:.2}]  path {:.2}",
            d[0], d[1], d[2], rep.path_length
        );
        println!(
            "  speed         avg {:.2} u/s, peak {:.2} u/s",
            rep.average_speed, rep.peak_speed
        );
        println!(
            "  turn          {:.2} deg total, {:.2} deg/s",
            rep.total_turn_deg, rep.turn_rate_deg_s
        );
        for f in &rep.feet {
            println!(
                "  foot {:<10} contact {:>3} frames, sliding {:>3}, max {:.2} u/s, slid {:.3} u  {}",
                f.foot, f.contact_frames, f.sliding_frames, f.max_slide_speed, f.slide_distance, if f.ok { "ok" } else { "FOOT SLIDING" }
            );
        }
        for n in &notes {
            println!("  note: {n}");
        }
    }
    Ok(if rep.passed() { 0 } else { 1 })
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(c) => ExitCode::from(c),
        Err(e) => {
            eprintln!("anim-root-motion: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
