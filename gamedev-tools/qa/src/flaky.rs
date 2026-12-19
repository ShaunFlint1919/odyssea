//! Flaky-test detection across multiple JUnit-style XML runs.
//!
//! Includes a minimal XML parser for the JUnit subset: elements, attributes
//! (single/double quoted), self-closing tags, comments, processing
//! instructions, CDATA and the five predefined entities.

use crate::common::{QaError, Result};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Element {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Element>,
    pub text: String,
}

impl Element {
    pub fn attr(&self, k: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(a, _)| a == k)
            .map(|(_, v)| v.as_str())
    }
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Parse an XML document and return its root element.
pub fn parse_xml(src: &str) -> Result<Element> {
    let b = src.as_bytes();
    let mut i = 0;
    let mut stack: Vec<Element> = vec![Element {
        name: "#document".into(),
        ..Default::default()
    }];
    let err = |i: usize, m: &str| QaError::Parse(format!("xml at byte {i}: {m}"));
    while i < b.len() {
        if b[i] != b'<' {
            let end = src[i..].find('<').map(|x| i + x).unwrap_or(b.len());
            let txt = unescape(&src[i..end]);
            if let Some(top) = stack.last_mut() {
                top.text.push_str(txt.trim());
            }
            i = end;
            continue;
        }
        let rest = &src[i..];
        if rest.starts_with("<!--") {
            i += rest
                .find("-->")
                .ok_or_else(|| err(i, "unterminated comment"))?
                + 3;
        } else if rest.starts_with("<![CDATA[") {
            let end = rest
                .find("]]>")
                .ok_or_else(|| err(i, "unterminated CDATA"))?;
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&rest[9..end]);
            }
            i += end + 3;
        } else if rest.starts_with("<?") || rest.starts_with("<!") {
            i += rest
                .find('>')
                .ok_or_else(|| err(i, "unterminated declaration"))?
                + 1;
        } else if let Some(r) = rest.strip_prefix("</") {
            let end = r.find('>').ok_or_else(|| err(i, "unterminated end tag"))?;
            let name = r[..end].trim();
            let el = stack.pop().ok_or_else(|| err(i, "unbalanced end tag"))?;
            if el.name != name {
                return Err(err(i, &format!("expected </{}>, found </{name}>", el.name)));
            }
            stack
                .last_mut()
                .ok_or_else(|| err(i, "unbalanced end tag"))?
                .children
                .push(el);
            i += 2 + end + 1;
        } else {
            // start tag
            let mut j = i + 1;
            while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' && b[j] != b'/' {
                j += 1;
            }
            let mut el = Element {
                name: src[i + 1..j].to_string(),
                ..Default::default()
            };
            if el.name.is_empty() {
                return Err(err(i, "empty tag name"));
            }
            let mut self_close = false;
            loop {
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j >= b.len() {
                    return Err(err(i, "unterminated start tag"));
                }
                if b[j] == b'>' {
                    j += 1;
                    break;
                }
                if b[j] == b'/' {
                    if b.get(j + 1) != Some(&b'>') {
                        return Err(err(j, "expected '/>'"));
                    }
                    self_close = true;
                    j += 2;
                    break;
                }
                let ks = j;
                while j < b.len() && b[j] != b'=' && !b[j].is_ascii_whitespace() && b[j] != b'>' {
                    j += 1;
                }
                let key = src[ks..j].to_string();
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if b.get(j) != Some(&b'=') {
                    return Err(err(j, &format!("attribute '{key}' without value")));
                }
                j += 1;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                let q = *b.get(j).ok_or_else(|| err(j, "eof in attribute"))?;
                if q != b'"' && q != b'\'' {
                    return Err(err(j, "attribute value must be quoted"));
                }
                let vs = j + 1;
                let ve = src[vs..]
                    .find(q as char)
                    .ok_or_else(|| err(j, "unterminated attribute"))?
                    + vs;
                el.attrs.push((key, unescape(&src[vs..ve])));
                j = ve + 1;
            }
            if self_close {
                stack
                    .last_mut()
                    .ok_or_else(|| err(i, "no parent"))?
                    .children
                    .push(el);
            } else {
                stack.push(el);
            }
            i = j;
        }
    }
    if stack.len() != 1 {
        return Err(err(
            b.len(),
            &format!(
                "unclosed element <{}>",
                stack.last().map(|e| e.name.as_str()).unwrap_or("")
            ),
        ));
    }
    let mut doc = stack.pop().ok_or_else(|| err(0, "empty document"))?;
    if doc.children.len() != 1 {
        return Err(err(0, "expected exactly one root element"));
    }
    Ok(doc.children.remove(0))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pass,
    Fail,
    Skip,
}

/// Extract `classname.name -> status` from a JUnit document.
pub fn junit_results(root: &Element) -> BTreeMap<String, Status> {
    fn walk(e: &Element, out: &mut BTreeMap<String, Status>) {
        if e.name == "testcase" {
            let id = match (e.attr("classname"), e.attr("name")) {
                (Some(c), Some(n)) if !c.is_empty() => format!("{c}.{n}"),
                (_, Some(n)) => n.to_string(),
                _ => return,
            };
            let st = if e
                .children
                .iter()
                .any(|c| c.name == "failure" || c.name == "error")
            {
                Status::Fail
            } else if e.children.iter().any(|c| c.name == "skipped") {
                Status::Skip
            } else {
                Status::Pass
            };
            out.insert(id, st);
        }
        for c in &e.children {
            walk(c, out);
        }
    }
    let mut out = BTreeMap::new();
    walk(root, &mut out);
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct TestStat {
    pub test: String,
    pub runs: usize,
    pub passes: usize,
    pub fails: usize,
    pub flips: usize,
    pub flip_rate: f64,
    pub fail_rate: f64,
    pub history: String,
    pub flaky: bool,
    pub quarantine: bool,
    pub newly_failing: bool,
}

#[derive(Debug, Clone)]
pub struct FlakyConfig {
    /// Minimum flip rate (flips / (executed runs - 1)) to call a test flaky.
    pub min_flip_rate: f64,
    /// Quarantine flaky tests whose fail rate is at least this.
    pub quarantine_fail_rate: f64,
}

/// Analyze runs given in chronological order.
pub fn analyze(runs: &[BTreeMap<String, Status>], cfg: &FlakyConfig) -> Vec<TestStat> {
    let mut names: Vec<&String> = runs.iter().flat_map(|r| r.keys()).collect();
    names.sort();
    names.dedup();
    let mut out = Vec::new();
    for name in names {
        let hist: Vec<Option<Status>> = runs.iter().map(|r| r.get(name).copied()).collect();
        let history: String = hist
            .iter()
            .map(|s| match s {
                Some(Status::Pass) => 'P',
                Some(Status::Fail) => 'F',
                Some(Status::Skip) => 's',
                None => '.',
            })
            .collect();
        let exec: Vec<Status> = hist
            .iter()
            .flatten()
            .copied()
            .filter(|s| *s != Status::Skip)
            .collect();
        let passes = exec.iter().filter(|s| **s == Status::Pass).count();
        let fails = exec.len() - passes;
        let flips = exec.windows(2).filter(|w| w[0] != w[1]).count();
        let flip_rate = if exec.len() > 1 {
            flips as f64 / (exec.len() - 1) as f64
        } else {
            0.0
        };
        let fail_rate = if exec.is_empty() {
            0.0
        } else {
            fails as f64 / exec.len() as f64
        };
        let flaky = passes > 0 && fails > 0 && flip_rate >= cfg.min_flip_rate && flips >= 2;
        // newly failing: fails in the latest run(s) after a clean passing history
        let newly_failing = match exec.iter().rposition(|s| *s == Status::Pass) {
            Some(last_pass) => {
                let tail = &exec[last_pass + 1..];
                !tail.is_empty() && exec[..=last_pass].iter().all(|s| *s == Status::Pass)
            }
            None => false,
        } && matches!(hist.last(), Some(Some(Status::Fail)));
        out.push(TestStat {
            test: name.clone(),
            runs: exec.len(),
            passes,
            fails,
            flips,
            flip_rate,
            fail_rate,
            history,
            flaky,
            quarantine: flaky && fail_rate >= cfg.quarantine_fail_rate,
            newly_failing,
        });
    }
    out.sort_by(|a, b| {
        b.flip_rate
            .total_cmp(&a.flip_rate)
            .then(a.test.cmp(&b.test))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_junit_subset() {
        let x = r#"<?xml version="1.0"?>
<!-- run 1 -->
<testsuites><testsuite name="s" tests="3">
  <testcase classname="net.Sync" name="a &amp; b"/>
  <testcase classname='net.Sync' name="c"><failure message="boom"><![CDATA[x < y]]></failure></testcase>
  <testcase name="d"><skipped/></testcase>
</testsuite></testsuites>"#;
        let root = parse_xml(x).unwrap();
        let r = junit_results(&root);
        assert_eq!(r["net.Sync.a & b"], Status::Pass);
        assert_eq!(r["net.Sync.c"], Status::Fail);
        assert_eq!(r["d"], Status::Skip);
        assert!(parse_xml("<a><b></a>").is_err());
        assert!(parse_xml("<a x=1/>").is_err());
    }

    #[test]
    fn flaky_and_newly_failing() {
        let mk = |v: &[(&str, Status)]| {
            v.iter()
                .map(|(k, s)| (k.to_string(), *s))
                .collect::<BTreeMap<_, _>>()
        };
        use Status::*;
        let runs = vec![
            mk(&[
                ("flip", Pass),
                ("new", Pass),
                ("stable", Pass),
                ("broken", Fail),
            ]),
            mk(&[
                ("flip", Fail),
                ("new", Pass),
                ("stable", Pass),
                ("broken", Fail),
            ]),
            mk(&[
                ("flip", Pass),
                ("new", Pass),
                ("stable", Pass),
                ("broken", Fail),
            ]),
            mk(&[
                ("flip", Fail),
                ("new", Fail),
                ("stable", Pass),
                ("broken", Fail),
            ]),
        ];
        let s = analyze(
            &runs,
            &FlakyConfig {
                min_flip_rate: 0.3,
                quarantine_fail_rate: 0.2,
            },
        );
        let g = |n: &str| s.iter().find(|t| t.test == n).unwrap();
        assert!(g("flip").flaky && g("flip").quarantine && !g("flip").newly_failing);
        assert!(g("new").newly_failing && !g("new").flaky);
        assert!(!g("stable").flaky && !g("broken").flaky && !g("broken").newly_failing);
        assert_eq!(g("flip").history, "PFPF");
    }
}
