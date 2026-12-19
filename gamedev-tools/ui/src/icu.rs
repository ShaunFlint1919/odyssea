//! `ui-icu`: ICU MessageFormat parser and linter (syntax, plural categories
//! per locale, argument consistency across locales).

use crate::common::{Issue, StringTable};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Text(String),
    /// `#` inside a plural branch
    Pound,
    /// `{name}` or `{name, number[, style]}` etc.
    Arg {
        name: String,
        kind: Option<String>,
    },
    /// plural / selectordinal / select
    Branch {
        name: String,
        kind: String,
        offset: u32,
        cases: Vec<(String, Vec<Node>)>,
    },
}

#[derive(Debug, thiserror::Error, PartialEq)]
#[error("offset {pos}: {msg}")]
pub struct IcuError {
    pub pos: usize,
    pub msg: String,
}

struct P<'a> {
    c: Vec<char>,
    i: usize,
    _src: &'a str,
}

impl P<'_> {
    fn err<T>(&self, msg: impl Into<String>) -> Result<T, IcuError> {
        Err(IcuError {
            pos: self.i,
            msg: msg.into(),
        })
    }
    fn ws(&mut self) {
        while self.i < self.c.len() && self.c[self.i].is_whitespace() {
            self.i += 1;
        }
    }
    fn ident(&mut self) -> String {
        self.ws();
        let st = self.i;
        while self.i < self.c.len()
            && !self.c[self.i].is_whitespace()
            && !",{}".contains(self.c[self.i])
        {
            self.i += 1;
        }
        self.c[st..self.i].iter().collect()
    }
    fn expect(&mut self, ch: char) -> Result<(), IcuError> {
        self.ws();
        if self.c.get(self.i) == Some(&ch) {
            self.i += 1;
            Ok(())
        } else {
            self.err(format!("expected '{ch}'"))
        }
    }

    /// Parse message text until an unmatched `}` or end of input.
    fn message(&mut self, in_plural: bool, depth: usize) -> Result<Vec<Node>, IcuError> {
        if depth > 32 {
            return self.err("nesting too deep");
        }
        let mut out = Vec::new();
        let mut text = String::new();
        while self.i < self.c.len() {
            let ch = self.c[self.i];
            match ch {
                '\'' => {
                    // '' -> literal quote; 'x...' quotes syntax chars
                    if self.c.get(self.i + 1) == Some(&'\'') {
                        text.push('\'');
                        self.i += 2;
                    } else if self
                        .c
                        .get(self.i + 1)
                        .map(|n| "{}#|".contains(*n))
                        .unwrap_or(false)
                    {
                        self.i += 1;
                        while self.i < self.c.len() && self.c[self.i] != '\'' {
                            text.push(self.c[self.i]);
                            self.i += 1;
                        }
                        self.i += 1;
                    } else {
                        text.push('\'');
                        self.i += 1;
                    }
                }
                '{' => {
                    if !text.is_empty() {
                        out.push(Node::Text(std::mem::take(&mut text)));
                    }
                    self.i += 1;
                    out.push(self.argument(depth)?);
                }
                '}' => break,
                '#' if in_plural => {
                    if !text.is_empty() {
                        out.push(Node::Text(std::mem::take(&mut text)));
                    }
                    out.push(Node::Pound);
                    self.i += 1;
                }
                _ => {
                    text.push(ch);
                    self.i += 1;
                }
            }
        }
        if !text.is_empty() {
            out.push(Node::Text(text));
        }
        Ok(out)
    }

    fn argument(&mut self, depth: usize) -> Result<Node, IcuError> {
        let name = self.ident();
        if name.is_empty() {
            return self.err("empty argument name");
        }
        self.ws();
        match self.c.get(self.i) {
            Some('}') => {
                self.i += 1;
                return Ok(Node::Arg { name, kind: None });
            }
            Some(',') => self.i += 1,
            _ => return self.err(format!("expected ',' or '}}' after argument '{name}'")),
        }
        let kind = self.ident();
        self.ws();
        match kind.as_str() {
            "plural" | "selectordinal" | "select" => {
                self.expect(',')?;
                let mut offset = 0;
                let mut cases: Vec<(String, Vec<Node>)> = Vec::new();
                loop {
                    self.ws();
                    if self.c.get(self.i) == Some(&'}') {
                        self.i += 1;
                        break;
                    }
                    if self.i >= self.c.len() {
                        return self.err(format!("unterminated {kind} for '{name}'"));
                    }
                    let key = self.ident();
                    if let Some(n) = key.strip_prefix("offset:") {
                        let n = if n.is_empty() {
                            self.ident()
                        } else {
                            n.to_string()
                        };
                        offset = match n.parse() {
                            Ok(v) => v,
                            Err(_) => return self.err(format!("bad offset '{n}'")),
                        };
                        continue;
                    }
                    if key.is_empty() {
                        return self.err(format!("expected a case key in {kind} '{name}'"));
                    }
                    if cases.iter().any(|(k, _)| *k == key) {
                        return self.err(format!("duplicate case '{key}' in '{name}'"));
                    }
                    self.expect('{')?;
                    let body = self.message(kind != "select", depth + 1)?;
                    self.expect('}')?;
                    cases.push((key, body));
                }
                if cases.is_empty() {
                    return self.err(format!("{kind} '{name}' has no cases"));
                }
                Ok(Node::Branch {
                    name,
                    kind,
                    offset,
                    cases,
                })
            }
            "number" | "date" | "time" | "spellout" | "ordinal" | "duration" => {
                if self.c.get(self.i) == Some(&',') {
                    self.i += 1;
                    let mut d = 0;
                    while self.i < self.c.len() {
                        match self.c[self.i] {
                            '{' => d += 1,
                            '}' if d == 0 => break,
                            '}' => d -= 1,
                            _ => {}
                        }
                        self.i += 1;
                    }
                }
                self.expect('}')?;
                Ok(Node::Arg {
                    name,
                    kind: Some(kind),
                })
            }
            "" => self.err(format!("missing argument type after '{name},'")),
            other => self.err(format!("unknown argument type '{other}'")),
        }
    }
}

pub fn parse(s: &str) -> Result<Vec<Node>, IcuError> {
    let mut p = P {
        c: s.chars().collect(),
        i: 0,
        _src: s,
    };
    let nodes = p.message(false, 0)?;
    if p.i < p.c.len() {
        return p.err("unmatched '}'");
    }
    Ok(nodes)
}

/// (required, allowed) CLDR cardinal plural categories for a locale.
pub fn plural_categories(locale: &str) -> (Vec<&'static str>, Vec<&'static str>) {
    let lang = locale
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match lang.as_str() {
        "ja" | "zh" | "ko" | "th" | "vi" | "id" | "ms" => (vec!["other"], vec!["other"]),
        "fr" | "es" | "it" | "pt" | "ca" => (vec!["one", "other"], vec!["one", "many", "other"]),
        "ru" | "uk" | "be" => (
            vec!["one", "few", "many", "other"],
            vec!["one", "few", "many", "other"],
        ),
        "pl" => (
            vec!["one", "few", "many", "other"],
            vec!["one", "few", "many", "other"],
        ),
        "cs" | "sk" => (
            vec!["one", "few", "many", "other"],
            vec!["one", "few", "many", "other"],
        ),
        "hr" | "sr" | "bs" => (vec!["one", "few", "other"], vec!["one", "few", "other"]),
        "ar" => (
            vec!["zero", "one", "two", "few", "many", "other"],
            vec!["zero", "one", "two", "few", "many", "other"],
        ),
        "he" => (vec!["one", "two", "other"], vec!["one", "two", "other"]),
        "ga" => (
            vec!["one", "two", "few", "many", "other"],
            vec!["one", "two", "few", "many", "other"],
        ),
        "cy" => (
            vec!["zero", "one", "two", "few", "many", "other"],
            vec!["zero", "one", "two", "few", "many", "other"],
        ),
        "lt" => (
            vec!["one", "few", "many", "other"],
            vec!["one", "few", "many", "other"],
        ),
        "lv" => (vec!["zero", "one", "other"], vec!["zero", "one", "other"]),
        "ro" => (vec!["one", "few", "other"], vec!["one", "few", "other"]),
        "sl" => (
            vec!["one", "two", "few", "other"],
            vec!["one", "two", "few", "other"],
        ),
        _ => (vec!["one", "other"], vec!["one", "other"]), // en, de, nl, sv, ...
    }
}

/// Argument signature: name -> kind ("plural", "select", "number", "string").
pub fn signature(nodes: &[Node]) -> BTreeMap<String, String> {
    fn go(nodes: &[Node], out: &mut BTreeMap<String, String>) {
        for n in nodes {
            match n {
                Node::Arg { name, kind } => {
                    out.entry(name.clone())
                        .or_insert_with(|| kind.clone().unwrap_or_else(|| "string".into()));
                }
                Node::Branch {
                    name, kind, cases, ..
                } => {
                    let k = if kind == "selectordinal" {
                        "plural"
                    } else {
                        kind.as_str()
                    };
                    out.insert(name.clone(), k.to_string());
                    for (_, body) in cases {
                        go(body, out);
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = BTreeMap::new();
    go(nodes, &mut out);
    out
}

/// Lint one message for one locale.
pub fn lint_message(nodes: &[Node], locale: &str, loc: &str) -> Vec<Issue> {
    let mut issues = Vec::new();
    let (required, allowed) = plural_categories(locale);
    fn walk(nodes: &[Node], f: &mut dyn FnMut(&Node)) {
        for n in nodes {
            f(n);
            if let Node::Branch { cases, .. } = n {
                for (_, b) in cases {
                    walk(b, f);
                }
            }
        }
    }
    walk(nodes, &mut |n| {
        if let Node::Branch {
            name, kind, cases, ..
        } = n
        {
            let keys: BTreeSet<&str> = cases.iter().map(|(k, _)| k.as_str()).collect();
            if !keys.contains("other") {
                issues.push(Issue::error(
                    "no-other",
                    loc,
                    format!("{kind} '{name}' lacks the mandatory 'other' case"),
                ));
            }
            if kind == "plural" {
                let missing: Vec<&str> = required
                    .iter()
                    .copied()
                    .filter(|c| !keys.contains(c))
                    .collect();
                if !missing.is_empty() {
                    issues.push(Issue::error(
                        "plural-categories",
                        loc,
                        format!(
                            "plural '{name}' missing categories for {locale}: {}",
                            missing.join(", ")
                        ),
                    ));
                }
                for k in &keys {
                    let exact = k.starts_with('=') && k[1..].parse::<i64>().is_ok();
                    if !exact && !allowed.contains(k) {
                        issues.push(Issue::warning(
                            "plural-unused-category",
                            loc,
                            format!("category '{k}' is never selected in {locale}"),
                        ));
                    }
                }
            }
        }
    });
    issues
}

/// Lint a set of locale tables; the first entry is the source locale.
pub fn lint_tables(tables: &[(String, StringTable)]) -> Vec<Issue> {
    let mut issues = Vec::new();
    let mut source_sigs: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (idx, (locale, table)) in tables.iter().enumerate() {
        for (key, msg) in table {
            let loc = format!("{locale}:{key}");
            match parse(msg) {
                Err(e) => issues.push(Issue::error("syntax", loc, e.to_string())),
                Ok(nodes) => {
                    issues.extend(lint_message(&nodes, locale, &loc));
                    let sig = signature(&nodes);
                    if idx == 0 {
                        source_sigs.insert(key.clone(), sig);
                    } else if let Some(src) = source_sigs.get(key) {
                        if &sig != src {
                            let fmt = |m: &BTreeMap<String, String>| {
                                m.iter()
                                    .map(|(k, v)| format!("{k}:{v}"))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            };
                            issues.push(Issue::error(
                                "arg-mismatch",
                                loc,
                                format!(
                                    "arguments [{}] differ from source [{}]",
                                    fmt(&sig),
                                    fmt(src)
                                ),
                            ));
                        }
                    }
                }
            }
        }
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nested() {
        let n = parse("{g, select, female {{n, plural, one {She has # item} other {She has # items}}} other {They have {n, number} items}} ''ok'' '{literal}'").unwrap();
        let sig = signature(&n);
        assert_eq!(sig["g"], "select");
        assert_eq!(sig["n"], "plural");
        match &n[0] {
            Node::Branch { cases, .. } => assert_eq!(cases.len(), 2),
            _ => panic!(),
        }
        assert!(n
            .iter()
            .any(|x| matches!(x, Node::Text(t) if t.contains("'ok'") && t.contains("{literal}"))));
    }

    #[test]
    fn syntax_errors() {
        assert!(parse("{n, plural, one {x} other {y}").is_err());
        assert!(parse("oops }").is_err());
        assert!(parse("{n, plural, one {x} one {y} other {z}}").is_err());
        assert!(parse("{n, blah}").is_err());
    }

    #[test]
    fn locale_categories_and_args() {
        let mut en = StringTable::new();
        en.insert("k".into(), "{n, plural, one {# day} other {# days}}".into());
        let mut ru = StringTable::new();
        ru.insert(
            "k".into(),
            "{n, plural, one {# день} other {# дней}}".into(),
        );
        let mut ja = StringTable::new();
        ja.insert("k".into(), "{count, plural, other {#日}}".into());
        let issues = lint_tables(&[("en".into(), en), ("ru".into(), ru), ("ja".into(), ja)]);
        assert!(issues
            .iter()
            .any(|i| i.code == "plural-categories" && i.location == "ru:k"));
        assert!(issues
            .iter()
            .any(|i| i.code == "arg-mismatch" && i.location == "ja:k"));
        assert!(!issues.iter().any(|i| i.location == "en:k"));
    }
}
