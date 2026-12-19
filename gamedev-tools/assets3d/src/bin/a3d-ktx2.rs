//! KTX2 writer / reader / validator.

use clap::{Parser, Subcommand, ValueEnum};
use gdt_assets3d::common::{finish, load_png, print_json, read_bytes, save_png, write_bytes};
use gdt_assets3d::ktx2::{
    build_mips, decode_level, encode_level, inspect, level_data, write_ktx2, TexFormat,
};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Create, validate and extract KTX2 textures (RGBA8, BC1, BC3, ETC2 mip chains)",
    long_about = "create: PNG -> KTX2 with a box-filtered mip chain, optionally block-compressed, with a \
basic Data Format Descriptor and KTXwriter metadata.\n\
validate: header fields, level index bounds/size/alignment/order, DFD basics, key/value data.\n\
extract: decode one level to PNG.\n\n\
Exit codes: 0 ok, 1 validation errors, 2 usage/IO/parse error."
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum Fmt {
    Rgba8,
    Bc1,
    Bc3,
    Etc2,
}

#[derive(Subcommand)]
enum Cmd {
    Create {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long, value_enum, default_value = "bc1")]
        format: Fmt,
        /// Number of mip levels (0 = full chain).
        #[arg(long, default_value_t = 0)]
        levels: u32,
    },
    Validate {
        file: PathBuf,
        #[arg(long)]
        json: bool,
    },
    Extract {
        file: PathBuf,
        #[arg(long, default_value_t = 0)]
        level: usize,
        #[arg(short, long)]
        output: PathBuf,
    },
}

fn run(cli: Cli) -> anyhow::Result<bool> {
    match cli.cmd {
        Cmd::Create {
            input,
            output,
            format,
            levels,
        } => {
            let img = load_png(&input)?;
            let fmt = match format {
                Fmt::Rgba8 => TexFormat::Rgba8,
                Fmt::Bc1 => TexFormat::Bc1,
                Fmt::Bc3 => TexFormat::Bc3,
                Fmt::Etc2 => TexFormat::Etc2Rgb,
            };
            let mips = build_mips(&img, levels);
            let data: Vec<Vec<u8>> = mips.iter().map(|m| encode_level(m, fmt)).collect();
            let file = write_ktx2(fmt, img.width, img.height, &data, "gdt-assets3d a3d-ktx2");
            write_bytes(&output, &file)?;
            println!(
                "{} -> {} {:?} {} levels, {} bytes",
                input.display(),
                output.display(),
                fmt,
                data.len(),
                file.len()
            );
            Ok(true)
        }
        Cmd::Validate { file, json } => {
            let bytes = read_bytes(&file)?;
            let info = inspect(&bytes)?;
            let ok = info.errors.is_empty();
            if json {
                print_json(&info);
            } else {
                println!(
                    "{}: {} vkFormat {} ({:?}) {}x{} levels {} supercompression {}",
                    file.display(),
                    if ok { "VALID" } else { "INVALID" },
                    info.vk_format,
                    info.format,
                    info.width,
                    info.height,
                    info.level_count,
                    info.supercompression
                );
                for l in &info.levels {
                    println!(
                        "  level {} {}x{} offset {} length {}",
                        l.level, l.width, l.height, l.offset, l.length
                    );
                }
                for (k, v) in &info.key_values {
                    println!("  {k} = {v}");
                }
                for e in &info.errors {
                    println!("  error: {e}");
                }
                for w in &info.warnings {
                    println!("  warning: {w}");
                }
            }
            Ok(ok)
        }
        Cmd::Extract {
            file,
            level,
            output,
        } => {
            let bytes = read_bytes(&file)?;
            let info = inspect(&bytes)?;
            if !info.errors.is_empty() {
                anyhow::bail!("invalid KTX2: {}", info.errors.join("; "));
            }
            let fmt = info
                .format
                .ok_or_else(|| anyhow::anyhow!("unsupported vkFormat {}", info.vk_format))?;
            let l = info
                .levels
                .get(level)
                .ok_or_else(|| anyhow::anyhow!("level {level} does not exist"))?;
            let img = decode_level(level_data(&bytes, &info, level)?, l.width, l.height, fmt)?;
            save_png(&output, &img)?;
            println!(
                "{} level {level} {}x{} -> {}",
                file.display(),
                l.width,
                l.height,
                output.display()
            );
            Ok(true)
        }
    }
}

fn main() -> ExitCode {
    finish(run(Cli::parse()))
}
