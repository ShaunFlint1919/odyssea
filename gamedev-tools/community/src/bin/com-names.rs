//! com-names: username / clan-name validator.
//!
//! Checks length, per-script charset, mixed-script spoofing (TR39-style
//! single-script restriction), digit runs, impersonation of reserved and
//! staff names via confusable skeletons (substring or edit distance), the chat
//! blocklist after normalization, and confusable collisions inside the batch.

use anyhow::{Context, Result};
use clap::Parser;
use gdt_community::filter::{Action, Filter, FilterConfig};
use gdt_community::io::{emit, exit_with, read_text, read_toml, to_json_pretty};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "com-names",
    version,
    about = "Validate usernames / clan names: charset, scripts, impersonation, blocklist"
)]
struct Cli {
    /// Name policy (TOML).
    #[arg(long)]
    config: PathBuf,
    /// File with one name per line.
    #[arg(long)]
    input: Option<PathBuf>,
    /// Validate a single name.
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    out: Option<PathBuf>,
}

#[derive(Debug, Clone, Deserialize)]
struct Policy {
    min_len: usize,
    max_len: usize,
    #[serde(default = "d_scripts")]
    allowed_scripts: Vec<String>,
    #[serde(default)]
    allow_mixed_script: bool,
    #[serde(default)]
    allowed_punct: String,
    #[serde(default = "d_digits")]
    max_digit_run: usize,
    #[serde(default)]
    reserved: Vec<String>,
    #[serde(default)]
    staff: Vec<String>,
    #[serde(default = "d_dist")]
    max_distance: usize,
    #[serde(default)]
    filter: Option<String>,
}

fn d_scripts() -> Vec<String> {
    vec!["latin".into()]
}
fn d_digits() -> usize {
    4
}
fn d_dist() -> usize {
    1
}

/// Coarse Unicode script of a letter.
fn script(c: char) -> &'static str {
    match c as u32 {
        0x41..=0x5A | 0x61..=0x7A | 0xC0..=0x24F => "latin",
        0x370..=0x3FF => "greek",
        0x400..=0x52F => "cyrillic",
        0x3040..=0x30FF => "kana",
        0x4E00..=0x9FFF => "han",
        0xAC00..=0xD7AF => "hangul",
        _ => "other",
    }
}

/// Confusable skeleton (a TR39-inspired subset): every character maps to an
/// ASCII prototype, separators vanish, and multi-letter look-alikes fold.
pub fn skeleton(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let p = match c {
            'I' | '1' | '|' | 'ǀ' | 'Ι' | 'І' | 'ӏ' => 'l',
            '0' | 'O' | 'Ο' | 'О' => 'o',
            '5' => 's',
            '3' => 'e',
            '4' => 'a',
            '7' => 't',
            '_' | '-' | '.' | ' ' => continue,
            _ => match gdt_community::normalize::fold_char(c) {
                gdt_community::normalize::Fold::Sym(b) => b as char,
                _ => continue,
            },
        };
        out.push(p);
    }
    out.replace("rn", "m").replace("vv", "w").replace("cl", "d")
}

/// Levenshtein distance on chars.
fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

#[derive(Debug, Serialize)]
struct NameResult {
    name: String,
    skeleton: String,
    ok: bool,
    reasons: Vec<String>,
}

struct Validator {
    policy: Policy,
    protected: Vec<(String, String)>,
    filter: Option<Filter>,
}

impl Validator {
    fn new(policy: Policy, filter: Option<Filter>) -> Self {
        let protected = policy
            .reserved
            .iter()
            .chain(policy.staff.iter())
            .map(|r| (r.clone(), skeleton(r)))
            .collect();
        Validator {
            policy,
            protected,
            filter,
        }
    }

    fn check(&self, name: &str) -> NameResult {
        let p = &self.policy;
        let mut reasons = Vec::new();
        if name.trim() != name || name.contains("  ") {
            reasons.push("leading/trailing or doubled whitespace".to_string());
        }
        let len = name.chars().count();
        if len < p.min_len || len > p.max_len {
            reasons.push(format!(
                "length {len} outside {}..={}",
                p.min_len, p.max_len
            ));
        }
        let mut scripts: BTreeMap<&str, usize> = BTreeMap::new();
        let mut run = 0usize;
        let mut max_run = 0usize;
        for c in name.chars() {
            if c.is_ascii_digit() {
                run += 1;
                max_run = max_run.max(run);
                continue;
            }
            run = 0;
            if c.is_alphabetic() {
                let s = script(c);
                if !p.allowed_scripts.iter().any(|a| a == s) {
                    reasons.push(format!(
                        "character {c:?} (U+{:04X}) from disallowed script {s}",
                        c as u32
                    ));
                }
                *scripts.entry(s).or_default() += 1;
            } else if !p.allowed_punct.contains(c) {
                reasons.push(format!("character U+{:04X} not allowed", c as u32));
            }
        }
        if !p.allow_mixed_script && scripts.len() > 1 {
            let list: Vec<&str> = scripts.keys().copied().collect();
            reasons.push(format!(
                "mixed scripts ({}): possible spoofing",
                list.join("+")
            ));
        }
        if max_run > p.max_digit_run {
            reasons.push(format!("digit run of {max_run} > {}", p.max_digit_run));
        }
        let sk = skeleton(name);
        for (r, rs) in &self.protected {
            if rs.is_empty() {
                continue;
            }
            if sk.contains(rs.as_str()) {
                reasons.push(format!("impersonates protected name {r:?}"));
            } else if sk.chars().count() >= 5 && levenshtein(&sk, rs) <= p.max_distance {
                reasons.push(format!("too close to protected name {r:?}"));
            }
        }
        if let Some(f) = &self.filter {
            let v = f.check(name);
            if v.action >= Action::Flag {
                let cats: Vec<&str> = v.hits.iter().map(|h| h.category.as_str()).collect();
                reasons.push(format!("blocked term ({})", cats.join(",")));
            }
        }
        NameResult {
            name: name.to_string(),
            skeleton: sk,
            ok: reasons.is_empty(),
            reasons,
        }
    }

    /// Validates a batch, also flagging names confusable with an earlier one.
    fn check_batch(&self, names: &[String]) -> Vec<NameResult> {
        let mut seen: BTreeMap<String, String> = BTreeMap::new();
        names
            .iter()
            .map(|n| {
                let mut r = self.check(n);
                match seen.get(&r.skeleton) {
                    Some(first) if !r.skeleton.is_empty() => {
                        r.reasons
                            .push(format!("confusable with earlier name {first:?}"));
                        r.ok = false;
                    }
                    _ => {
                        seen.insert(r.skeleton.clone(), n.clone());
                    }
                }
                r
            })
            .collect()
    }
}

fn load(config: &Path) -> Result<Validator> {
    let policy: Policy = read_toml(config)?;
    let filter = match &policy.filter {
        Some(f) => {
            let path = config.parent().unwrap_or(Path::new(".")).join(f);
            let cfg: FilterConfig = read_toml(&path)?;
            Some(Filter::new(cfg)?)
        }
        None => None,
    };
    if policy.min_len == 0 || policy.min_len > policy.max_len {
        anyhow::bail!(
            "invalid length bounds {}..={}",
            policy.min_len,
            policy.max_len
        );
    }
    Ok(Validator::new(policy, filter))
}

fn run(cli: Cli) -> Result<bool> {
    let v = load(&cli.config)?;
    let names: Vec<String> = match (&cli.input, &cli.name) {
        (_, Some(n)) => vec![n.clone()],
        (Some(p), None) => read_text(p)?
            .lines()
            .filter(|l| !l.is_empty())
            .map(|l| l.to_string())
            .collect(),
        (None, None) => anyhow::bail!("give --input FILE or --name NAME"),
    };
    let results = v.check_batch(&names);
    let bad = results.iter().filter(|r| !r.ok).count();
    let text = if cli.json {
        to_json_pretty(
            &serde_json::json!({"checked": results.len(), "rejected": bad, "results": results}),
        )
    } else {
        let mut s = String::new();
        for r in &results {
            if r.ok {
                s.push_str(&format!("OK    {:?}\n", r.name));
            } else {
                s.push_str(&format!("REJECT {:?}: {}\n", r.name, r.reasons.join("; ")));
            }
        }
        s.push_str(&format!("{} name(s), {} rejected", results.len(), bad));
        s
    };
    emit(cli.out.as_deref(), &text)?;
    Ok(bad == 0)
}

fn main() -> ExitCode {
    exit_with(run(Cli::parse()).context("com-names failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validator() -> Validator {
        let policy: Policy = toml::from_str(
            "min_len=3\nmax_len=16\nallowed_scripts=[\"latin\",\"cyrillic\"]\nallowed_punct=\"_\"\nreserved=[\"admin\"]\nstaff=[\"nova_gm\"]\n",
        )
        .unwrap();
        Validator::new(policy, None)
    }

    #[test]
    fn skeletons_fold_confusables() {
        assert_eq!(skeleton("AdmIn"), skeleton("adm1n"));
        assert_eq!(skeleton("rnoderator"), "moderator");
        assert_eq!(skeleton("Nоva_GM"), "novagm"); // Cyrillic о
        assert_eq!(levenshtein("kitten", "sitting"), 3);
    }

    #[test]
    fn rejects_spoofs_and_accepts_plain() {
        let v = validator();
        assert!(v.check("StarFox").ok);
        assert!(v.check("Мария").ok);
        assert!(!v.check("pаypal").ok, "mixed script");
        assert!(!v.check("Adm1n").ok);
        assert!(!v.check("x_admin_x").ok);
        assert!(!v.check("ab").ok);
        let batch = v.check_batch(&["StarFox".into(), "starf0x".into()]);
        assert!(batch[0].ok && !batch[1].ok);
    }
}
