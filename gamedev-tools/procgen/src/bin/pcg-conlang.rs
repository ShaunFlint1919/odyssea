//! pcg-conlang: seeded naming languages with lexicon, affixes and glossed names.

use anyhow::{Context, Result};
use clap::Parser;
use gdt_procgen::cli::{emit, exit_with, load_doc, Outcome};
use gdt_procgen::conlang::{generate, Phonology, GLOSSES};
use gdt_procgen::rng::Rng;
use std::path::PathBuf;
use std::process::ExitCode;

/// Generate a consistent naming language: phonology (random from the seed or
/// from a TOML/JSON file), a homophone-free lexicon, plural/genitive/place/
/// person affixes, and glossed place/person/title names.
///
/// Exit codes: 0 ok, 1 invalid phonology, lexicon could not be made
/// homophone-free, or too few names fit --max-name-len; 2 usage/IO error.
#[derive(Parser, Debug)]
#[command(name = "pcg-conlang", version)]
struct Args {
    /// Phonology file (TOML/JSON); default: derived from --seed.
    #[arg(long)]
    phonology: Option<PathBuf>,
    /// Concept list (one gloss per line); default: 48 built-in concepts.
    #[arg(long)]
    glosses: Option<PathBuf>,
    #[arg(short = 'n', long, default_value_t = 12)]
    names: usize,
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Attempts per word before giving up.
    #[arg(long, default_value_t = 400)]
    attempts: usize,
    /// Longest generated name (characters); fewer names are produced if too strict.
    #[arg(long, default_value_t = 12)]
    max_name_len: usize,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    out: Option<PathBuf>,
}

fn run(a: Args) -> Result<Outcome> {
    let phon: Phonology = match &a.phonology {
        Some(p) => load_doc(p).with_context(|| format!("loading {}", p.display()))?,
        None => Phonology::random(&mut Rng::new(a.seed).fork(0xC0)),
    };
    let problems = phon.validate();
    if !problems.is_empty() {
        for p in &problems {
            eprintln!("problem: {p}");
        }
        return Ok(Outcome::Fail);
    }
    let glosses: Vec<String> = match &a.glosses {
        Some(p) => std::fs::read_to_string(p)
            .with_context(|| format!("reading {}", p.display()))?
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect(),
        None => GLOSSES.iter().map(|s| s.to_string()).collect(),
    };
    anyhow::ensure!(glosses.len() >= 2, "need at least two glosses");
    let lang = match generate(
        phon,
        &glosses,
        a.names,
        a.seed,
        a.attempts.max(4),
        a.max_name_len,
    ) {
        Ok(l) => l,
        Err(gdt_procgen::Error::Constraint(m)) => {
            eprintln!("pcg-conlang: {m}");
            return Ok(Outcome::Fail);
        }
        Err(e) => return Err(e.into()),
    };
    if lang.names.len() < a.names {
        eprintln!(
            "pcg-conlang: only {} of {} names fit --max-name-len {}",
            lang.names.len(),
            a.names,
            a.max_name_len
        );
    }
    let complete = lang.names.len() == a.names;
    let text = if a.json {
        serde_json::to_string_pretty(&lang)? + "\n"
    } else {
        let p = &lang.phonology;
        let mut s = format!(
            "consonants: {}\nvowels: {}\nliquids: {}  codas: {}\npatterns: {}\n",
            p.consonants.join(" "),
            p.vowels.join(" "),
            p.liquids.join(" "),
            p.codas.join(" "),
            p.patterns
                .iter()
                .map(|(x, _)| x.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        );
        s.push_str(&format!(
            "affixes: {}\n",
            lang.morphology
                .iter()
                .map(|(k, v)| format!("{k}=-{v}"))
                .collect::<Vec<_>>()
                .join(" ")
        ));
        for (g, w) in &lang.lexicon {
            s.push_str(&format!("  {w:<12} {g}\n"));
        }
        for n in &lang.names {
            s.push_str(&format!("{:<16} '{}' ({})\n", n.name, n.gloss, n.kind));
        }
        s
    };
    emit(a.out.as_deref(), &text)?;
    Ok(Outcome::from_ok(complete))
}

fn main() -> ExitCode {
    exit_with(run(Args::parse()))
}
