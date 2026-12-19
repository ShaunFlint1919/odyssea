use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use gdt_levels_voxel::common::{error_count, format_issues, read_text, to_json, write_text};
use gdt_levels_voxel::convert::{self, Format, TiledEncoding};

/// Convert levels between the neutral lvx format, Tiled (TMJ) and LDtk, and verify that
/// neutral → editor → neutral round trips are lossless.
/// Exit codes: 0 ok, 1 invalid level or round-trip mismatch, 2 usage/IO/parse error.
#[derive(Parser, Debug)]
#[command(name = "lvx-convert", version)]
struct Args {
    /// Input level (format auto-detected unless --from is given).
    input: PathBuf,
    /// Input format: neutral | tiled | ldtk.
    #[arg(long)]
    from: Option<String>,
    /// Output format: neutral | tiled | ldtk.
    #[arg(long, default_value = "neutral")]
    to: String,
    /// Output path (omit to only validate / round-trip).
    #[arg(short, long)]
    out: Option<PathBuf>,
    /// LDtk level identifier to read (default: the first level).
    #[arg(long)]
    level: Option<String>,
    /// Tiled tile-layer encoding: csv | zlib | gzip.
    #[arg(long, default_value = "csv")]
    encoding: String,
    /// Seed for generated LDtk iids.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Also check neutral → Tiled (csv/zlib/gzip) → neutral and neutral → LDtk → neutral.
    #[arg(long)]
    roundtrip: bool,
    /// Print the report as JSON.
    #[arg(long)]
    json: bool,
}

fn run() -> anyhow::Result<bool> {
    let a = Args::parse();
    let from = a.from.as_deref().map(str::parse::<Format>).transpose()?;
    let to: Format = a.to.parse()?;
    let enc = match a.encoding.as_str() {
        "csv" => TiledEncoding::Csv,
        "zlib" => TiledEncoding::Zlib,
        "gzip" => TiledEncoding::Gzip,
        e => anyhow::bail!("unknown encoding {e:?} (csv|zlib|gzip)"),
    };
    let stem = a
        .input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("level")
        .to_string();
    let level = convert::load_any(&read_text(&a.input)?, from, a.level.as_deref(), &stem)?;
    let issues = convert::validate(&level);
    let mut ok = error_count(&issues) == 0;
    let mut written = None;
    if let (Some(out), true) = (&a.out, ok) {
        write_text(out, &convert::emit(&level, to, enc, a.seed)?)?;
        written = Some(out.display().to_string());
    }
    let trips = if a.roundtrip && ok {
        convert::round_trips(&level, a.seed)
    } else {
        Vec::new()
    };
    ok &= trips.iter().all(|t| t.ok);
    if a.json {
        print!(
            "{}",
            to_json(
                &serde_json::json!({"ok": ok, "level": level.name, "width": level.width, "height": level.height,
                "layers": level.layers.len(), "issues": issues, "written": written, "roundtrips": trips})
            )
        );
    } else {
        println!(
            "{}: {}x{} @ {}px, {} layers",
            level.name,
            level.width,
            level.height,
            level.tile_size,
            level.layers.len()
        );
        print!("{}", format_issues(&issues));
        if let Some(w) = written {
            println!("wrote {w} ({})", a.to);
        }
        for t in &trips {
            println!(
                "roundtrip {:<12} {}  ({})",
                t.target,
                if t.ok { "ok" } else { "MISMATCH" },
                t.detail
            );
        }
        println!("{}", if ok { "OK" } else { "FAILED" });
    }
    Ok(ok)
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("lvx-convert: error: {e:#}");
            ExitCode::from(2)
        }
    }
}
