//! Voice-over manifest validation: line ids ↔ audio files ↔ subtitle text ↔
//! duration limits ↔ languages.

use crate::common::{AudioError, Result, Wav};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoManifest {
    pub languages: Vec<String>,
    /// Language other recordings are compared against (default: first language).
    #[serde(default)]
    pub reference_language: Option<String>,
    #[serde(default)]
    pub limits: Limits,
    #[serde(default, rename = "line")]
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub max_duration_s: f64,
    /// Maximum subtitle reading speed (characters per second of audio).
    pub max_chars_per_second: f64,
    /// Maximum duration ratio of a translation vs. the reference recording.
    pub max_length_ratio: f64,
    /// Files whose peak is below this level are considered silent.
    pub min_peak_db: f64,
    /// Required sample rate (0 = any).
    pub sample_rate: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_duration_s: 10.0,
            max_chars_per_second: 20.0,
            max_length_ratio: 1.4,
            min_peak_db: -40.0,
            sample_rate: 0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Line {
    pub id: String,
    #[serde(default)]
    pub speaker: String,
    /// Per-line duration limit overriding `limits.max_duration_s`.
    #[serde(default)]
    pub max_duration_s: Option<f64>,
    /// Subtitle text per language code.
    #[serde(default)]
    pub text: BTreeMap<String, String>,
}

/// Facts about one recording.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioInfo {
    pub duration_s: f64,
    pub sample_rate: u32,
    pub peak: f32,
}

impl AudioInfo {
    pub fn from_wav(w: &Wav) -> Self {
        AudioInfo {
            duration_s: w.duration_s(),
            sample_rate: w.sample_rate,
            peak: w.peak(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Debug, Clone, Serialize)]
pub struct Issue {
    pub severity: Severity,
    pub code: &'static str,
    pub line: String,
    pub language: String,
    pub message: String,
}

/// Recordings found on disk: language -> (line id -> info).
pub type Found = BTreeMap<String, BTreeMap<String, AudioInfo>>;

/// Scan `<root>/<lang>/*.wav` for every manifest language.
pub fn scan(root: &Path, languages: &[String]) -> Result<Found> {
    let mut found = Found::new();
    for lang in languages {
        let dir = root.join(lang);
        let mut map = BTreeMap::new();
        if dir.is_dir() {
            let rd = std::fs::read_dir(&dir).map_err(|source| AudioError::Io {
                path: dir.display().to_string(),
                source,
            })?;
            for ent in rd.flatten() {
                let p = ent.path();
                if p.extension().and_then(|e| e.to_str()) == Some("wav") {
                    let id = p
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    map.insert(id, AudioInfo::from_wav(&Wav::load(&p)?));
                }
            }
        }
        found.insert(lang.clone(), map);
    }
    Ok(found)
}

/// Validate the manifest against the recordings that exist.
pub fn check(m: &VoManifest, found: &Found) -> Vec<Issue> {
    let mut issues = Vec::new();
    let mut push = |severity, code, line: &str, lang: &str, message: String| {
        issues.push(Issue {
            severity,
            code,
            line: line.to_string(),
            language: lang.to_string(),
            message,
        })
    };
    use Severity::*;
    let langs: HashSet<&str> = m.languages.iter().map(|s| s.as_str()).collect();
    if m.languages.is_empty() {
        push(
            Error,
            "no_languages",
            "",
            "",
            "manifest lists no languages".into(),
        );
    }
    let reference = m
        .reference_language
        .clone()
        .or_else(|| m.languages.first().cloned())
        .unwrap_or_default();
    if !reference.is_empty() && !langs.contains(reference.as_str()) {
        push(
            Error,
            "unknown_language",
            "",
            &reference,
            "reference language is not listed".into(),
        );
    }
    let mut ids = HashSet::new();
    let empty = BTreeMap::new();
    for line in &m.lines {
        if !ids.insert(line.id.as_str()) {
            push(
                Error,
                "duplicate_id",
                &line.id,
                "",
                "line id appears more than once".into(),
            );
            continue;
        }
        for lang in line.text.keys() {
            if !langs.contains(lang.as_str()) {
                push(
                    Error,
                    "unknown_language",
                    &line.id,
                    lang,
                    "subtitle for a language not in the manifest".into(),
                );
            }
        }
        let limit = line.max_duration_s.unwrap_or(m.limits.max_duration_s);
        let ref_dur = found
            .get(&reference)
            .and_then(|f| f.get(&line.id))
            .map(|i| i.duration_s);
        for lang in &m.languages {
            let text = line.text.get(lang).map(|t| t.trim()).unwrap_or("");
            if text.is_empty() {
                push(
                    Error,
                    "missing_text",
                    &line.id,
                    lang,
                    "no subtitle text".into(),
                );
            }
            let Some(info) = found.get(lang).unwrap_or(&empty).get(&line.id) else {
                push(
                    Error,
                    "missing_file",
                    &line.id,
                    lang,
                    format!("expected {lang}/{}.wav", line.id),
                );
                continue;
            };
            if limit > 0.0 && info.duration_s > limit {
                push(
                    Error,
                    "too_long",
                    &line.id,
                    lang,
                    format!("{:.2}s exceeds limit {limit:.2}s", info.duration_s),
                );
            }
            if m.limits.sample_rate != 0 && info.sample_rate != m.limits.sample_rate {
                push(
                    Error,
                    "sample_rate",
                    &line.id,
                    lang,
                    format!("{} Hz, expected {}", info.sample_rate, m.limits.sample_rate),
                );
            }
            let peak_db = crate::common::lin_to_db(info.peak as f64);
            if peak_db < m.limits.min_peak_db {
                push(
                    Error,
                    "silent",
                    &line.id,
                    lang,
                    format!(
                        "peak {} dBFS below {}",
                        crate::common::fmt_db(peak_db),
                        m.limits.min_peak_db
                    ),
                );
            } else if info.peak >= 0.999 {
                push(
                    Warning,
                    "clipping",
                    &line.id,
                    lang,
                    "peak at full scale".into(),
                );
            }
            let chars = text.chars().count() as f64;
            if m.limits.max_chars_per_second > 0.0
                && info.duration_s > 0.0
                && chars / info.duration_s > m.limits.max_chars_per_second
            {
                push(
                    Warning,
                    "reading_speed",
                    &line.id,
                    lang,
                    format!(
                        "{:.1} chars/s exceeds {:.1} (subtitle too fast to read)",
                        chars / info.duration_s,
                        m.limits.max_chars_per_second
                    ),
                );
            }
            if let (Some(r), true) = (
                ref_dur,
                lang != &reference && m.limits.max_length_ratio > 0.0,
            ) {
                if r > 0.0 && info.duration_s / r > m.limits.max_length_ratio {
                    push(
                        Warning,
                        "length_ratio",
                        &line.id,
                        lang,
                        format!(
                            "{:.2}x the {reference} recording (max {:.2}x)",
                            info.duration_s / r,
                            m.limits.max_length_ratio
                        ),
                    );
                }
            }
        }
    }
    for (lang, files) in found {
        for id in files.keys() {
            if !ids.contains(id.as_str()) {
                push(
                    Warning,
                    "extra_file",
                    id,
                    lang,
                    "recording has no manifest line".into(),
                );
            }
        }
    }
    issues.sort_by(|a, b| {
        b.severity
            .cmp(&a.severity)
            .then(a.line.cmp(&b.line))
            .then(a.language.cmp(&b.language))
    });
    issues
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> VoManifest {
        toml::from_str(
            r#"
languages = ["en", "fr"]
[limits]
max_duration_s = 3.0
[[line]]
id = "a"
text = { en = "Hello there", fr = "Bonjour" }
[[line]]
id = "b"
max_duration_s = 1.0
text = { en = "Bye" }
"#,
        )
        .unwrap()
    }

    fn info(d: f64) -> AudioInfo {
        AudioInfo {
            duration_s: d,
            sample_rate: 44100,
            peak: 0.5,
        }
    }

    #[test]
    fn clean_set_passes() {
        let mut m = manifest();
        m.lines[1].text.insert("fr".into(), "Salut".into());
        let mut f = Found::new();
        f.insert(
            "en".into(),
            [("a".into(), info(2.0)), ("b".into(), info(0.8))].into(),
        );
        f.insert(
            "fr".into(),
            [("a".into(), info(2.2)), ("b".into(), info(0.9))].into(),
        );
        assert!(check(&m, &f).is_empty(), "{:?}", check(&m, &f));
    }

    #[test]
    fn reports_missing_extra_long_and_ratio() {
        let m = manifest();
        let mut f = Found::new();
        f.insert(
            "en".into(),
            [
                ("a".into(), info(1.0)),
                ("b".into(), info(1.5)),
                ("zzz".into(), info(1.0)),
            ]
            .into(),
        );
        f.insert("fr".into(), [("a".into(), info(2.0))].into());
        let codes: Vec<&str> = check(&m, &f).iter().map(|i| i.code).collect();
        for c in [
            "missing_text",
            "missing_file",
            "too_long",
            "extra_file",
            "length_ratio",
        ] {
            assert!(codes.contains(&c), "missing {c} in {codes:?}");
        }
    }
}
