//! `gfx-shader-lint`: resolves `#include` directives in WGSL / GLSL sources
//! (detecting cycles and missing files), computes uniform / storage buffer
//! layouts (std140 / std430 / WGSL address-space rules) and reports binding
//! collisions, unused bindings, implicit padding and invalid uniform arrays.

use crate::common::{read_text, round_up, GfxError, Result};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    Wgsl,
    Glsl,
}

impl Lang {
    pub fn from_path(p: &Path) -> Lang {
        match p.extension().and_then(|e| e.to_str()) {
            Some("wgsl") => Lang::Wgsl,
            _ => Lang::Glsl,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, Serialize)]
pub struct Diag {
    pub severity: Severity,
    pub code: &'static str,
    pub file: String,
    pub line: u32,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Binding {
    pub group: u32,
    pub binding: u32,
    pub name: String,
    pub kind: String,
    pub ty: String,
    pub file: String,
    pub line: u32,
    pub used: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FieldLayout {
    pub name: String,
    pub ty: String,
    pub offset: u64,
    pub size: u64,
    pub align: u64,
    pub padding_before: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct BlockLayout {
    pub binding: String,
    pub rule: &'static str,
    pub size: u64,
    pub fields: Vec<FieldLayout>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub lang: Lang,
    pub files: Vec<String>,
    pub bindings: Vec<Binding>,
    pub layouts: Vec<BlockLayout>,
    pub diagnostics: Vec<Diag>,
    pub errors: usize,
    pub warnings: usize,
}

/// Flattened translation unit: comment-stripped text plus a line map.
struct Unit {
    files: Vec<String>,
    text: String,
    line_starts: Vec<usize>,
    origin: Vec<(usize, u32)>,
}

impl Unit {
    fn loc(&self, offset: usize) -> (String, u32) {
        let i = match self.line_starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        match self.origin.get(i) {
            Some(&(f, l)) => (self.files[f].clone(), l),
            None => ("?".into(), 0),
        }
    }
}

fn include_target(line: &str) -> Option<&str> {
    let t = line.trim_start();
    let rest = t
        .strip_prefix("#include")
        .or_else(|| t.strip_prefix("#import"))?;
    let rest = rest.trim();
    let (open, close) = match rest.chars().next()? {
        '"' => ('"', '"'),
        '<' => ('<', '>'),
        _ => return None,
    };
    let inner = rest.strip_prefix(open)?;
    inner.find(close).map(|e| &inner[..e])
}

struct Resolver<'a> {
    include_dirs: &'a [PathBuf],
    files: Vec<String>,
    stack: Vec<PathBuf>,
    done: HashSet<PathBuf>,
    lines: Vec<(usize, u32, String)>,
    diags: Vec<Diag>,
}

impl Resolver<'_> {
    fn visit(&mut self, path: &Path) -> Result<()> {
        let canon = std::fs::canonicalize(path).map_err(|source| GfxError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let fid = self.files.len();
        self.files.push(path.display().to_string());
        self.stack.push(canon.clone());
        let text = read_text(path)?;
        let dir = path.parent().unwrap_or(Path::new("."));
        for (i, line) in text.lines().enumerate() {
            let ln = i as u32 + 1;
            if line.trim() == "#pragma once" {
                continue;
            }
            let Some(target) = include_target(line) else {
                self.lines.push((fid, ln, line.to_string()));
                continue;
            };
            let found = std::iter::once(dir.to_path_buf())
                .chain(self.include_dirs.iter().cloned())
                .map(|d| d.join(target))
                .find(|p| p.is_file());
            let Some(found) = found else {
                self.diags.push(Diag {
                    severity: Severity::Error,
                    code: "missing-include",
                    file: self.files[fid].clone(),
                    line: ln,
                    message: format!("cannot find include \"{target}\""),
                });
                continue;
            };
            let fc = std::fs::canonicalize(&found).map_err(|source| GfxError::Io {
                path: found.clone(),
                source,
            })?;
            if let Some(pos) = self.stack.iter().position(|p| *p == fc) {
                let chain: Vec<String> = self.stack[pos..]
                    .iter()
                    .chain(std::iter::once(&fc))
                    .map(|p| {
                        p.file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned()
                    })
                    .collect();
                self.diags.push(Diag {
                    severity: Severity::Error,
                    code: "include-cycle",
                    file: self.files[fid].clone(),
                    line: ln,
                    message: format!("include cycle: {}", chain.join(" -> ")),
                });
            } else if !self.done.contains(&fc) {
                self.visit(&found)?;
            }
        }
        self.stack.pop();
        self.done.insert(canon);
        Ok(())
    }
}

/// Replace `//` and `/* */` comments with spaces, preserving newlines.
fn strip_comments(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'/' {
            while i < b.len() && b[i] != b'\n' {
                out.push(' ');
                i += 1;
            }
        } else if b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            while i < b.len() && !(b[i] == b'*' && i + 1 < b.len() && b[i + 1] == b'/') {
                out.push(if b[i] == b'\n' { '\n' } else { ' ' });
                i += 1;
            }
            out.push_str("  ");
            i += 2;
        } else {
            let ch = src[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Word-boundary occurrences of `word` in `text`.
fn word_positions(text: &str, word: &str) -> Vec<usize> {
    let b = text.as_bytes();
    let mut v = Vec::new();
    let mut from = 0;
    while let Some(p) = text[from..].find(word) {
        let s = from + p;
        let e = s + word.len();
        if (s == 0 || !is_ident(b[s - 1])) && (e >= b.len() || !is_ident(b[e])) {
            v.push(s);
        }
        from = e;
    }
    v
}

/// Split at top-level separators (ignoring those nested in <>, (), []).
fn split_top(s: &str, seps: &[char]) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for c in s.chars() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth -= 1,
            _ => {}
        }
        if depth == 0 && seps.contains(&c) {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    out.push(cur);
    out.into_iter()
        .map(|x| x.trim().to_string())
        .filter(|x| !x.is_empty())
        .collect()
}

fn num_after(s: &str, key: &str) -> Option<u32> {
    let p = s.find(key)? + key.len();
    let digits: String = s[p..]
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

#[derive(Debug, Clone)]
struct Field {
    name: String,
    ty: String,
    align_attr: Option<u64>,
    size_attr: Option<u64>,
}

#[derive(Clone, Copy, PartialEq)]
enum Rule {
    Uniform,
    Storage,
}

struct Layouter<'a> {
    lang: Lang,
    structs: &'a HashMap<String, Vec<Field>>,
}

impl Layouter<'_> {
    /// Returns (align, size) of a type, or an error message.
    fn layout(&self, ty: &str, rule: Rule, errs: &mut Vec<String>) -> Option<(u64, u64)> {
        let ty = ty.trim();
        if let Some(inner) = ty.strip_prefix("array<").and_then(|r| r.strip_suffix('>')) {
            let parts = split_top(inner, &[',']);
            let (ea, es) = self.layout(&parts[0], rule, errs)?;
            let mut stride = round_up(es, ea);
            if rule == Rule::Uniform && !stride.is_multiple_of(16) {
                if self.lang == Lang::Wgsl {
                    errs.push(format!(
                        "uniform array '{ty}' has element stride {stride}, must be a multiple of 16"
                    ));
                }
                stride = round_up(stride, 16);
            }
            let n: u64 = match parts.get(1) {
                Some(n) => n.trim_end_matches('u').parse().ok()?,
                None => 0,
            };
            let a = if rule == Rule::Uniform {
                ea.max(16)
            } else {
                ea
            };
            return Some((a, stride * n));
        }
        let scalar = [
            "f32",
            "i32",
            "u32",
            "bool",
            "float",
            "int",
            "uint",
            "f16",
            "atomic<u32>",
            "atomic<i32>",
        ];
        if scalar.contains(&ty) {
            return Some((4, 4));
        }
        let vec_n = |t: &str| -> Option<u64> {
            let r = t
                .strip_prefix("vec")
                .or_else(|| t.strip_prefix("ivec"))
                .or_else(|| t.strip_prefix("uvec"))
                .or_else(|| t.strip_prefix("bvec"))?;
            r.chars().next()?.to_digit(10).map(u64::from)
        };
        if let Some(n) = vec_n(ty) {
            return Some(match n {
                2 => (8, 8),
                3 => (16, 12),
                _ => (16, 16),
            });
        }
        if let Some(r) = ty.strip_prefix("mat") {
            let d: Vec<u64> = r
                .chars()
                .filter_map(|c| c.to_digit(10).map(u64::from))
                .take(2)
                .collect();
            let (cols, rows) = match d.as_slice() {
                [n] => (*n, *n),
                [c, r] => (*c, *r),
                _ => return None,
            };
            let (va, vs) = match rows {
                2 => (8, 8),
                3 => (16, 12),
                _ => (16, 16),
            };
            let mut stride = round_up(vs, va);
            let mut align = va;
            if self.lang == Lang::Glsl && rule == Rule::Uniform {
                stride = round_up(stride, 16);
                align = 16;
            }
            return Some((align, stride * cols));
        }
        if let Some(fields) = self.structs.get(ty) {
            let (a, s, _) = self.struct_layout(fields, rule, errs)?;
            return Some((a, s));
        }
        errs.push(format!("unknown type '{ty}'"));
        None
    }

    fn struct_layout(
        &self,
        fields: &[Field],
        rule: Rule,
        errs: &mut Vec<String>,
    ) -> Option<(u64, u64, Vec<FieldLayout>)> {
        let mut off = 0;
        let mut max_align = 1;
        let mut out = Vec::with_capacity(fields.len());
        for f in fields {
            let (mut a, mut s) = self.layout(&f.ty, rule, errs)?;
            if rule == Rule::Uniform && self.structs.contains_key(f.ty.as_str()) {
                a = round_up(a, 16);
            }
            if let Some(x) = f.align_attr {
                a = x;
            }
            if let Some(x) = f.size_attr {
                s = x;
            }
            let o = round_up(off, a);
            out.push(FieldLayout {
                name: f.name.clone(),
                ty: f.ty.clone(),
                offset: o,
                size: s,
                align: a,
                padding_before: o - off,
            });
            off = o + s;
            max_align = max_align.max(a);
        }
        if rule == Rule::Uniform {
            max_align = round_up(max_align, 16);
        }
        Some((max_align, round_up(off, max_align), out))
    }
}

fn parse_wgsl_fields(body: &str) -> Vec<Field> {
    let mut v = Vec::new();
    for part in split_top(body, &[',', ';']) {
        let mut rest = part.as_str();
        let (mut align_attr, mut size_attr) = (None, None);
        while let Some(r) = rest.strip_prefix('@') {
            let name: String = r.chars().take_while(|c| is_ident(*c as u8)).collect();
            let mut after = &r[name.len()..];
            if after.starts_with('(') {
                let close = after.find(')').unwrap_or(after.len() - 1);
                let arg = after[1..close].trim().parse::<u64>().ok();
                match name.as_str() {
                    "align" => align_attr = arg,
                    "size" => size_attr = arg,
                    _ => {}
                }
                after = &after[close + 1..];
            }
            rest = after.trim_start();
        }
        if let Some((n, t)) = rest.split_once(':') {
            v.push(Field {
                name: n.trim().into(),
                ty: t.trim().into(),
                align_attr,
                size_attr,
            });
        }
    }
    v
}

fn parse_glsl_fields(body: &str) -> Vec<Field> {
    let mut v = Vec::new();
    for decl in split_top(body, &[';']) {
        let toks: Vec<&str> = decl
            .split_whitespace()
            .filter(|t| !matches!(*t, "highp" | "mediump" | "lowp" | "layout" | "readonly"))
            .collect();
        if toks.len() < 2 {
            continue;
        }
        let ty = toks[0];
        for d in toks[1..].join(" ").split(',') {
            let d = d.trim();
            let (name, ty) = match d.split_once('[') {
                Some((n, rest)) => {
                    let len = rest.trim_end_matches(']').trim();
                    (n.trim().to_string(), format!("array<{ty}, {len}>"))
                }
                None => (d.to_string(), ty.to_string()),
            };
            v.push(Field {
                name,
                ty,
                align_attr: None,
                size_attr: None,
            });
        }
    }
    v
}

fn find_structs(text: &str) -> HashMap<String, Vec<Field>> {
    let mut map = HashMap::new();
    for p in word_positions(text, "struct") {
        let rest = &text[p + 6..];
        let Some(open) = rest.find('{') else { continue };
        let name = rest[..open].trim().to_string();
        let Some(close) = rest[open..].find('}') else {
            continue;
        };
        let body = &rest[open + 1..open + close];
        let fields = if body.contains(':') {
            parse_wgsl_fields(body)
        } else {
            parse_glsl_fields(body)
        };
        map.insert(name, fields);
    }
    map
}

/// Lint a shader entry point.
pub fn lint(entry: &Path, include_dirs: &[PathBuf], lang: Option<Lang>) -> Result<Report> {
    let lang = lang.unwrap_or_else(|| Lang::from_path(entry));
    let mut r = Resolver {
        include_dirs,
        files: Vec::new(),
        stack: Vec::new(),
        done: HashSet::new(),
        lines: Vec::new(),
        diags: Vec::new(),
    };
    r.visit(entry)?;
    let mut raw = String::new();
    let mut line_starts = Vec::with_capacity(r.lines.len());
    let mut origin = Vec::with_capacity(r.lines.len());
    for (f, l, t) in &r.lines {
        line_starts.push(raw.len());
        origin.push((*f, *l));
        raw.push_str(t);
        raw.push('\n');
    }
    let unit = Unit {
        files: r.files,
        text: strip_comments(&raw),
        line_starts,
        origin,
    };
    let mut diags = r.diags;
    let text = &unit.text;
    let structs = find_structs(text);
    let lay = Layouter {
        lang,
        structs: &structs,
    };
    let mut bindings: Vec<Binding> = Vec::new();
    let mut layouts = Vec::new();
    let mut decl_spans: Vec<(usize, usize, Vec<String>)> = Vec::new();

    match lang {
        Lang::Wgsl => {
            for p in word_positions(text, "@binding") {
                let start = text[..p].rfind([';', '}', '{']).map_or(0, |x| x + 1);
                let end = text[p..].find(';').map_or(text.len(), |x| p + x);
                let stmt = &text[start..end];
                let (Some(binding), Some(vpos)) = (num_after(stmt, "@binding("), stmt.find("var"))
                else {
                    continue;
                };
                let group = num_after(stmt, "@group(").unwrap_or(0);
                let mut rest = stmt[vpos + 3..].trim_start();
                let mut space = String::new();
                if let Some(r2) = rest.strip_prefix('<') {
                    let close = r2.find('>').unwrap_or(0);
                    space = r2[..close].split(',').next().unwrap_or("").trim().into();
                    rest = r2[close + 1..].trim_start();
                }
                let Some((name, ty)) = rest.split_once(':') else {
                    continue;
                };
                let (name, ty) = (name.trim().to_string(), ty.trim().to_string());
                let kind = if space.is_empty() {
                    if ty.starts_with("sampler") {
                        "sampler"
                    } else {
                        "texture"
                    }
                } else {
                    space.as_str()
                }
                .to_string();
                let (file, line) = unit.loc(p);
                if kind == "uniform" || kind == "storage" {
                    let rule = if kind == "uniform" {
                        Rule::Uniform
                    } else {
                        Rule::Storage
                    };
                    let mut errs = Vec::new();
                    let fields = match structs.get(ty.as_str()) {
                        Some(f) => f.clone(),
                        None => vec![Field {
                            name: "<value>".into(),
                            ty: ty.clone(),
                            align_attr: None,
                            size_attr: None,
                        }],
                    };
                    if let Some((_, size, fl)) = lay.struct_layout(&fields, rule, &mut errs) {
                        layouts.push(BlockLayout {
                            binding: name.clone(),
                            rule: if rule == Rule::Uniform {
                                "uniform"
                            } else {
                                "storage"
                            },
                            size,
                            fields: fl,
                        });
                    }
                    push_layout_diags(&mut diags, &errs, &file, line, &name);
                }
                decl_spans.push((start, end, vec![name.clone()]));
                bindings.push(Binding {
                    group,
                    binding,
                    name,
                    kind,
                    ty,
                    file,
                    line,
                    used: false,
                });
            }
        }
        Lang::Glsl => {
            for p in word_positions(text, "layout") {
                let Some(open) = text[p..].find('(').map(|x| p + x) else {
                    continue;
                };
                let Some(close) = text[open..].find(')').map(|x| open + x) else {
                    continue;
                };
                let args = &text[open + 1..close];
                let mut kv = HashMap::new();
                for a in args.split(',') {
                    let (k, v) = a.split_once('=').unwrap_or((a, ""));
                    kv.insert(k.trim().to_string(), v.trim().to_string());
                }
                let Some(binding) = kv.get("binding").and_then(|v| v.parse::<u32>().ok()) else {
                    continue;
                };
                let group = kv.get("set").and_then(|v| v.parse().ok()).unwrap_or(0);
                let semi = text[close..].find(';').map_or(text.len(), |x| close + x);
                let brace = text[close..].find('{').map(|x| close + x);
                let (file, line) = unit.loc(p);
                if let Some(b) = brace.filter(|&b| b < semi) {
                    let quals = &text[close + 1..b];
                    let toks: Vec<&str> = quals.split_whitespace().collect();
                    let is_buffer = toks.contains(&"buffer");
                    let block = toks.last().copied().unwrap_or("").to_string();
                    let bclose = text[b..].find('}').map_or(text.len(), |x| b + x);
                    let end = text[bclose..].find(';').map_or(text.len(), |x| bclose + x);
                    let inst = text[bclose + 1..end].trim().to_string();
                    let fields = parse_glsl_fields(&text[b + 1..bclose]);
                    let std430 =
                        kv.contains_key("std430") || (is_buffer && !kv.contains_key("std140"));
                    let rule = if std430 { Rule::Storage } else { Rule::Uniform };
                    let mut errs = Vec::new();
                    if let Some((_, size, fl)) = lay.struct_layout(&fields, rule, &mut errs) {
                        layouts.push(BlockLayout {
                            binding: block.clone(),
                            rule: if std430 { "std430" } else { "std140" },
                            size,
                            fields: fl,
                        });
                    }
                    push_layout_diags(&mut diags, &errs, &file, line, &block);
                    let names = if inst.is_empty() {
                        fields.iter().map(|f| f.name.clone()).collect()
                    } else {
                        vec![inst]
                    };
                    decl_spans.push((p, end, names));
                    bindings.push(Binding {
                        group,
                        binding,
                        name: block,
                        kind: if is_buffer { "buffer" } else { "uniform" }.into(),
                        ty: "block".into(),
                        file,
                        line,
                        used: false,
                    });
                } else {
                    let toks: Vec<&str> = text[close + 1..semi].split_whitespace().collect();
                    if toks.len() < 2 {
                        continue;
                    }
                    let name = toks[toks.len() - 1].to_string();
                    let ty = toks[toks.len() - 2].to_string();
                    decl_spans.push((p, semi, vec![name.clone()]));
                    bindings.push(Binding {
                        group,
                        binding,
                        name,
                        kind: if ty.contains("image") {
                            "image"
                        } else {
                            "sampler"
                        }
                        .into(),
                        ty,
                        file,
                        line,
                        used: false,
                    });
                }
            }
        }
    }

    // Usage: any word occurrence outside the declaration itself.
    for (b, (s, e, names)) in bindings.iter_mut().zip(&decl_spans) {
        b.used = names.iter().any(|n| {
            word_positions(text, n)
                .into_iter()
                .any(|pos| pos < *s || pos >= *e)
        });
        if !b.used {
            diags.push(Diag {
                severity: Severity::Warning,
                code: "unused-binding",
                file: b.file.clone(),
                line: b.line,
                message: format!(
                    "binding '{}' (group {}, binding {}) is never referenced",
                    b.name, b.group, b.binding
                ),
            });
        }
    }
    // Collisions.
    let mut seen: HashMap<(u32, u32), usize> = HashMap::new();
    for (i, b) in bindings.iter().enumerate() {
        match seen.get(&(b.group, b.binding)) {
            Some(&j) if bindings[j].name != b.name => diags.push(Diag {
                severity: Severity::Error,
                code: "binding-collision",
                file: b.file.clone(),
                line: b.line,
                message: format!(
                    "'{}' and '{}' (declared at {}:{}) both use group {} binding {}",
                    b.name,
                    bindings[j].name,
                    bindings[j].file,
                    bindings[j].line,
                    b.group,
                    b.binding
                ),
            }),
            Some(_) => {}
            None => {
                seen.insert((b.group, b.binding), i);
            }
        }
    }
    let errors = diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();
    let warnings = diags.len() - errors;
    Ok(Report {
        lang,
        files: unit.files.clone(),
        bindings,
        layouts,
        diagnostics: diags,
        errors,
        warnings,
    })
}

fn push_layout_diags(diags: &mut Vec<Diag>, errs: &[String], file: &str, line: u32, name: &str) {
    for e in errs {
        diags.push(Diag {
            severity: Severity::Error,
            code: "layout",
            file: file.into(),
            line,
            message: format!("{name}: {e}"),
        });
    }
}

/// Add implicit-padding warnings for every laid-out block.
pub fn padding_warnings(report: &mut Report) {
    for l in &report.layouts {
        let (file, line) = report
            .bindings
            .iter()
            .find(|b| b.name == l.binding)
            .map_or(("?".to_string(), 0), |b| (b.file.clone(), b.line));
        for f in l.fields.iter().filter(|f| f.padding_before > 0) {
            report.diagnostics.push(Diag {
                severity: Severity::Warning,
                code: "implicit-padding",
                file: file.clone(),
                line,
                message: format!(
                    "{}: {} bytes of implicit padding before '{}' (offset {}); CPU structs must match",
                    l.binding, f.padding_before, f.name, f.offset
                ),
            });
            report.warnings += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gfx-lint-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn std140_layout_with_padding() {
        let structs = find_structs("struct S { a: f32, b: vec3<f32>, c: f32, d: mat4x4<f32> }");
        let lay = Layouter {
            lang: Lang::Wgsl,
            structs: &structs,
        };
        let mut errs = Vec::new();
        let (_, size, f) = lay
            .struct_layout(&structs["S"], Rule::Uniform, &mut errs)
            .unwrap();
        assert!(errs.is_empty());
        let offs: Vec<u64> = f.iter().map(|f| f.offset).collect();
        assert_eq!(offs, vec![0, 16, 28, 32]);
        assert_eq!(f[1].padding_before, 12);
        assert_eq!(size, 96);
    }

    #[test]
    fn wgsl_uniform_array_stride_error_and_glsl_rounding() {
        let structs = find_structs("struct S { w: array<f32, 4> }");
        let lay = Layouter {
            lang: Lang::Wgsl,
            structs: &structs,
        };
        let mut errs = Vec::new();
        lay.struct_layout(&structs["S"], Rule::Uniform, &mut errs);
        assert_eq!(errs.len(), 1);
        let g = find_structs("struct G { float w[4]; mat3 m; };");
        let lay = Layouter {
            lang: Lang::Glsl,
            structs: &g,
        };
        let mut errs = Vec::new();
        let (_, size, f) = lay
            .struct_layout(&g["G"], Rule::Uniform, &mut errs)
            .unwrap();
        assert!(errs.is_empty());
        assert_eq!(f[1].offset, 64);
        assert_eq!(size, 112);
    }

    #[test]
    fn detects_cycle_missing_and_collision() {
        let d = tmp("cycle");
        std::fs::write(d.join("a.wgsl"), "#include \"b.wgsl\"\n#include \"nope.wgsl\"\n@group(0) @binding(0) var<uniform> u: vec4<f32>;\n@group(0) @binding(0) var t: texture_2d<f32>;\nfn f() -> vec4<f32> { return u; }\n").unwrap();
        std::fs::write(d.join("b.wgsl"), "#include \"a.wgsl\"\n").unwrap();
        let r = lint(&d.join("a.wgsl"), &[], None).unwrap();
        let codes: Vec<&str> = r.diagnostics.iter().map(|d| d.code).collect();
        assert!(codes.contains(&"include-cycle"));
        assert!(codes.contains(&"missing-include"));
        assert!(codes.contains(&"binding-collision"));
        assert!(codes.contains(&"unused-binding"));
        assert!(r.bindings[0].used && !r.bindings[1].used);
    }
}
