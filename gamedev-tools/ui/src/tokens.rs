//! `ui-tokens`: design-token compiler. Resolves references and arithmetic
//! between tokens, detects cycles / unknown references / unused primitives,
//! and emits JSON, CSS, Rust and C# constants.

use crate::common::Issue;
use std::collections::{BTreeMap, BTreeSet};

/// A resolved token value.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(untagged)]
pub enum Value {
    Num { value: f64, unit: String },
    Str(String),
    Bool(bool),
}

impl Value {
    pub fn render(&self) -> String {
        match self {
            Value::Num { value, unit } => format!("{}{unit}", fmt_num(*value)),
            Value::Str(s) => s.clone(),
            Value::Bool(b) => b.to_string(),
        }
    }
}

fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{v:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Raw (unresolved) token definitions, flattened to dotted paths.
pub type Raw = BTreeMap<String, toml::Value>;

/// Flatten a TOML document into dotted token paths. The `[meta]` table is skipped.
pub fn flatten(doc: &toml::Table) -> Raw {
    fn go(prefix: &str, t: &toml::Table, out: &mut Raw) {
        for (k, v) in t {
            let p = if prefix.is_empty() {
                k.clone()
            } else {
                format!("{prefix}.{k}")
            };
            match v {
                toml::Value::Table(sub) => go(&p, sub, out),
                other => {
                    out.insert(p, other.clone());
                }
            }
        }
    }
    let mut out = Raw::new();
    let mut doc = doc.clone();
    doc.remove("meta");
    go("", &doc, &mut out);
    out
}

/// Primitive groups (from `[meta] primitives = [...]`).
pub fn primitives(doc: &toml::Table) -> Vec<String> {
    doc.get("meta")
        .and_then(|m| m.get("primitives"))
        .and_then(|p| p.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// References `{a.b}` contained in a string.
pub fn refs_in(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.find('{') {
        match rest[i..].find('}') {
            Some(j) => {
                out.push(rest[i + 1..i + j].trim().to_string());
                rest = &rest[i + j + 1..];
            }
            None => break,
        }
    }
    out
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum TokenError {
    #[error("reference cycle: {0}")]
    Cycle(String),
    #[error("unknown reference '{{{0}}}'")]
    Unknown(String),
    #[error("expression error: {0}")]
    Expr(String),
}

struct Resolver<'a> {
    raw: &'a Raw,
    done: BTreeMap<String, Value>,
    stack: Vec<String>,
}

impl Resolver<'_> {
    fn resolve(&mut self, name: &str) -> Result<Value, TokenError> {
        if let Some(v) = self.done.get(name) {
            return Ok(v.clone());
        }
        if let Some(pos) = self.stack.iter().position(|s| s == name) {
            let mut cyc: Vec<String> = self.stack[pos..].to_vec();
            cyc.push(name.to_string());
            return Err(TokenError::Cycle(cyc.join(" -> ")));
        }
        let raw = self
            .raw
            .get(name)
            .ok_or_else(|| TokenError::Unknown(name.to_string()))?;
        self.stack.push(name.to_string());
        let v = match raw {
            toml::Value::Integer(i) => Ok(Value::Num {
                value: *i as f64,
                unit: String::new(),
            }),
            toml::Value::Float(f) => Ok(Value::Num {
                value: *f,
                unit: String::new(),
            }),
            toml::Value::Boolean(b) => Ok(Value::Bool(*b)),
            toml::Value::String(s) => self.eval_str(s),
            other => Ok(Value::Str(other.to_string())),
        };
        self.stack.pop();
        let v = v?;
        self.done.insert(name.to_string(), v.clone());
        Ok(v)
    }

    fn eval_str(&mut self, s: &str) -> Result<Value, TokenError> {
        let t = s.trim();
        // Whole-string single reference: copy the value as-is.
        if t.starts_with('{')
            && t.ends_with('}')
            && refs_in(t).len() == 1
            && t.matches('{').count() == 1
        {
            return self.resolve(t[1..t.len() - 1].trim());
        }
        let has_ops = t.chars().any(|c| "+*/()".contains(c)) || t.contains(" - ");
        let numeric_start =
            t.starts_with(|c: char| c.is_ascii_digit() || c == '(' || c == '-' || c == '{');
        if has_ops && numeric_start {
            return self.eval_expr(t);
        }
        if let Some(n) = parse_num(t) {
            return Ok(n);
        }
        // String interpolation: "{font.family}, sans-serif"
        let mut out = t.to_string();
        for r in refs_in(t) {
            let v = self.resolve(&r)?;
            out = out.replace(&format!("{{{r}}}"), &v.render());
        }
        Ok(Value::Str(out))
    }

    fn eval_expr(&mut self, s: &str) -> Result<Value, TokenError> {
        let mut toks = Vec::new();
        let chars: Vec<char> = s.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c.is_whitespace() {
                i += 1;
            } else if "+-*/()".contains(c) {
                toks.push(Tok::Op(c));
                i += 1;
            } else if c == '{' {
                let j = (i..chars.len())
                    .find(|&j| chars[j] == '}')
                    .ok_or_else(|| TokenError::Expr(format!("unclosed '{{' in '{s}'")))?;
                let name: String = chars[i + 1..j].iter().collect();
                match self.resolve(name.trim())? {
                    Value::Num { value, unit } => toks.push(Tok::Num(value, unit)),
                    other => {
                        return Err(TokenError::Expr(format!(
                            "'{{{}}}' is not numeric ({})",
                            name.trim(),
                            other.render()
                        )))
                    }
                }
                i = j + 1;
            } else {
                let j = (i..chars.len())
                    .find(|&j| chars[j].is_whitespace() || "+-*/()".contains(chars[j]))
                    .unwrap_or(chars.len());
                let word: String = chars[i..j].iter().collect();
                match parse_num(&word) {
                    Some(Value::Num { value, unit }) => toks.push(Tok::Num(value, unit)),
                    _ => return Err(TokenError::Expr(format!("unexpected '{word}' in '{s}'"))),
                }
                i = j;
            }
        }
        let mut p = Parser { toks, pos: 0 };
        let (v, u) = p.expr()?;
        if p.pos != p.toks.len() {
            return Err(TokenError::Expr(format!("trailing input in '{s}'")));
        }
        Ok(Value::Num { value: v, unit: u })
    }
}

fn parse_num(s: &str) -> Option<Value> {
    let idx = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
        .unwrap_or(s.len());
    let (n, unit) = s.split_at(idx);
    if n.is_empty() || !unit.chars().all(|c| c.is_ascii_alphabetic() || c == '%') {
        return None;
    }
    n.parse::<f64>().ok().map(|value| Value::Num {
        value,
        unit: unit.to_string(),
    })
}

#[derive(Debug, Clone)]
enum Tok {
    Num(f64, String),
    Op(char),
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        match self.toks.get(self.pos) {
            Some(Tok::Op(c)) => Some(*c),
            _ => None,
        }
    }
    fn expr(&mut self) -> Result<(f64, String), TokenError> {
        let mut l = self.term()?;
        while let Some(op @ ('+' | '-')) = self.peek() {
            self.pos += 1;
            let r = self.term()?;
            let unit = unify(&l.1, &r.1, op)?;
            l = (if op == '+' { l.0 + r.0 } else { l.0 - r.0 }, unit);
        }
        Ok(l)
    }
    fn term(&mut self) -> Result<(f64, String), TokenError> {
        let mut l = self.atom()?;
        while let Some(op @ ('*' | '/')) = self.peek() {
            self.pos += 1;
            let r = self.atom()?;
            if !l.1.is_empty() && !r.1.is_empty() {
                return Err(TokenError::Expr(format!(
                    "cannot {op} '{}' by '{}'",
                    l.1, r.1
                )));
            }
            if op == '/' && r.0 == 0.0 {
                return Err(TokenError::Expr("division by zero".into()));
            }
            let unit = if l.1.is_empty() { r.1 } else { l.1 };
            l = (if op == '*' { l.0 * r.0 } else { l.0 / r.0 }, unit);
        }
        Ok(l)
    }
    fn atom(&mut self) -> Result<(f64, String), TokenError> {
        match self.toks.get(self.pos).cloned() {
            Some(Tok::Num(v, u)) => {
                self.pos += 1;
                Ok((v, u))
            }
            Some(Tok::Op('(')) => {
                self.pos += 1;
                let v = self.expr()?;
                if self.peek() != Some(')') {
                    return Err(TokenError::Expr("missing ')'".into()));
                }
                self.pos += 1;
                Ok(v)
            }
            Some(Tok::Op('-')) => {
                self.pos += 1;
                let (v, u) = self.atom()?;
                Ok((-v, u))
            }
            _ => Err(TokenError::Expr("expected a number".into())),
        }
    }
}

fn unify(a: &str, b: &str, op: char) -> Result<String, TokenError> {
    match (a.is_empty(), b.is_empty()) {
        (true, _) => Ok(b.to_string()),
        (_, true) => Ok(a.to_string()),
        _ if a == b => Ok(a.to_string()),
        _ => Err(TokenError::Expr(format!("unit mismatch '{a}' {op} '{b}'"))),
    }
}

#[derive(Debug, serde::Serialize)]
pub struct Compiled {
    pub tokens: BTreeMap<String, Value>,
    #[serde(skip)]
    pub issues: Vec<Issue>,
}

/// Resolve every token; collect errors per token instead of stopping.
pub fn compile(doc: &toml::Table, usage: Option<&str>) -> Compiled {
    let raw = flatten(doc);
    let mut r = Resolver {
        raw: &raw,
        done: BTreeMap::new(),
        stack: Vec::new(),
    };
    let mut issues = Vec::new();
    let mut reported_cycles = BTreeSet::new();
    for name in raw.keys() {
        r.stack.clear();
        if let Err(e) = r.resolve(name) {
            let key = match &e {
                TokenError::Cycle(c) => {
                    let mut parts: Vec<&str> = c.split(" -> ").collect();
                    parts.pop();
                    parts.sort();
                    parts.join(",")
                }
                other => format!("{name}:{other}"),
            };
            if reported_cycles.insert(key) {
                let code = match e {
                    TokenError::Cycle(_) => "cycle",
                    TokenError::Unknown(_) => "unknown-ref",
                    TokenError::Expr(_) => "expr",
                };
                issues.push(Issue::error(code, name.clone(), e.to_string()));
            }
        }
    }
    // Unused primitives: tokens in a primitive group referenced by nobody.
    let mut referenced = BTreeSet::new();
    for v in raw.values() {
        if let toml::Value::String(s) = v {
            referenced.extend(refs_in(s));
        }
    }
    let prims = primitives(doc);
    for name in raw.keys() {
        let is_prim = prims
            .iter()
            .any(|p| name == p || name.starts_with(&format!("{p}.")));
        if is_prim && !referenced.contains(name) {
            issues.push(Issue::warning(
                "unused",
                name.clone(),
                "primitive token is not referenced by any token",
            ));
        }
        if let Some(u) = usage {
            if !is_prim
                && !u.contains(name.as_str())
                && !u.contains(&const_name(name))
                && !u.contains(&css_name(name))
            {
                issues.push(Issue::warning(
                    "unused",
                    name.clone(),
                    "semantic token not found in usage sources",
                ));
            }
        }
    }
    Compiled {
        tokens: r.done,
        issues,
    }
}

pub fn css_name(path: &str) -> String {
    format!("--{}", path.replace(['.', '_'], "-").to_ascii_lowercase())
}

pub fn const_name(path: &str) -> String {
    path.replace(['.', '-'], "_").to_ascii_uppercase()
}

fn pascal(path: &str) -> String {
    path.split(['.', '-', '_'])
        .filter(|s| !s.is_empty())
        .map(|s| {
            let mut c = s.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        })
        .collect()
}

/// CSS value: string lists get each multi-word item quoted (font stacks).
fn css_value(v: &Value) -> String {
    match v {
        Value::Str(s) if !s.starts_with('#') => s
            .split(',')
            .map(|item| {
                let item = item.trim();
                if item.contains(' ') && !item.starts_with('"') {
                    format!("\"{item}\"")
                } else {
                    item.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(", "),
        other => other.render(),
    }
}

pub fn emit_css(t: &BTreeMap<String, Value>) -> String {
    let mut s = String::from("/* generated by ui-tokens */\n:root {\n");
    for (k, v) in t {
        s.push_str(&format!("  {}: {};\n", css_name(k), css_value(v)));
    }
    s.push_str("}\n");
    s
}

pub fn emit_rust(t: &BTreeMap<String, Value>) -> String {
    let mut s = String::from("// generated by ui-tokens\n#![allow(dead_code)]\n");
    for (k, v) in t {
        let line = match v {
            Value::Num { value, unit } if unit.is_empty() => {
                format!("pub const {}: f32 = {:?};\n", const_name(k), *value as f32)
            }
            Value::Bool(b) => format!("pub const {}: bool = {b};\n", const_name(k)),
            other => format!(
                "pub const {}: &str = {:?};\n",
                const_name(k),
                other.render()
            ),
        };
        s.push_str(&line);
    }
    s
}

pub fn emit_csharp(t: &BTreeMap<String, Value>, class: &str) -> String {
    let mut s = format!("// generated by ui-tokens\npublic static class {class}\n{{\n");
    for (k, v) in t {
        let line = match v {
            Value::Num { value, unit } if unit.is_empty() => format!(
                "    public const float {} = {}f;\n",
                pascal(k),
                fmt_num(*value)
            ),
            Value::Bool(b) => format!("    public const bool {} = {b};\n", pascal(k)),
            other => format!(
                "    public const string {} = {:?};\n",
                pascal(k),
                other.render()
            ),
        };
        s.push_str(&line);
    }
    s.push_str("}\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(s: &str) -> toml::Table {
        toml::from_str(s).unwrap()
    }

    #[test]
    fn resolves_refs_and_math() {
        let d = doc(r##"
            [meta]
            primitives = ["palette"]
            [palette]
            blue = "#3366FF"
            grey = "#888888"
            [color]
            accent = "{palette.blue}"
            [space]
            base = "4px"
            lg = "{space.base} * 4"
            half = "({space.base} + 2px) / 2"
            [font]
            family = "Inter"
            stack = "{font.family}, sans-serif"
        "##);
        let c = compile(&d, None);
        assert_eq!(c.tokens["color.accent"], Value::Str("#3366FF".into()));
        assert_eq!(c.tokens["space.lg"].render(), "16px");
        assert_eq!(c.tokens["space.half"].render(), "3px");
        assert_eq!(c.tokens["font.stack"].render(), "Inter, sans-serif");
        let unused: Vec<_> = c
            .issues
            .iter()
            .filter(|i| i.code == "unused")
            .map(|i| i.location.as_str())
            .collect();
        assert_eq!(unused, vec!["palette.grey"]);
        assert!(emit_css(&c.tokens).contains("--space-lg: 16px;"));
        assert!(emit_css(&c.tokens).contains("--font-stack: Inter, sans-serif;"));
        assert!(emit_rust(&c.tokens).contains("pub const COLOR_ACCENT: &str = \"#3366FF\";"));
        assert!(emit_csharp(&c.tokens, "T").contains("public const string SpaceLg = \"16px\";"));
    }

    #[test]
    fn detects_cycles_unknown_and_units() {
        let d = doc(r#"
            a = "{b}"
            b = "{c}"
            c = "{a}"
            d = "{nope}"
            e = "2px + 3em"
        "#);
        let c = compile(&d, None);
        let codes: Vec<_> = c.issues.iter().map(|i| i.code.as_str()).collect();
        assert_eq!(
            codes.iter().filter(|c| **c == "cycle").count(),
            1,
            "{:?}",
            c.issues
        );
        assert!(codes.contains(&"unknown-ref"));
        assert!(codes.contains(&"expr"));
    }
}
