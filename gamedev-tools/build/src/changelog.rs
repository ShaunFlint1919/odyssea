//! `ship-changelog`: conventional-commit parser and changelog generator.
//!
//! Reads a `git log`-style text export (never git itself), parses
//! conventional-commit headers and footers, suggests the next semantic
//! version and renders a grouped Markdown changelog — optionally a
//! player-facing one filtered by tags with player-friendly notes.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::common::Version;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Commit {
    pub hash: String,
    pub author: String,
    pub date: String,
    pub header: String,
    pub kind: Option<String>,
    pub scope: Option<String>,
    pub breaking: bool,
    pub description: String,
    pub body: String,
    pub footers: BTreeMap<String, String>,
    pub tags: Vec<String>,
}

impl Commit {
    pub fn is_conventional(&self) -> bool {
        self.kind.is_some()
    }
    pub fn is_merge(&self) -> bool {
        self.header.starts_with("Merge ")
    }
    pub fn player_facing(&self) -> bool {
        !self.tags.iter().any(|t| t == "internal")
            && (self.tags.iter().any(|t| t == "player") || self.footers.contains_key("Player-Note"))
    }
    pub fn player_text(&self) -> &str {
        self.footers
            .get("Player-Note")
            .map(String::as_str)
            .unwrap_or(&self.description)
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Bump {
    None,
    Patch,
    Minor,
    Major,
}

/// Parses a conventional header `type(scope)!: description`.
pub fn parse_header(h: &str) -> Option<(String, Option<String>, bool, String)> {
    let (left, desc) = h.split_once(':')?;
    let desc = desc.trim();
    if desc.is_empty() || left.contains(' ') {
        return None;
    }
    let (left, bang) = match left.strip_suffix('!') {
        Some(l) => (l, true),
        None => (left, false),
    };
    let (kind, scope) = match left.split_once('(') {
        Some((k, rest)) => {
            let sc = rest.strip_suffix(')')?;
            if sc.is_empty() {
                return None;
            }
            (k, Some(sc.to_string()))
        }
        None => (left, None),
    };
    if kind.is_empty() || !kind.chars().all(|c| c.is_ascii_lowercase()) {
        return None;
    }
    Some((kind.to_string(), scope, bang, desc.to_string()))
}

fn footer_token(line: &str) -> Option<(String, String)> {
    if let Some(v) = line
        .strip_prefix("BREAKING CHANGE:")
        .or_else(|| line.strip_prefix("BREAKING-CHANGE:"))
    {
        return Some(("BREAKING CHANGE".into(), v.trim().to_string()));
    }
    let (k, v) = line.split_once(": ")?;
    (!k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        .then(|| (k.to_string(), v.trim().to_string()))
}

fn build_commit(hash: &str, author: &str, date: &str, msg: &[String]) -> Commit {
    let mut lines = msg
        .iter()
        .map(String::as_str)
        .skip_while(|l| l.trim().is_empty());
    let header = lines.next().unwrap_or("").trim().to_string();
    let rest: Vec<&str> = lines.collect();
    // footers: the trailing block of `Token: value` lines
    let mut footers = BTreeMap::new();
    let mut body_end = rest.len();
    while body_end > 0 && rest[body_end - 1].trim().is_empty() {
        body_end -= 1;
    }
    let mut i = body_end;
    while i > 0 {
        match footer_token(rest[i - 1].trim()) {
            Some(_) => i -= 1,
            None => break,
        }
    }
    for l in &rest[i..body_end] {
        if let Some((k, v)) = footer_token(l.trim()) {
            footers.insert(k, v);
        }
    }
    let body = rest[..i].join("\n").trim().to_string();
    let mut tags: Vec<String> = footers
        .get("Tags")
        .map(|t| {
            t.split(',')
                .map(|s| s.trim().to_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let mut header_clean = header.clone();
    for t in ["[player]", "[internal]"] {
        if header_clean.contains(t) {
            tags.push(t.trim_matches(['[', ']']).to_string());
            header_clean = header_clean.replace(t, "").trim().to_string();
        }
    }
    let parsed = parse_header(&header_clean);
    let breaking_footer = footers.contains_key("BREAKING CHANGE");
    let (kind, scope, bang, description) = match parsed {
        Some((k, s, b, d)) => (Some(k), s, b, d),
        None => (None, None, false, header_clean.clone()),
    };
    Commit {
        hash: hash.to_string(),
        author: author.to_string(),
        date: date.to_string(),
        header,
        breaking: kind.is_some() && (bang || breaking_footer),
        kind,
        scope,
        description,
        body,
        footers,
        tags,
    }
}

/// Parses a `git log` text export.
pub fn parse_log(text: &str) -> Vec<Commit> {
    let mut out = Vec::new();
    let mut hash: Option<String> = None;
    let (mut author, mut date) = (String::new(), String::new());
    let mut msg: Vec<String> = Vec::new();
    for line in text.lines() {
        if let Some(h) = line.strip_prefix("commit ") {
            if let Some(prev) = hash.take() {
                out.push(build_commit(&prev, &author, &date, &msg));
            }
            hash = Some(h.split_whitespace().next().unwrap_or("").to_string());
            author.clear();
            date.clear();
            msg.clear();
        } else if hash.is_some() {
            if let Some(a) = line.strip_prefix("Author:") {
                author = a.trim().to_string();
            } else if let Some(d) = line.strip_prefix("Date:") {
                date = d.trim().to_string();
            } else {
                let l = line.strip_prefix("    ").unwrap_or(line.trim_start());
                msg.push(l.to_string());
            }
        }
    }
    if let Some(prev) = hash {
        out.push(build_commit(&prev, &author, &date, &msg));
    }
    out
}

/// Bump implied by a single commit.
pub fn commit_bump(c: &Commit) -> Bump {
    match (c.breaking, c.kind.as_deref()) {
        (true, _) => Bump::Major,
        (_, Some("feat")) => Bump::Minor,
        (_, Some("fix" | "perf" | "revert")) => Bump::Patch,
        _ => Bump::None,
    }
}

/// Applies a bump to a version (0.x: breaking changes bump minor).
pub fn next_version(cur: Version, bump: Bump) -> Version {
    match bump {
        Bump::None => cur,
        Bump::Patch => Version::new(cur.major, cur.minor, cur.patch + 1),
        Bump::Minor => Version::new(cur.major, cur.minor + 1, 0),
        Bump::Major if cur.major == 0 => Version::new(0, cur.minor + 1, 0),
        Bump::Major => Version::new(cur.major + 1, 0, 0),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ChangelogSummary {
    pub commits: usize,
    pub conventional: usize,
    pub non_conventional: Vec<String>,
    pub bump: Bump,
    pub current: String,
    pub next: String,
}

pub fn summarize(commits: &[Commit], current: Version) -> ChangelogSummary {
    let relevant: Vec<&Commit> = commits.iter().filter(|c| !c.is_merge()).collect();
    let bump = relevant
        .iter()
        .map(|c| commit_bump(c))
        .max()
        .unwrap_or(Bump::None);
    ChangelogSummary {
        commits: relevant.len(),
        conventional: relevant.iter().filter(|c| c.is_conventional()).count(),
        non_conventional: relevant
            .iter()
            .filter(|c| !c.is_conventional())
            .map(|c| format!("{} {}", short(&c.hash), c.header))
            .collect(),
        bump,
        current: current.to_string(),
        next: next_version(current, bump).to_string(),
    }
}

fn short(h: &str) -> &str {
    &h[..h.len().min(7)]
}

fn entry(c: &Commit) -> String {
    match &c.scope {
        Some(s) => format!("- **{s}:** {} ({})\n", c.description, short(&c.hash)),
        None => format!("- {} ({})\n", c.description, short(&c.hash)),
    }
}

/// Predicate selecting the commits of one changelog section.
type SectionPred = fn(&Commit) -> bool;

/// Developer changelog grouped by section.
pub fn render_dev(
    commits: &[Commit],
    sum: &ChangelogSummary,
    date: &str,
    include_other: bool,
) -> String {
    let mut s = format!("## {} ({date})\n", sum.next);
    let sections: [(&str, SectionPred); 5] = [
        ("⚠ Breaking changes", |c| c.breaking),
        ("Features", |c| {
            !c.breaking && c.kind.as_deref() == Some("feat")
        }),
        ("Bug fixes", |c| {
            !c.breaking && c.kind.as_deref() == Some("fix")
        }),
        ("Performance", |c| {
            !c.breaking && c.kind.as_deref() == Some("perf")
        }),
        ("Other", |c| {
            !c.breaking && !matches!(c.kind.as_deref(), Some("feat" | "fix" | "perf"))
        }),
    ];
    for (i, (title, pred)) in sections.iter().enumerate() {
        if i == 4 && !include_other {
            break;
        }
        let items: Vec<&Commit> = commits
            .iter()
            .filter(|c| !c.is_merge() && pred(c))
            .collect();
        if items.is_empty() {
            continue;
        }
        s.push_str(&format!("\n### {title}\n\n"));
        for c in items {
            s.push_str(&entry(c));
            if c.breaking {
                if let Some(note) = c.footers.get("BREAKING CHANGE") {
                    s.push_str(&format!("  - {note}\n"));
                }
            }
        }
    }
    s
}

/// Player-facing patch notes: only tagged commits, player-friendly text.
pub fn render_player(commits: &[Commit], sum: &ChangelogSummary) -> String {
    let mut s = format!("## What's new in {}\n", sum.next);
    let groups = [
        ("New", &["feat"][..]),
        ("Fixes", &["fix"][..]),
        ("Improvements", &["perf", "refactor", "style"][..]),
    ];
    let mut any = false;
    for (title, kinds) in groups {
        let items: Vec<&Commit> = commits
            .iter()
            .filter(|c| c.player_facing() && c.kind.as_deref().is_some_and(|k| kinds.contains(&k)))
            .collect();
        if items.is_empty() {
            continue;
        }
        any = true;
        s.push_str(&format!("\n### {title}\n\n"));
        for c in items {
            s.push_str(&format!("- {}\n", c.player_text()));
        }
    }
    if !any {
        s.push_str("\nBug fixes and stability improvements.\n");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "commit aaaaaaaaaa\nAuthor: A <a@x>\nDate:   2026-11-01\n\n    feat(ui)!: new inventory [player]\n\n    Body here.\n\n    BREAKING CHANGE: save format changed\n    Player-Note: A brand new inventory screen.\n\n\
commit bbbbbbbbbb\nAuthor: B <b@x>\nDate:   2026-11-02\n\n    fix: crash on load\n\n    Tags: player\n\n\
commit cccccccccc\nAuthor: C <c@x>\nDate:   2026-11-03\n\n    updated stuff\n\n\
commit dddddddddd\nAuthor: D <d@x>\nDate:   2026-11-04\n\n    chore(ci): bump runner\n";

    #[test]
    fn header_parsing() {
        assert_eq!(
            parse_header("feat(net)!: x"),
            Some(("feat".into(), Some("net".into()), true, "x".into()))
        );
        assert_eq!(parse_header("fix: y").unwrap().0, "fix");
        assert!(parse_header("Fix: y").is_none());
        assert!(parse_header("no colon here").is_none());
        assert!(parse_header("feat(): y").is_none());
    }

    #[test]
    fn log_parsing_footers_and_bump() {
        let cs = parse_log(LOG);
        assert_eq!(cs.len(), 4);
        assert!(cs[0].breaking);
        assert_eq!(cs[0].player_text(), "A brand new inventory screen.");
        assert_eq!(cs[0].body, "Body here.");
        assert!(cs[1].player_facing());
        assert!(!cs[2].is_conventional());
        let sum = summarize(&cs, Version::new(1, 4, 2));
        assert_eq!(sum.bump, Bump::Major);
        assert_eq!(sum.next, "2.0.0");
        assert_eq!(sum.non_conventional.len(), 1);
        assert_eq!(
            next_version(Version::new(0, 3, 1), Bump::Major),
            Version::new(0, 4, 0)
        );
    }

    #[test]
    fn rendering() {
        let cs = parse_log(LOG);
        let sum = summarize(&cs, Version::new(1, 0, 0));
        let dev = render_dev(&cs, &sum, "2026-11-04", true);
        assert!(dev.contains("### ⚠ Breaking changes"));
        assert!(dev.contains("save format changed"));
        assert!(dev.contains("**ci:** bump runner"));
        let player = render_player(&cs, &sum);
        assert!(player.contains("A brand new inventory screen."));
        assert!(player.contains("crash on load"));
        assert!(!player.contains("runner"));
    }
}
