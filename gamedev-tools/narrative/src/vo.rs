//! Voice-over coverage: dialogue line → recorded takes per language, bark
//! matrix per character/context, and line/word budgets for recording sessions.

use crate::common::{locate, Diag};
use crate::script::{Stmt, Story};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Deserialize)]
pub struct Recorded {
    pub lang: String,
    pub ids: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct BarkRules {
    #[serde(default)]
    pub contexts: Vec<String>,
    #[serde(default)]
    pub characters: Vec<String>,
    #[serde(default)]
    pub min_per_context: usize,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Bark {
    pub character: String,
    pub context: String,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VoManifest {
    /// Language → required coverage fraction (0..1).
    pub languages: BTreeMap<String, f64>,
    #[serde(default = "d_wpm")]
    pub words_per_minute: f64,
    #[serde(default = "d_session")]
    pub session_minutes: f64,
    #[serde(default = "d_retake")]
    pub retake_factor: f64,
    pub max_words_per_line: Option<usize>,
    #[serde(default)]
    pub recorded: Vec<Recorded>,
    #[serde(default)]
    pub barks: BarkRules,
    #[serde(default, rename = "bark")]
    pub bark_lines: Vec<Bark>,
}
fn d_wpm() -> f64 {
    140.0
}
fn d_session() -> f64 {
    180.0
}
fn d_retake() -> f64 {
    1.5
}

#[derive(Debug, Clone, Serialize)]
pub struct VoLine {
    pub id: String,
    pub speaker: String,
    pub words: usize,
    pub file: String,
    pub line: usize,
}

/// Collect speaker lines (narration is never voiced) from compiled stories.
pub fn collect_lines(stories: &[Story]) -> Vec<VoLine> {
    let mut out = Vec::new();
    for s in stories {
        for (_, st) in s.lines() {
            if let Stmt::Say {
                id,
                speaker: Some(sp),
                text,
                line,
            } = st
            {
                out.push(VoLine {
                    id: id.clone(),
                    speaker: sp.clone(),
                    words: text.split_whitespace().count(),
                    file: s.source.clone(),
                    line: *line,
                });
            }
        }
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct LangCoverage {
    pub lang: String,
    pub recorded: usize,
    pub total: usize,
    pub coverage: f64,
    pub required: f64,
    pub missing: Vec<String>,
    pub remaining_minutes: f64,
    pub remaining_sessions: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct CharacterBudget {
    pub character: String,
    pub lines: usize,
    pub words: usize,
    pub minutes_per_language: f64,
    pub barks: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct VoReport {
    pub languages: Vec<LangCoverage>,
    pub characters: Vec<CharacterBudget>,
}

pub fn analyze(
    lines: &[VoLine],
    m: &VoManifest,
    manifest_file: &str,
    manifest_text: &str,
) -> (VoReport, Vec<Diag>) {
    let mut d = Vec::new();
    let minutes = |words: usize| words as f64 / m.words_per_minute.max(1.0) * m.retake_factor;
    let mut ids: BTreeMap<&str, &VoLine> = BTreeMap::new();
    for l in lines {
        if ids.insert(&l.id, l).is_some() {
            d.push(
                Diag::error(
                    "V101",
                    format!("line id '{}' used by more than one script line", l.id),
                )
                .at(&l.file, Some(l.line)),
            );
        }
        if let Some(max) = m.max_words_per_line {
            if l.words > max {
                d.push(
                    Diag::warning(
                        "V102",
                        format!(
                            "line '{}' has {} words (max {max}); split it for recording",
                            l.id, l.words
                        ),
                    )
                    .at(&l.file, Some(l.line)),
                );
            }
        }
    }
    let lang_line = manifest_text
        .lines()
        .position(|l| l.trim_start().starts_with("languages"))
        .map(|i| i + 1);
    let mut languages = Vec::new();
    for (lang, required) in &m.languages {
        let mut rec: BTreeSet<&str> = BTreeSet::new();
        for r in m.recorded.iter().filter(|r| &r.lang == lang) {
            for id in &r.ids {
                if ids.contains_key(id.as_str()) {
                    rec.insert(id);
                } else {
                    d.push(
                        Diag::warning(
                            "V103",
                            format!(
                                "[{lang}] recording '{id}' matches no script line (orphan take)"
                            ),
                        )
                        .at(manifest_file, locate(manifest_text, "lang", lang)),
                    );
                }
            }
        }
        let missing: Vec<&VoLine> = ids
            .values()
            .filter(|l| !rec.contains(l.id.as_str()))
            .copied()
            .collect();
        let total = ids.len();
        let coverage = if total == 0 {
            1.0
        } else {
            rec.len() as f64 / total as f64
        };
        let remaining_minutes = minutes(missing.iter().map(|l| l.words).sum());
        if coverage + 1e-9 < *required {
            d.push(
                Diag::error(
                    "V104",
                    format!(
                        "[{lang}] VO coverage {:.1}% below required {:.1}% ({} lines missing)",
                        coverage * 100.0,
                        required * 100.0,
                        missing.len()
                    ),
                )
                .at(manifest_file, lang_line),
            );
        }
        languages.push(LangCoverage {
            lang: lang.clone(),
            recorded: rec.len(),
            total,
            coverage,
            required: *required,
            missing: missing.iter().map(|l| l.id.clone()).collect(),
            remaining_minutes,
            remaining_sessions: (remaining_minutes / m.session_minutes.max(1.0)).ceil() as u32,
        });
    }
    for r in &m.recorded {
        if !m.languages.contains_key(&r.lang) {
            d.push(
                Diag::warning(
                    "V105",
                    format!("recordings for undeclared language '{}'", r.lang),
                )
                .at(manifest_file, locate(manifest_text, "lang", &r.lang)),
            );
        }
    }
    // Characters: dialogue budget + bark matrix.
    let mut chars: BTreeMap<String, CharacterBudget> = BTreeMap::new();
    let entry = |c: &str, chars: &mut BTreeMap<String, CharacterBudget>| {
        chars
            .entry(c.to_string())
            .or_insert_with(|| CharacterBudget {
                character: c.to_string(),
                lines: 0,
                words: 0,
                minutes_per_language: 0.0,
                barks: BTreeMap::new(),
            });
    };
    for l in ids.values() {
        entry(&l.speaker, &mut chars);
        let c = chars.get_mut(&l.speaker).expect("inserted");
        c.lines += 1;
        c.words += l.words;
    }
    let ctx: BTreeSet<&str> = m.barks.contexts.iter().map(String::as_str).collect();
    for b in &m.bark_lines {
        if !ctx.is_empty() && !ctx.contains(b.context.as_str()) {
            d.push(
                Diag::warning(
                    "V106",
                    format!(
                        "bark context '{}' for {} is not declared",
                        b.context, b.character
                    ),
                )
                .at(manifest_file, locate(manifest_text, "context", &b.context)),
            );
        }
        entry(&b.character, &mut chars);
        let c = chars.get_mut(&b.character).expect("inserted");
        *c.barks.entry(b.context.clone()).or_default() += b.lines.len();
        c.words += b
            .lines
            .iter()
            .map(|x| x.split_whitespace().count())
            .sum::<usize>();
    }
    for c in chars.values_mut() {
        c.minutes_per_language = minutes(c.words);
    }
    let barkers: Vec<String> = if m.barks.characters.is_empty() {
        m.bark_lines
            .iter()
            .map(|b| b.character.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    } else {
        m.barks.characters.clone()
    };
    for who in &barkers {
        for cx in &m.barks.contexts {
            let n = chars
                .get(who)
                .and_then(|c| c.barks.get(cx))
                .copied()
                .unwrap_or(0);
            if n < m.barks.min_per_context {
                d.push(
                    Diag::error(
                        "V107",
                        format!(
                            "{who} has {n} '{cx}' barks (need {})",
                            m.barks.min_per_context
                        ),
                    )
                    .at(manifest_file, None),
                );
            }
        }
    }
    (
        VoReport {
            languages,
            characters: chars.into_values().collect(),
        },
        d,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::compile;

    fn lines() -> Vec<VoLine> {
        let s = compile("== a\n@Wren: one two three #w1\nnarration is not voiced\n@Ibbet: four five #i1\n-> END\n", "a.tide").story.unwrap();
        collect_lines(&[s])
    }

    #[test]
    fn coverage_per_language() {
        let m: VoManifest = toml::from_str(
            "languages = { en = 1.0, fr = 0.5 }\nwords_per_minute = 60\nretake_factor = 1.0\n[[recorded]]\nlang = \"en\"\nids = [\"w1\", \"i1\"]\n[[recorded]]\nlang = \"fr\"\nids = [\"w1\", \"old\"]\n",
        )
        .unwrap();
        let (r, d) = analyze(&lines(), &m, "vo.toml", "");
        assert!(d.iter().all(|x| !x.is_error()), "{d:?}");
        assert!(d.iter().any(|x| x.code == "V103"));
        let fr = r.languages.iter().find(|l| l.lang == "fr").unwrap();
        assert_eq!(fr.missing, vec!["i1"]);
        assert!((fr.remaining_minutes - 2.0 / 60.0).abs() < 1e-9);
        assert_eq!(r.characters.len(), 2);
    }

    #[test]
    fn missing_coverage_and_barks_fail() {
        let m: VoManifest = toml::from_str(
            "languages = { en = 1.0 }\n[barks]\ncontexts = [\"hurt\", \"idle\"]\nmin_per_context = 2\n[[bark]]\ncharacter = \"Wren\"\ncontext = \"hurt\"\nlines = [\"Ow\", \"Ngh\"]\n",
        )
        .unwrap();
        let (_, d) = analyze(&lines(), &m, "vo.toml", "");
        let codes: Vec<&str> = d.iter().map(|x| x.code.as_str()).collect();
        assert!(codes.contains(&"V104"));
        assert_eq!(codes.iter().filter(|c| **c == "V107").count(), 1);
    }
}
