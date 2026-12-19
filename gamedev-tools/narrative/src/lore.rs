//! Lore consistency linter for markdown documents: glossary spellings,
//! event dates, timeline ordering and character ages across documents.

use crate::common::{locate, Diag};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, Deserialize)]
pub struct Term {
    pub canonical: String,
    #[serde(default)]
    pub forbidden: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Character {
    pub name: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub born: Option<i64>,
    pub died: Option<i64>,
    #[serde(default)]
    pub forbidden: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Event {
    pub id: String,
    pub name: String,
    pub year: i64,
    /// Ids of events that must happen no later than this one.
    #[serde(default)]
    pub after: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Glossary {
    /// Calendar suffix used after years, e.g. "AT" for "1019 AT".
    #[serde(default = "d_era")]
    pub era: String,
    #[serde(default, rename = "term")]
    pub terms: Vec<Term>,
    #[serde(default, rename = "character")]
    pub characters: Vec<Character>,
    #[serde(default, rename = "event")]
    pub events: Vec<Event>,
}
fn d_era() -> String {
    "AT".into()
}

/// Find whole-word occurrences of `needle` in `hay` (ASCII case-insensitive unless `exact`).
pub fn find_word(hay: &str, needle: &str, exact: bool) -> Vec<usize> {
    if exact {
        word_hits(hay, needle).collect()
    } else {
        word_hits(&hay.to_ascii_lowercase(), &needle.to_ascii_lowercase()).collect()
    }
}

/// Whole-word occurrences of `n` in `h` (both already case-folded as
/// wanted), lazily, in the order [`find_word`] reports them. ASCII
/// lowercasing keeps byte offsets, so positions apply to the original line.
fn word_hits<'h>(h: &'h str, n: &'h str) -> impl Iterator<Item = usize> + 'h {
    let bytes = h.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut from = 0;
    std::iter::from_fn(move || {
        if n.is_empty() {
            return None;
        }
        while let Some(pos) = h[from..].find(n) {
            let s = from + pos;
            let e = s + n.len();
            from = s + n.len().max(1);
            let before_ok = s == 0 || !is_word(bytes[s - 1]);
            let after_ok = e >= bytes.len() || !is_word(bytes[e]);
            if before_ok && after_ok {
                return Some(s);
            }
        }
        None
    })
}

/// Years written as "<digits> <era>" on a line.
pub fn years(line: &str, era: &str) -> Vec<i64> {
    let toks: Vec<&str> = line
        .split_whitespace()
        .map(|t| t.trim_matches(|c: char| !c.is_alphanumeric()))
        .collect();
    toks.windows(2)
        .filter(|w| w[1] == era && !w[0].is_empty() && w[0].chars().all(|c| c.is_ascii_digit()))
        .filter_map(|w| w[0].parse().ok())
        .collect()
}

fn leading_num(s: &str) -> Option<i64> {
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Age stated next to a name occurrence: "Name, aged 17", "Name (17)", "17-year-old Name".
pub fn age_near(line: &str, start: usize, len: usize) -> Option<i64> {
    let rest = &line[start + len..];
    for p in [", aged ", " aged ", " ("] {
        if let Some(r) = rest.strip_prefix(p) {
            if let Some(n) = leading_num(r) {
                if p != " (" || r[n.to_string().len()..].starts_with(')') {
                    return Some(n);
                }
            }
        }
    }
    let before = line[..start].trim_end();
    let stem = before.strip_suffix("-year-old")?;
    let digits: String = stem
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    digits.parse().ok()
}

/// Context year declared in a document: `<!-- year: 1024 -->` or `year: 1024` front matter.
fn year_directive(line: &str) -> Option<i64> {
    let t = line
        .trim()
        .trim_start_matches("<!--")
        .trim_end_matches("-->")
        .trim();
    t.strip_prefix("year:").and_then(|r| r.trim().parse().ok())
}

#[derive(Debug, Clone, Serialize)]
pub struct AgeSighting {
    pub file: String,
    pub line: usize,
    pub year: i64,
    pub age: i64,
    pub implied_birth: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct LoreReport {
    pub documents: usize,
    pub lines: usize,
    pub ages: BTreeMap<String, Vec<AgeSighting>>,
}

/// Check glossary-internal consistency (event ordering, references).
pub fn check_glossary(g: &Glossary, file: &str, text: &str) -> Vec<Diag> {
    let mut d = Vec::new();
    let by_id: HashMap<&str, &Event> = g.events.iter().map(|e| (e.id.as_str(), e)).collect();
    for e in &g.events {
        for a in &e.after {
            match by_id.get(a.as_str()) {
                None => d.push(
                    Diag::error(
                        "L004",
                        format!("event '{}' is after unknown event '{a}'", e.id),
                    )
                    .at(file, locate(text, "id", &e.id)),
                ),
                Some(o) if o.year > e.year => d.push(
                    Diag::error(
                        "L003",
                        format!(
                            "timeline: '{}' ({}) must not precede '{}' ({})",
                            e.id, e.year, o.id, o.year
                        ),
                    )
                    .at(file, locate(text, "id", &e.id)),
                ),
                _ => {}
            }
        }
    }
    for c in &g.characters {
        if let (Some(b), Some(x)) = (c.born, c.died) {
            if x < b {
                d.push(
                    Diag::error(
                        "L009",
                        format!("character '{}' dies ({x}) before being born ({b})", c.name),
                    )
                    .at(file, locate(text, "name", &c.name)),
                );
            }
        }
    }
    d
}

/// Lint a set of (path, markdown text) documents against the glossary.
pub fn lint(g: &Glossary, docs: &[(String, String)]) -> (LoreReport, Vec<Diag>) {
    let mut d = Vec::new();
    let mut rep = LoreReport {
        documents: docs.len(),
        ..Default::default()
    };
    let mut forbidden: Vec<(&str, &str)> = Vec::new();
    for t in &g.terms {
        forbidden.extend(
            t.forbidden
                .iter()
                .map(|f| (f.as_str(), t.canonical.as_str())),
        );
    }
    for c in &g.characters {
        forbidden.extend(c.forbidden.iter().map(|f| (f.as_str(), c.name.as_str())));
    }
    // Needles case-folded once; each line is case-folded once (not once per
    // needle as `find_word` would).
    let forbidden: Vec<(&str, &str, bool, String)> = forbidden
        .into_iter()
        .map(|(bad, canon)| {
            let exact = bad.eq_ignore_ascii_case(canon);
            let needle = if exact {
                bad.to_string()
            } else {
                bad.to_ascii_lowercase()
            };
            (bad, canon, exact, needle)
        })
        .collect();
    let event_needles: Vec<String> = g
        .events
        .iter()
        .map(|e| e.name.to_ascii_lowercase())
        .collect();
    let mut lower = String::new();
    for (path, text) in docs {
        let mut ctx_year: Option<i64> = None;
        let mut last_heading_year: Option<(i64, usize)> = None;
        let mut in_code = false;
        for (i, line) in text.lines().enumerate() {
            let ln = i + 1;
            rep.lines += 1;
            if line.trim_start().starts_with("```") {
                in_code = !in_code;
                continue;
            }
            if in_code {
                continue;
            }
            if let Some(y) = year_directive(line) {
                ctx_year = Some(y);
                continue;
            }
            let ys = years(line, &g.era);
            if line.starts_with('#') {
                if let Some(&y) = ys.first() {
                    if let Some((prev, pl)) = last_heading_year {
                        if y < prev {
                            d.push(Diag::error("L008", format!("timeline out of order: {y} {} follows {prev} {} (line {pl})", g.era, g.era)).at(path, Some(ln)));
                        }
                    }
                    last_heading_year = Some((y, ln));
                    ctx_year = Some(y);
                }
            }
            lower.clear();
            lower.push_str(line);
            lower.make_ascii_lowercase();
            for (bad, canon, exact, needle) in &forbidden {
                let hay = if *exact { line } else { lower.as_str() };
                if word_hits(hay, needle).next().is_some() {
                    d.push(
                        Diag::error("L001", format!("forbidden spelling '{bad}', use '{canon}'"))
                            .at(path, Some(ln)),
                    );
                }
            }
            let mentioned: Vec<&Event> = g
                .events
                .iter()
                .zip(&event_needles)
                .filter(|(_, n)| word_hits(&lower, n).next().is_some())
                .map(|(e, _)| e)
                .collect();
            if let ([e], [y]) = (mentioned.as_slice(), ys.as_slice()) {
                if *y != e.year {
                    d.push(
                        Diag::error(
                            "L002",
                            format!("'{}' happened in {} {}, not {y}", e.name, e.year, g.era),
                        )
                        .at(path, Some(ln)),
                    );
                }
            }
            for c in &g.characters {
                let names = std::iter::once(&c.name).chain(c.aliases.iter());
                let mut age = None;
                for n in names {
                    if let Some(a) = word_hits(line, n).find_map(|s| age_near(line, s, n.len())) {
                        age = Some(a);
                        break;
                    }
                }
                let Some(age) = age else { continue };
                let Some(year) = ctx_year else {
                    d.push(
                        Diag::warning(
                            "L010",
                            format!(
                                "age given for {} but the document has no year context",
                                c.name
                            ),
                        )
                        .at(path, Some(ln)),
                    );
                    continue;
                };
                if let Some(b) = c.born {
                    if (year - b - age).abs() > 1 {
                        d.push(
                            Diag::error(
                                "L005",
                                format!(
                                    "{} is {} in {year}, not {age} (born {b})",
                                    c.name,
                                    year - b,
                                ),
                            )
                            .at(path, Some(ln)),
                        );
                    }
                }
                if c.died.is_some_and(|x| year > x) {
                    d.push(
                        Diag::error(
                            "L007",
                            format!(
                                "{} is given an age in {year} but died in {}",
                                c.name,
                                c.died.unwrap_or(0)
                            ),
                        )
                        .at(path, Some(ln)),
                    );
                }
                rep.ages
                    .entry(c.name.clone())
                    .or_default()
                    .push(AgeSighting {
                        file: path.clone(),
                        line: ln,
                        year,
                        age,
                        implied_birth: year - age,
                    });
            }
        }
    }
    // Cross-document age consistency (also covers characters without a canonical birth year).
    for (name, sightings) in &rep.ages {
        let (lo, hi) = sightings.iter().fold((i64::MAX, i64::MIN), |(lo, hi), s| {
            (lo.min(s.implied_birth), hi.max(s.implied_birth))
        });
        if hi - lo > 1 {
            let first = sightings
                .iter()
                .find(|s| s.implied_birth == lo)
                .expect("non-empty");
            let last = sightings
                .iter()
                .find(|s| s.implied_birth == hi)
                .expect("non-empty");
            d.push(
                Diag::error(
                    "L006",
                    format!(
                        "{name}'s ages disagree across documents: born ~{lo} per {}:{} but ~{hi} per {}:{}",
                        first.file, first.line, last.file, last.line
                    ),
                )
                .at(&last.file, Some(last.line)),
            );
        }
    }
    (rep, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glossary() -> Glossary {
        toml::from_str(
            r#"
[[term]]
canonical = "Brinehollow"
forbidden = ["Brine Hollow", "brinehollow"]
[[character]]
name = "Wren Halloway"
aliases = ["Wren"]
born = 1004
[[character]]
name = "Ibbet Moor"
[[event]]
id = "founding"
name = "Founding of the Reach"
year = 900
[[event]]
id = "drowning"
name = "Drowning of the Lamps"
year = 1019
after = ["founding"]
"#,
        )
        .unwrap()
    }

    #[test]
    fn helpers() {
        assert_eq!(
            find_word("Brinehollowmen and Brinehollow.", "brinehollow", false),
            vec![19]
        );
        assert_eq!(
            years("In 1019 AT, and again (1020 AT).", "AT"),
            vec![1019, 1020]
        );
        let l = "Wren, aged 17, and the 40-year-old Ibbet (x)";
        assert_eq!(age_near(l, 0, 4), Some(17));
        assert_eq!(age_near(l, l.find("Ibbet").unwrap(), 5), Some(40));
        assert_eq!(age_near("Wren (17) waits", 0, 4), Some(17));
    }

    #[test]
    fn lint_finds_inconsistencies() {
        let g = glossary();
        assert!(check_glossary(&g, "g.toml", "").is_empty());
        let docs = vec![
            ("a.md".to_string(), "<!-- year: 1021 -->\nWren, aged 17, rows out of Brine Hollow.\nThe Drowning of the Lamps in 1018 AT.\nIbbet Moor (30) laughs.\n".to_string()),
            ("b.md".to_string(), "## 1030 AT\nThe 45-year-old Ibbet Moor returns to brinehollow.\n## 1025 AT\nNothing.\n".to_string()),
        ];
        let (rep, d) = lint(&g, &docs);
        let codes: Vec<&str> = d.iter().map(|x| x.code.as_str()).collect();
        for c in ["L001", "L002", "L006", "L008"] {
            assert!(codes.contains(&c), "missing {c}: {d:?}");
        }
        assert_eq!(codes.iter().filter(|c| **c == "L001").count(), 2);
        assert!(!codes.contains(&"L005"));
        assert_eq!(rep.ages["Ibbet Moor"].len(), 2);
    }
}
