//! `ui-loc-check`: validate translated string tables against the source table.

use crate::common::{grapheme_len, placeholders, Issue, Placeholder, StringTable};
use std::collections::{BTreeMap, BTreeSet};

/// Per-key length limits, loaded from JSON: `{ "menu.play": 12, ... }`
/// or `{ "menu.play": { "max_chars": 12 } }`.
#[derive(Debug, Clone, Default)]
pub struct Limits {
    pub max_chars: BTreeMap<String, usize>,
}

impl Limits {
    pub fn from_json(v: &serde_json::Value) -> Result<Self, String> {
        let obj = v.as_object().ok_or("limits must be a JSON object")?;
        let mut max_chars = BTreeMap::new();
        for (k, val) in obj {
            let n = match val {
                serde_json::Value::Number(n) => n.as_u64(),
                serde_json::Value::Object(o) => o.get("max_chars").and_then(|x| x.as_u64()),
                _ => None,
            }
            .ok_or_else(|| format!("limit for '{k}' must be a number or {{max_chars}}"))?;
            max_chars.insert(k.clone(), n as usize);
        }
        Ok(Limits { max_chars })
    }
}

/// Options for a check run.
#[derive(Debug, Clone)]
pub struct Options {
    /// Warn when a translation is longer than `source * ratio` (graphemes).
    pub max_expansion: f64,
    /// Strings shorter than this are exempt from the expansion warning.
    pub expansion_min_len: usize,
    /// Keys allowed to be identical to the source (brand names, "OK").
    pub allow_identical: BTreeSet<String>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            max_expansion: 1.5,
            expansion_min_len: 8,
            allow_identical: BTreeSet::new(),
        }
    }
}

/// Count of each placeholder (multiset) for comparison.
fn multiset(p: &[Placeholder]) -> BTreeMap<String, usize> {
    let mut m = BTreeMap::new();
    for x in p {
        // Positional printf (%1$s) and plain (%s) of the same type are compatible
        // only when identical, so compare the literal form.
        *m.entry(x.to_string()).or_insert(0) += 1;
    }
    m
}

/// Check whether a string's tags are balanced (`<b>..</b>`), ignoring
/// self-closing-like known tags such as `<br>`.
pub fn unbalanced_tags(s: &str) -> Vec<String> {
    let mut stack: Vec<String> = Vec::new();
    let mut problems = Vec::new();
    // Preserve source order: re-scan rather than using sorted placeholders().
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '<' {
            let mut j = i + 1;
            let closing = chars.get(j) == Some(&'/');
            if closing {
                j += 1;
            }
            let st = j;
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            let name: String = chars[st..j].iter().collect();
            let mut k = j;
            while k < chars.len() && chars[k] != '>' {
                k += 1;
            }
            if !name.is_empty() && k < chars.len() {
                let self_close = k > 0 && chars[k - 1] == '/';
                if closing {
                    match stack.pop() {
                        Some(open) if open == name => {}
                        Some(open) => problems.push(format!("</{name}> closes <{open}>")),
                        None => problems.push(format!("</{name}> without opening tag")),
                    }
                } else if !self_close && name != "br" && name != "sprite" && name != "img" {
                    stack.push(name);
                }
                i = k + 1;
                continue;
            }
        }
        i += 1;
    }
    for open in stack {
        problems.push(format!("<{open}> is never closed"));
    }
    problems
}

/// The human-language part of a string (placeholders, tags and escapes removed).
pub fn prose(s: &str) -> String {
    crate::pseudo_loc::segment(s)
        .into_iter()
        .filter_map(|g| match g {
            crate::pseudo_loc::Segment::Text(t) => Some(t),
            crate::pseudo_loc::Segment::Token(_) => None,
        })
        .collect()
}

/// True if a string has enough prose that an identical translation is suspicious.
fn needs_translation(src: &str) -> bool {
    let p = prose(src);
    p.chars().filter(|c| c.is_alphabetic()).count() > 3
}

/// Compare one target table against the source.
pub fn check_table(
    source: &StringTable,
    target: &StringTable,
    lang: &str,
    limits: &Limits,
    opts: &Options,
) -> Vec<Issue> {
    let mut issues = Vec::new();
    for (key, src) in source {
        let loc = format!("{lang}:{key}");
        let Some(tr) = target.get(key) else {
            issues.push(Issue::error("missing", loc, "key missing from translation"));
            continue;
        };
        if tr.trim().is_empty() && !src.trim().is_empty() {
            issues.push(Issue::error("empty", loc, "translation is empty"));
            continue;
        }
        let sp = multiset(&placeholders(src));
        let tp = multiset(&placeholders(tr));
        if sp != tp {
            let missing: Vec<_> = sp
                .iter()
                .filter(|(k, n)| tp.get(*k).copied().unwrap_or(0) < **n)
                .map(|(k, _)| k.clone())
                .collect();
            let extra: Vec<_> = tp
                .iter()
                .filter(|(k, n)| sp.get(*k).copied().unwrap_or(0) < **n)
                .map(|(k, _)| k.clone())
                .collect();
            issues.push(Issue::error(
                "placeholder",
                loc.clone(),
                format!(
                    "placeholder mismatch: missing [{}], unexpected [{}]",
                    missing.join(" "),
                    extra.join(" ")
                ),
            ));
        }
        for p in unbalanced_tags(tr) {
            issues.push(Issue::error("markup", loc.clone(), p));
        }
        if tr == src && !opts.allow_identical.contains(key) && needs_translation(src) {
            issues.push(Issue::warning(
                "untranslated",
                loc.clone(),
                format!("identical to source: \"{src}\""),
            ));
        }
        let tl = grapheme_len(tr);
        let sl = grapheme_len(src);
        if let Some(max) = limits.max_chars.get(key) {
            if tl > *max {
                issues.push(Issue::error(
                    "too-long",
                    loc.clone(),
                    format!("{tl} chars exceeds limit {max}"),
                ));
            }
        } else if sl >= opts.expansion_min_len && (tl as f64) > (sl as f64) * opts.max_expansion {
            issues.push(Issue::warning(
                "expansion",
                loc.clone(),
                format!(
                    "{tl} chars is {:.0}% of source ({sl}); limit {:.0}%",
                    100.0 * tl as f64 / sl as f64,
                    100.0 * opts.max_expansion
                ),
            ));
        }
    }
    for key in target.keys() {
        if !source.contains_key(key) {
            issues.push(Issue::warning(
                "extra",
                format!("{lang}:{key}"),
                "key not present in source table (stale?)",
            ));
        }
    }
    issues
}

/// Coverage statistics for a language.
#[derive(Debug, serde::Serialize)]
pub struct Coverage {
    pub lang: String,
    pub total: usize,
    pub translated: usize,
    pub percent: f64,
}

pub fn coverage(source: &StringTable, target: &StringTable, lang: &str) -> Coverage {
    let total = source.len();
    let translated = source
        .iter()
        .filter(|(k, v)| {
            target
                .get(*k)
                .map(|t| !t.trim().is_empty() && (t != *v || !needs_translation(v)))
                .unwrap_or(false)
        })
        .count();
    Coverage {
        lang: lang.to_string(),
        total,
        translated,
        percent: if total == 0 {
            100.0
        } else {
            100.0 * translated as f64 / total as f64
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(pairs: &[(&str, &str)]) -> StringTable {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn detects_missing_extra_and_placeholders() {
        let src = t(&[
            ("a", "Hello {name}"),
            ("b", "Score: %d"),
            ("c", "Quit game"),
        ]);
        let tr = t(&[("a", "Bonjour {nom}"), ("b", "Score : %d"), ("z", "x")]);
        let issues = check_table(&src, &tr, "fr", &Limits::default(), &Options::default());
        let codes: Vec<_> = issues.iter().map(|i| i.code.as_str()).collect();
        assert!(codes.contains(&"missing"));
        assert!(codes.contains(&"extra"));
        assert!(codes.contains(&"placeholder"));
        assert!(!issues.iter().any(|i| i.location == "fr:b"));
    }

    #[test]
    fn length_limits_and_expansion_use_graphemes() {
        let src = t(&[("play", "Play"), ("long", "Continue game")]);
        let tr = t(&[
            ("play", "Lancer la partie"),
            ("long", "Weiterspielen des gespeicherten Spiels"),
        ]);
        let mut lim = Limits::default();
        lim.max_chars.insert("play".into(), 10);
        let issues = check_table(&src, &tr, "de", &lim, &Options::default());
        assert!(issues.iter().any(|i| i.code == "too-long"));
        assert!(issues.iter().any(|i| i.code == "expansion"));
        // Combining accents do not count toward length.
        let tr2 = t(&[
            ("play", "Jouer\u{0301}\u{0301}\u{0301}\u{0301}\u{0301}x"),
            ("long", "Continuer"),
        ]);
        let issues2 = check_table(&src, &tr2, "fr", &lim, &Options::default());
        assert!(!issues2.iter().any(|i| i.code == "too-long"));
    }

    #[test]
    fn markup_balance() {
        assert!(unbalanced_tags("<b>bold</b> <br>").is_empty());
        assert_eq!(unbalanced_tags("<b>bold</i>").len(), 1);
        assert_eq!(unbalanced_tags("<b>x").len(), 1);
    }

    #[test]
    fn coverage_counts() {
        let src = t(&[("a", "Hello there"), ("b", "OK")]);
        let tr = t(&[("a", "Hello there"), ("b", "OK")]);
        let c = coverage(&src, &tr, "fr");
        assert_eq!(c.translated, 1);
        assert_eq!(prose("{current}/{max} <b>hp</b>"), "/ hp");
        assert!(!needs_translation("{current}/{max}"));
    }
}
