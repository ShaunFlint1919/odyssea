//! Validate and render the plain-text ".rtm" tracker module format.

use clap::Parser;
use gdt_retro::common::{emit, finish, read_text, write_wav};
use gdt_retro::tracker::{parse, render};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    version,
    about = "Validate a plain-text tracker module (.rtm) and render it to WAV with pulse/triangle/noise/saw chip voices",
    long_about = "Checks directives, instruments, notes per channel type, effects, pattern lengths and the order list, \
reporting every problem with its line number. With --wav the song is rendered tick by tick \
(arpeggio, slides, volume decay, duty changes) using a seeded noise LFSR.\n\n\
Exit codes: 0 valid, 1 validation errors, 2 usage/IO error."
)]
struct Cli {
    module: PathBuf,
    /// Render to this WAV file (only when the module is valid).
    #[arg(long)]
    wav: Option<PathBuf>,
    #[arg(long, default_value_t = 22050)]
    rate: u32,
    /// Seed for the noise generators.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Treat warnings (e.g. unused patterns) as errors.
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    finish(real(Cli::parse()))
}

fn real(cli: Cli) -> anyhow::Result<bool> {
    anyhow::ensure!(
        (4000..=96000).contains(&cli.rate),
        "rate must be 4000..=96000"
    );
    let (m, diags) = parse(&read_text(&cli.module)?);
    let ok = !diags.iter().any(|d| d.error || cli.strict);
    let stats = match (&cli.wav, ok) {
        (Some(p), true) => {
            let (samples, st) = render(&m, cli.rate, cli.seed)?;
            write_wav(p, &samples, cli.rate)?;
            Some(st)
        }
        _ => None,
    };
    let v = serde_json::json!({
        "title": m.title, "channels": m.channels, "instruments": m.instruments.len(),
        "patterns": m.patterns.len(), "order": m.order.len(), "diagnostics": diags,
        "render": stats, "ok": ok,
    });
    emit(cli.json, &v, || {
        let mut s = format!(
            "'{}': {} channels, {} instruments, {} patterns, order length {}\n",
            m.title,
            m.channels.len(),
            m.instruments.len(),
            m.patterns.len(),
            m.order.len()
        );
        for d in &diags {
            let kind = if d.error { "error" } else { "warning" };
            if d.line > 0 {
                s.push_str(&format!("{kind}: line {}: {}\n", d.line, d.msg));
            } else {
                s.push_str(&format!("{kind}: {}\n", d.msg));
            }
        }
        if let Some(st) = &stats {
            s.push_str(&format!(
                "rendered {} rows / {} ticks = {:.2}s, notes per channel {:?}, peak {:.2}\n",
                st.rows_played, st.ticks, st.seconds, st.notes_per_channel, st.peak_before_clip
            ));
        }
        s.push_str(if ok { "OK\n" } else { "FAIL\n" });
        s
    });
    Ok(ok)
}
