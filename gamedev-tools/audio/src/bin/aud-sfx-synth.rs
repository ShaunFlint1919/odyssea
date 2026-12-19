use anyhow::{bail, Context, Result};
use clap::Parser;
use gdt_audio::common::{SampleFormat, Wav};
use gdt_audio::sfx_synth::{self, SynthParams};
use std::path::PathBuf;
use std::process::ExitCode;

/// Parametric retro SFX synthesizer: presets varied by seed, or a TOML parameter file, rendered to WAV.
#[derive(Parser, Debug)]
#[command(name = "aud-sfx-synth", version)]
struct Cli {
    /// Preset to start from (jump, coin, explosion, laser, hit, powerup, blip, footstep).
    #[arg(long, conflicts_with = "params")]
    preset: Option<String>,
    /// TOML file with synthesizer parameters (see `--dump-params` for the schema).
    #[arg(long)]
    params: Option<PathBuf>,
    /// Seed for preset variation and noise.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Output WAV path. With --variations N, files are named <stem>_NNN.wav.
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Render N variations using seeds seed..seed+N.
    #[arg(long, default_value_t = 1)]
    variations: u64,
    #[arg(long, default_value_t = 44100)]
    sample_rate: u32,
    /// Output sample format.
    #[arg(long, value_enum, default_value = "pcm16")]
    format: Fmt,
    /// Repeat the sound N times (e.g. footsteps or a click track).
    #[arg(long, default_value_t = 1)]
    repeat: usize,
    /// Tempo for --repeat, in beats per minute.
    #[arg(long, default_value_t = 120.0)]
    bpm: f32,
    /// Silence to prepend, in milliseconds.
    #[arg(long, default_value_t = 0.0)]
    pad_start_ms: f32,
    /// Silence to append, in milliseconds.
    #[arg(long, default_value_t = 0.0)]
    pad_end_ms: f32,
    /// Constant DC offset to add (for testing cleanup tools).
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    dc_offset: f32,
    /// Print the effective parameters as TOML and exit.
    #[arg(long)]
    dump_params: bool,
    /// List presets and exit.
    #[arg(long)]
    list_presets: bool,
    /// Print a JSON summary of rendered files.
    #[arg(long)]
    json: bool,
}

#[derive(clap::ValueEnum, Clone, Copy, Debug)]
enum Fmt {
    Pcm16,
    Float32,
}

fn params_for(cli: &Cli, seed: u64) -> Result<SynthParams> {
    let p = if let Some(path) = &cli.params {
        gdt_audio::common::read_toml::<SynthParams>(path)?
    } else {
        sfx_synth::preset(cli.preset.as_deref().unwrap_or("blip"), seed)?
    };
    sfx_synth::validate(&p)?;
    Ok(p)
}

fn run(cli: Cli) -> Result<bool> {
    if cli.list_presets {
        for p in sfx_synth::PRESETS {
            println!("{p}");
        }
        return Ok(true);
    }
    if cli.dump_params {
        print!("{}", toml::to_string(&params_for(&cli, cli.seed)?)?);
        return Ok(true);
    }
    let Some(output) = cli.output.clone() else {
        bail!("--output is required (or use --dump-params / --list-presets)");
    };
    if cli.variations == 0 || cli.repeat == 0 {
        bail!("--variations and --repeat must be >= 1");
    }
    if !(8000..=192_000).contains(&cli.sample_rate) {
        bail!("--sample-rate must be within 8000..192000");
    }
    let fmt = match cli.format {
        Fmt::Pcm16 => SampleFormat::Pcm16,
        Fmt::Float32 => SampleFormat::Float32,
    };
    let mut buf = Vec::new();
    let mut summary = Vec::new();
    for v in 0..cli.variations {
        let seed = cli.seed + v;
        let p = params_for(&cli, seed)?;
        sfx_synth::render_into(&p, cli.sample_rate, seed, &mut buf);
        let body = if cli.repeat > 1 {
            sfx_synth::sequence(&buf, cli.sample_rate, cli.repeat, 60.0 / cli.bpm.max(1.0))
        } else {
            buf.clone()
        };
        let pad = |ms: f32| (ms.max(0.0) / 1000.0 * cli.sample_rate as f32) as usize;
        let mut samples = vec![0.0f32; pad(cli.pad_start_ms)];
        samples.extend_from_slice(&body);
        samples.resize(samples.len() + pad(cli.pad_end_ms), 0.0);
        if cli.dc_offset != 0.0 {
            samples
                .iter_mut()
                .for_each(|s| *s = (*s + cli.dc_offset).clamp(-1.0, 1.0));
        }
        let wav = Wav::new(cli.sample_rate, 1, samples);
        let path = if cli.variations > 1 {
            let stem = output.file_stem().unwrap_or_default().to_string_lossy();
            output.with_file_name(format!("{stem}_{v:03}.wav"))
        } else {
            output.clone()
        };
        wav.save(&path, fmt)
            .with_context(|| format!("writing {}", path.display()))?;
        summary.push(serde_json::json!({
            "file": path.display().to_string(),
            "seed": seed,
            "duration_s": wav.duration_s(),
            "peak": wav.peak(),
        }));
        if !cli.json {
            println!(
                "wrote {} ({:.3} s, peak {:.3}, seed {seed})",
                path.display(),
                wav.duration_s(),
                wav.peak()
            );
        }
    }
    if cli.json {
        println!("{}", serde_json::to_string_pretty(&summary)?);
    }
    Ok(true)
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}
